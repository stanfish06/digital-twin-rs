//! Reads a packed scan chunk by chunk (record D8): from a file or from memory natively, by HTTP
//! ranges in the browser. Reads run in the background and frames take in what has arrived.

use dt_io::{HEAD, ScanData, ScanIndex};
use dt_renderer::{ScanNode, ScanTree};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::sync::Arc;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;
use web_time::Instant;

/// Most chunks that one read takes when they follow each other in the file.
const RUN: usize = 16;
/// Largest file that is held in memory because its server sends no parts of files.
#[cfg(target_arch = "wasm32")]
const WHOLE: u64 = 512 << 20;

/// Where the bytes of a scan are.
#[derive(Clone)]
pub enum Reader {
    Memory(Arc<Vec<u8>>),
    #[cfg(not(target_arch = "wasm32"))]
    File(Arc<Mutex<std::fs::File>>),
    #[cfg(target_arch = "wasm32")]
    Url(Arc<str>),
}

impl Reader {
    /// Natively this blocks and returns at the first poll.
    async fn read(&self, range: Range<u64>) -> anyhow::Result<Vec<u8>> {
        match self {
            Self::Memory(bytes) => {
                // Offsets of a damaged file can be larger than a browser's 32-bit usize.
                let at = |v: u64| usize::try_from(v).unwrap_or(usize::MAX);
                let part = bytes.get(at(range.start)..at(range.end));
                Ok(part
                    .ok_or_else(|| anyhow::anyhow!("the scan is shorter than it says"))?
                    .to_vec())
            }
            #[cfg(not(target_arch = "wasm32"))]
            Self::File(file) => {
                use std::io::{Read, Seek, SeekFrom};
                let mut out = Vec::new();
                let mut file = file.lock().expect("scan file");
                anyhow::ensure!(range.end <= file.metadata()?.len(), "the scan file is truncated");
                file.seek(SeekFrom::Start(range.start))?;
                let n = (&mut *file).take(range.end - range.start).read_to_end(&mut out)?;
                anyhow::ensure!(n as u64 == range.end - range.start, "the scan file is truncated");
                Ok(out)
            }
            #[cfg(target_arch = "wasm32")]
            Self::Url(url) => match g1_common::web::fetch_range(url, range, 0).await {
                Ok(g1_common::web::Fetched::Part(bytes)) => Ok(bytes),
                Ok(_) => anyhow::bail!("GET {url}: the server sent the whole file"),
                Err(e) => Err(anyhow::Error::msg(e)),
            },
        }
    }
}

/// A scan whose index is loaded.
pub struct ScanFile {
    index: ScanIndex,
    reader: Reader,
}

impl ScanFile {
    async fn open(reader: Reader) -> anyhow::Result<Self> {
        let at = ScanIndex::locate(&reader.read(0..HEAD as u64).await?)?;
        let index = ScanIndex::parse(&reader.read(at.clone()).await?, at.start)?;
        Ok(Self { index, reader })
    }
}

impl crate::assets::Asset for ScanFile {
    #[cfg(not(target_arch = "wasm32"))]
    fn open(path: &std::path::Path) -> anyhow::Result<Self> {
        use anyhow::Context;
        if dt_io::is_packed(path) {
            let file = std::fs::File::open(path).with_context(|| format!("reading {}", path.display()))?;
            return pollster::block_on(Self::open(Reader::File(Arc::new(Mutex::new(file)))));
        }
        // Held in memory, so with a limit; `scan-convert` has none.
        let options = dt_io::FitOptions {
            max_disks: 20_000_000,
            ..Default::default()
        };
        let out = std::io::Cursor::new(Vec::new());
        let say = |what| log::info!("{}: {what}", path.display());
        let (out, index) = dt_io::convert(path, &options, out, &std::env::temp_dir(), &say)?;
        let reader = Reader::Memory(Arc::new(out.into_inner()));
        Ok(Self { index, reader })
    }

    #[cfg(target_arch = "wasm32")]
    async fn fetch(url: String, _: String) -> anyhow::Result<Self> {
        use g1_common::web::{Fetched, fetch_range};
        let head = fetch_range(&url, 0..HEAD as u64, WHOLE).await;
        let reader = match head.map_err(anyhow::Error::msg)? {
            Fetched::Whole(bytes) => Reader::Memory(Arc::new(bytes)),
            Fetched::Part(_) => Reader::Url(url.into()),
        };
        Self::open(reader).await
    }
}

/// Runs of `chunks` that follow each other in the file, in its order.
fn runs(index: &ScanIndex, chunks: &[u32]) -> Vec<Vec<u32>> {
    let mut sorted = chunks.to_vec();
    sorted.sort_unstable_by_key(|i| index.range(*i).start);
    let mut out: Vec<Vec<u32>> = Vec::new();
    for i in sorted {
        match out.last_mut() {
            Some(run) if run.len() < RUN && run.last().is_some_and(|l| index.range(*l).end == index.range(i).start) => {
                run.push(i);
            }
            _ => out.push(vec![i]),
        }
    }
    out
}

