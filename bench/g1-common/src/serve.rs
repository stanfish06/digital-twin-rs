//! Serves the browser builds of the G1 benchmarks and collects their results.
//!
//! GET serves files under --root, whole or in parts (HTTP ranges). The page reports back with:
//! - POST /results/<path>: writes the body to <results dir>/<path> (reports, screenshots);
//! - POST /log: prints the body (progress lines and errors);
//! - POST /done: ends the run; body "ok" exits 0, anything else exits 1.
//!
//! With --open, launches the browser on that page with `BENCH_FLAGS` and a separate profile, and
//! closes it when the run ends.

use clap::Parser;
use g1_common::results_dir;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Chromium flags for benchmark runs: no vsync or frame-rate cap (requestAnimationFrame runs as
/// fast as the GPU allows), full-precision WebGPU timestamps, 1:1 pixels, no background throttling.
const BENCH_FLAGS: &[&str] = &[
    "--disable-gpu-vsync",
    "--disable-frame-rate-limit",
    "--enable-webgpu-developer-features",
    "--force-device-scale-factor=1",
    "--disable-background-timer-throttling",
    "--disable-renderer-backgrounding",
    "--disable-backgrounding-occluded-windows",
    "--window-size=1920,1200",
    // On Wayland the compositor paces frames and the two flags above have no effect.
    "--ozone-platform=x11",
];

#[derive(Parser)]
#[command(about = "Serve G1 browser benchmarks and collect their reports")]
struct Args {
    /// Directory served for GET requests.
    #[arg(long, default_value = "target/web")]
    root: PathBuf,
    #[arg(long, default_value_t = 8317)]
    port: u16,
    /// Page to open in the browser, relative to the server root, e.g. "cluster/?args=--parts 10000".
    #[arg(long)]
    open: Option<String>,
    /// Browser command; it receives `BENCH_FLAGS` and the page URL.
    #[arg(long, default_value = "dt-browser")]
    browser: String,
    /// Browser profile directory (`DT_BROWSER_PROFILE` for dt-browser); separate from the
    /// interactive profile so a running browser does not take over the page.
    #[arg(long, default_value = "target/browser-bench-profile")]
    profile: PathBuf,
    /// Give up after this many seconds without a /done.
    #[arg(long, default_value_t = 1800)]
    timeout_s: u64,
}

/// Joins a request path onto a directory, rejecting absolute paths and "..".
fn safe_join(base: &Path, rel: &str) -> Option<PathBuf> {
    let rel = Path::new(rel.trim_start_matches('/'));
    rel.components()
        .all(|c| matches!(c, Component::Normal(_)))
        .then(|| base.join(rel))
}

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript",
        Some("wasm") => "application/wasm",
        Some("json") => "application/json",
        Some("png") => "image/png",
        _ => "application/octet-stream",
    }
}

fn respond(stream: &mut TcpStream, status: &str, ctype: &str, body: &[u8]) -> std::io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)
}

/// First and last byte that a `Range: bytes=` header asks of a file with `len` bytes. None for forms
/// that no page here sends (several ranges) and for ranges outside the file.
fn range(header: &str, len: u64) -> Option<(u64, u64)> {
    let (first, last) = header.trim().strip_prefix("bytes=")?.split_once('-')?;
    let end = len.checked_sub(1)?;
    let (first, last) = match (first.is_empty(), last.is_empty()) {
        // The last n bytes.
        (true, false) => (len.saturating_sub(last.parse().ok()?), end),
        (false, true) => (first.parse().ok()?, end),
        _ => (first.parse().ok()?, last.parse::<u64>().ok()?.min(end)),
    };
    (first <= last).then_some((first, last))
}

/// Sends a file, or the part of it that `asked` names, without reading all of it into memory.
fn send_file(stream: &mut TcpStream, path: &Path, asked: Option<&str>) -> std::io::Result<()> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let part = asked.map(|h| range(h, len));
    let (status, first, n, says) = match part {
        Some(None) => {
            let says = format!("HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{len}\r\n");
            return write!(stream, "{says}Content-Length: 0\r\nConnection: close\r\n\r\n");
        }
        Some(Some((a, b))) => (
            "206 Partial Content",
            a,
            b - a + 1,
            format!("Content-Range: bytes {a}-{b}/{len}\r\n"),
        ),
        None => ("200 OK", 0, len, String::new()),
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {}\r\nContent-Length: {n}\r\n{says}Accept-Ranges: bytes\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        content_type(path)
    )?;
    file.seek(SeekFrom::Start(first))?;
    std::io::copy(&mut file.take(n), stream)?;
    Ok(())
}