/// Reads one of `runs`.
async fn read_run(reader: &Reader, index: &ScanIndex, run: &[u32]) -> anyhow::Result<Vec<ScanData>> {
    let (Some(first), Some(last)) = (run.first(), run.last()) else {
        return Ok(Vec::new());
    };
    let start = index.range(*first).start;
    let bytes = reader.read(start..index.range(*last).end).await?;
    run.iter()
        .map(|i| {
            let r = index.range(*i);
            index.read(*i, &bytes[(r.start - start) as usize..(r.end - start) as usize])
        })
        .collect()
}

/// What chunks were asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Use {
    /// To draw them.
    View,
    /// To find what blocks particles.
    Solid,
}

struct Answer {
    run: Vec<u32>,
    purpose: Use,
    data: Result<Vec<ScanData>, String>,
}

/// A scan of the document while it is in use.
pub struct ScanStream {
    pub index: Arc<ScanIndex>,
    pub tree: Arc<ScanTree>,
    reader: Reader,
    /// Chunks on the GPU. Picks read them.
    pub held: HashMap<u32, ScanData>,
    /// Chunks to draw that wait for their turn to go to the GPU.
    pub arrived: VecDeque<(u32, ScanData)>,
    /// Chunks for `Use::Solid`.
    pub solid: HashMap<u32, ScanData>,
    flying: HashSet<(u32, Use)>,
    answers: (Sender<Answer>, Receiver<Answer>),
    #[cfg(not(target_arch = "wasm32"))]
    jobs: Sender<(Vec<u32>, Use)>,
    pub bytes_read: u64,
    /// Failed reads in a row, and when to try again.
    failed: (u32, Option<Instant>),
}

impl ScanStream {
    pub fn new(file: ScanFile) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let ScanFile { index, reader } = file;
        let tree = ScanTree {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            chunks: bytemuck::cast_slice(&index.chunks).to_vec(),
            nodes: index
                .nodes
                .iter()
                .map(|n| ScanNode {
                    spacing: n.spacing,
                    first: n.first,
                    children: n.children,
                })
                .collect(),
        };
        let index = Arc::new(index);
        let answers = channel();
        #[cfg(not(target_arch = "wasm32"))]
        let jobs = {
            // Ends when the stream is dropped, as that closes the channel.
            let (jobs, todo) = channel::<(Vec<u32>, Use)>();
            let (reader, index, out) = (reader.clone(), index.clone(), answers.0.clone());
            std::thread::spawn(move || {
                for (run, purpose) in todo {
                    let data = pollster::block_on(read_run(&reader, &index, &run)).map_err(|e| format!("{e:#}"));
                    if out.send(Answer { run, purpose, data }).is_err() {
                        break;
                    }
                }
            });
            jobs
        };
        Self {
            index,
            tree: Arc::new(tree),
            reader,
            held: HashMap::new(),
            arrived: VecDeque::new(),
            solid: HashMap::new(),
            flying: HashSet::new(),
            answers,
            #[cfg(not(target_arch = "wasm32"))]
            jobs,
            bytes_read: 0,
            failed: (0, None),
        }
    }

    /// Chunks asked for and not on the GPU yet.
    pub fn underway(&self) -> usize {
        self.flying.len() + self.arrived.len()
    }

    /// Reads chunks that are not underway, up to `most` in all.
    pub fn request(&mut self, chunks: impl IntoIterator<Item = u32>, purpose: Use, most: usize) {
        if self.failed.1.is_some_and(|t| Instant::now() < t) {
            return;
        }
        let waiting: HashSet<u32> = self.arrived.iter().map(|a| a.0).collect();
        let mut ask = Vec::new();
        for i in chunks {
            if self.underway() >= most {
                break;
            }
            if !(purpose == Use::View && waiting.contains(&i)) && self.flying.insert((i, purpose)) {
                ask.push(i);
            }
        }
        for run in runs(&self.index, &ask) {
            #[cfg(not(target_arch = "wasm32"))]
            let _ = self.jobs.send((run, purpose));
            #[cfg(target_arch = "wasm32")]
            {
                let (reader, index, out) = (self.reader.clone(), self.index.clone(), self.answers.0.clone());
                wasm_bindgen_futures::spawn_local(async move {
                    let data = read_run(&reader, &index, &run).await.map_err(|e| format!("{e:#}"));
                    let _ = out.send(Answer { run, purpose, data });
                });
            }
        }
    }

    /// Takes in what was read since the last call.
    pub fn receive(&mut self) {
        while let Ok(Answer { run, purpose, data }) = self.answers.1.try_recv() {
            for i in &run {
                self.flying.remove(&(*i, purpose));
            }
            match data {
                Ok(data) => {
                    self.failed = (0, None);
                    self.bytes_read += run
                        .iter()
                        .map(|i| self.index.range(*i))
                        .map(|r| r.end - r.start)
                        .sum::<u64>();
                    let chunks = run.into_iter().zip(data);
                    match purpose {
                        Use::View => self.arrived.extend(chunks),
                        Use::Solid => self.solid.extend(chunks),
                    }
                }
                Err(e) => {
                    // One failure of several reads underway counts once.
                    if self.failed.1.is_none_or(|t| Instant::now() >= t) {
                        let wait = 1 << self.failed.0.min(5);
                        log::error!("scan {}: {e}; trying again in {wait} s", self.index.meta.source);
                        self.failed = (self.failed.0 + 1, Some(Instant::now() + Duration::from_secs(wait)));
                    }
                }
            }
        }
    }

    /// Reads `chunks` and hands them to `each`, without the GPU and what is held for it.
    pub async fn visit(&self, chunks: &[u32], mut each: impl FnMut(u32, &ScanData)) -> anyhow::Result<()> {
        for run in runs(&self.index, chunks) {
            for (i, data) in run.iter().zip(read_run(&self.reader, &self.index, &run).await?) {
                each(*i, &data);
            }
        }
        Ok(())
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::fmt::Write;

    /// A plate of 200 x 200 points as a scan in memory.
    fn plate() -> (Vec<u8>, ScanIndex) {
        let mut ply = String::from("ply\nformat ascii 1.0\nelement vertex 40000\n");
        ply += "property float x\nproperty float y\nproperty float z\nend_header\n";
        for i in 0..40_000 {
            writeln!(ply, "{} {} 0", (i % 200) as f32 * 0.01, (i / 200) as f32 * 0.01).unwrap();
        }
        let path = std::env::temp_dir().join(format!(
            "dt-stream-{}-{:?}.ply",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::write(&path, ply).unwrap();
        let out = std::io::Cursor::new(Vec::new());
        let done = dt_io::convert(&path, &Default::default(), out, &std::env::temp_dir(), &|_| {});
        std::fs::remove_file(&path).unwrap();
        let (out, index) = done.unwrap();
        (out.into_inner(), index)
    }

    fn open(bytes: Vec<u8>) -> ScanStream {
        let reader = Reader::Memory(Arc::new(bytes));
        ScanStream::new(pollster::block_on(ScanFile::open(reader)).unwrap())
    }

    fn wait(s: &mut ScanStream) {
        for _ in 0..2000 {
            s.receive();
            if s.flying.is_empty() {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("the reads did not end");
    }

    #[test]
    fn neighbours_in_the_file_are_read_together() {
        let (_, index) = plate();
        let all: Vec<u32> = (0..index.nodes.len() as u32).collect();
        assert!(all.len() > 10, "{} chunks", all.len());
        let joined = runs(&index, &all);
        assert_eq!(joined.iter().flatten().count(), all.len());
        assert!(joined.iter().all(|r| r.len() <= RUN));
        assert!(
            joined.len() < all.len() / 4,
            "{} reads for {} chunks",
            joined.len(),
            all.len()
        );
        for r in &joined {
            assert!(r.windows(2).all(|w| index.range(w[0]).end == index.range(w[1]).start));
        }
    }

    #[test]
    fn chunks_arrive_once_and_whole() {
        let (bytes, index) = plate();
        let mut s = open(bytes);
        let all: Vec<u32> = (0..index.nodes.len() as u32).collect();
        s.request(all.clone(), Use::View, 5);
        s.request(all.clone(), Use::View, 5);
        assert_eq!(s.underway(), 5);
        wait(&mut s);
        // Those that arrived are not asked for again.
        s.request(all.clone(), Use::View, all.len());
        wait(&mut s);
        let mut got: Vec<u32> = s.arrived.iter().map(|a| a.0).collect();
        got.sort_unstable();
        assert_eq!(got, all);
        for (i, data) in &s.arrived {
            assert_eq!(data.disks.len(), index.chunks[*i as usize].count as usize);
        }
        let points: usize = all
            .iter()
            .filter(|i| index.nodes[**i as usize].children == 0)
            .map(|i| index.chunks[*i as usize].count as usize)
            .sum();
        assert_eq!(points as u64, index.meta.disks);
    }

    #[test]
    fn a_failed_read_waits_and_is_tried_again() {
        let (bytes, _) = plate();
        let mut s = open(bytes);
        let good = std::mem::replace(&mut s.reader, Reader::Memory(Arc::new(Vec::new())));
        // The thread has its own reader.
        let mut s = ScanStream::new(ScanFile {
            index: Arc::unwrap_or_clone(s.index.clone()),
            reader: s.reader.clone(),
        });
        s.request([0], Use::View, 8);
        wait(&mut s);
        assert_eq!((s.failed.0, s.arrived.len()), (1, 0));
        s.request([0], Use::View, 8);
        assert_eq!(s.underway(), 0, "asked again at once");
        // The file is back and the wait over.
        let mut back = ScanStream::new(ScanFile {
            index: Arc::unwrap_or_clone(s.index.clone()),
            reader: good,
        });
        back.failed = (3, Some(Instant::now()));
        back.request([0], Use::View, 8);
        wait(&mut back);
        assert_eq!((back.failed.0, back.arrived.len()), (0, 1));
    }
}