/// Handles one request. Returns the /done body when the page ends the run.
fn handle(stream: TcpStream, root: &Path, results: &Path) -> std::io::Result<Option<String>> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or("/"));
    let mut len = 0usize;
    let mut asked = None;
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h)? == 0 || h == "\r\n" {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                len = v.trim().parse().unwrap_or(0);
            } else if k.eq_ignore_ascii_case("range") {
                asked = Some(v.trim().to_owned());
            }
        }
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    let path = target.split('?').next().unwrap_or("/");
    let mut stream = stream;
    match (method, path) {
        ("GET", _) => {
            let mut file = safe_join(root, path);
            if let Some(f) = &file
                && f.is_dir()
            {
                file = Some(f.join("index.html"));
            }
            match file.filter(|f| f.is_file()) {
                Some(f) => send_file(&mut stream, &f, asked.as_deref())?,
                None => respond(&mut stream, "404 Not Found", "text/plain", b"not found")?,
            }
        }
        ("POST", "/log") => {
            println!("page: {}", String::from_utf8_lossy(&body));
            respond(&mut stream, "200 OK", "text/plain", b"")?;
        }
        ("POST", "/done") => {
            respond(&mut stream, "200 OK", "text/plain", b"")?;
            return Ok(Some(String::from_utf8_lossy(&body).into_owned()));
        }
        ("POST", p) if p.starts_with("/results/") => match safe_join(results, &p["/results/".len()..]) {
            Some(out) => {
                if let Some(dir) = out.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                std::fs::write(&out, &body)?;
                println!("wrote {} ({} bytes)", out.display(), body.len());
                respond(&mut stream, "200 OK", "text/plain", b"")?;
            }
            None => respond(&mut stream, "400 Bad Request", "text/plain", b"bad path")?,
        },
        _ => respond(&mut stream, "405 Method Not Allowed", "text/plain", b"")?,
    }
    Ok(None)
}

/// Asks the browser to quit (SIGTERM), so it closes its child processes.
fn close(mut child: Child) {
    let _ = Command::new("kill").arg(child.id().to_string()).status();
    for _ in 0..50 {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn main() -> std::process::ExitCode {
    let args = Args::parse();
    let results = results_dir();
    let listener = match TcpListener::bind(("127.0.0.1", args.port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("bind 127.0.0.1:{}: {e}", args.port);
            return std::process::ExitCode::FAILURE;
        }
    };
    println!("serving {} on http://127.0.0.1:{}/", args.root.display(), args.port);
    let (done_tx, done_rx) = mpsc::channel::<String>();
    let (root, res) = (args.root.clone(), results.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (root, res, tx) = (root.clone(), res.clone(), done_tx.clone());
            std::thread::spawn(move || match handle(stream, &root, &res) {
                Ok(Some(status)) => {
                    let _ = tx.send(status);
                }
                Ok(None) => {}
                // The browser drops connections it no longer needs (favicon, reloads).
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
                    ) => {}
                Err(e) => eprintln!("request failed: {e}"),
            });
        }
    });
    let Some(page) = args.open else {
        // Serve until killed.
        loop {
            if let Ok(s) = done_rx.recv() {
                println!("done: {s}");
            }
        }
    };
    let url = format!(
        "http://127.0.0.1:{}/{}",
        args.port,
        page.trim_start_matches('/').replace(' ', "%20")
    );
    println!("opening {url}");
    let profile = std::path::absolute(&args.profile).unwrap_or(args.profile.clone());
    let child = match Command::new(&args.browser)
        .env("DT_BROWSER_PROFILE", profile)
        .args(BENCH_FLAGS)
        .arg(&url)
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("launching {}: {e}", args.browser);
            return std::process::ExitCode::FAILURE;
        }
    };
    let start = Instant::now();
    let status = done_rx.recv_timeout(Duration::from_secs(args.timeout_s));
    close(child);
    match status {
        Ok(s) if s == "ok" => {
            println!("done in {:.0} s", start.elapsed().as_secs_f64());
            std::process::ExitCode::SUCCESS
        }
        Ok(s) => {
            eprintln!("page failed: {s}");
            std::process::ExitCode::FAILURE
        }
        Err(_) => {
            eprintln!("no result after {} s", args.timeout_s);
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::range;

    #[test]
    fn ranges_stay_in_the_file() {
        assert_eq!(range("bytes=0-23", 100), Some((0, 23)));
        assert_eq!(range("bytes=90-200", 100), Some((90, 99)));
        assert_eq!(range("bytes=90-", 100), Some((90, 99)));
        assert_eq!(range("bytes=-10", 100), Some((90, 99)));
        for bad in [
            "bytes=100-120",
            "bytes=5-4",
            "bytes=a-b",
            "bytes=-",
            "bytes=0-1,5-6",
            "lines=0-1",
        ] {
            assert_eq!(range(bad, 100), None, "{bad}");
        }
        assert_eq!(range("bytes=0-0", 0), None);
    }
}
