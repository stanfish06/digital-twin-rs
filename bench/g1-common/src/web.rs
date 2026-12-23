//! Browser side of the G1 benchmarks: arguments from the page URL, logging, and results sent to
//! `g1-serve` over HTTP. Requests go out one at a time in submission order, so a report
//! always arrives before the final /done.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::Path;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

thread_local! {
    static QUEUE: RefCell<VecDeque<(String, Vec<u8>)>> = RefCell::default();
    static SENDING: Cell<bool> = const { Cell::new(false) };
}

fn js_err(e: JsValue) -> String {
    format!("{e:?}")
}

fn window() -> Result<web_sys::Window, String> {
    web_sys::window().ok_or_else(|| "no window".to_string())
}

/// Command line for clap: `program` followed by the page's `?args=` split on whitespace.
pub fn url_args(program: &str) -> Vec<String> {
    let search = web_sys::window()
        .and_then(|w| w.location().search().ok())
        .unwrap_or_default();
    let args = web_sys::UrlSearchParams::new_with_str(&search)
        .ok()
        .and_then(|p| p.get("args"))
        .unwrap_or_default();
    std::iter::once(program.to_string())
        .chain(args.split_whitespace().map(String::from))
        .collect()
}

pub async fn fetch_bytes(url: &str) -> Result<Vec<u8>, String> {
    let resp: web_sys::Response = JsFuture::from(window()?.fetch_with_str(url))
        .await
        .map_err(js_err)?
        .dyn_into()
        .map_err(js_err)?;
    if !resp.ok() {
        return Err(format!("GET {url}: HTTP {}", resp.status()));
    }
    let buf = JsFuture::from(resp.array_buffer().map_err(js_err)?)
        .await
        .map_err(js_err)?;
    Ok(js_sys::Uint8Array::new(&buf).to_vec())
}

/// GETs the bytes in `range` of a file. A server that knows no ranges sends the whole file; it is
/// returned as the second kind, unless it is larger than `most`.
pub async fn fetch_range(url: &str, range: std::ops::Range<u64>, most: u64) -> Result<Fetched, String> {
    let headers = web_sys::Headers::new().map_err(js_err)?;
    let asked = format!("bytes={}-{}", range.start, range.end.saturating_sub(1));
    headers.set("Range", &asked).map_err(js_err)?;
    let init = web_sys::RequestInit::new();
    init.set_headers(&headers);
    let resp: web_sys::Response = JsFuture::from(window()?.fetch_with_str_and_init(url, &init))
        .await
        .map_err(js_err)?
        .dyn_into()
        .map_err(js_err)?;
    let whole = resp.status() == 200;
    if !resp.ok() {
        return Err(format!("GET {url}: HTTP {}", resp.status()));
    }
    // Checked before the body is held in memory.
    let length = resp.headers().get("Content-Length").ok().flatten();
    let length: Option<u64> = length.and_then(|n| n.parse().ok());
    if whole && length.is_none_or(|n| n > most) {
        return Err(format!(
            "GET {url}: the server does not send parts of files (HTTP ranges)"
        ));
    }
    if !whole && length.is_some_and(|n| n != range.end - range.start) {
        return Err(format!("GET {url}: the file ends before {asked} does"));
    }
    let buf = JsFuture::from(resp.array_buffer().map_err(js_err)?)
        .await
        .map_err(js_err)?;
    let bytes = js_sys::Uint8Array::new(&buf).to_vec();
    if whole {
        return Ok(Fetched::Whole(bytes));
    }
    if bytes.len() as u64 != range.end - range.start {
        return Err(format!("GET {url}: {} bytes for {asked}", bytes.len()));
    }
    Ok(Fetched::Part(bytes))
}

pub enum Fetched {
    Part(Vec<u8>),
    Whole(Vec<u8>),
}

/// Starts a POST and returns its promise without waiting.
fn start_post(path: &str, body: &[u8]) -> Result<js_sys::Promise, String> {
    let init = web_sys::RequestInit::new();
    init.set_method("POST");
    init.set_body(&js_sys::Uint8Array::from(body));
    Ok(window()?.fetch_with_str_and_init(path, &init))
}

async fn post(path: &str, body: &[u8]) -> Result<(), String> {
    let resp: web_sys::Response = JsFuture::from(start_post(path, body)?)
        .await
        .map_err(js_err)?
        .dyn_into()
        .map_err(js_err)?;
    if resp.ok() {
        Ok(())
    } else {
        Err(format!("POST {path}: HTTP {}", resp.status()))
    }
}

/// Queues a POST. One task sends the queue in order.
pub fn send(path: impl Into<String>, body: Vec<u8>) {
    QUEUE.with(|q| q.borrow_mut().push_back((path.into(), body)));
    if SENDING.with(|s| s.replace(true)) {
        return;
    }
    wasm_bindgen_futures::spawn_local(async {
        while let Some((path, body)) = QUEUE.with(|q| q.borrow_mut().pop_front()) {
            if let Err(e) = post(&path, &body).await {
                web_sys::console::error_1(&e.into());
            }
        }
        // No await between the empty pop and this store, so no send() can slip in between.
        SENDING.with(|s| s.set(false));
    });
}

/// Stores a file under the server's results directory. `path` may start with the default
/// results directory (`bench/results`), which is stripped.
pub fn store(path: &Path, body: Vec<u8>) {
    let rel = path.strip_prefix(crate::results_dir()).unwrap_or(path);
    send(format!("/results/{}", rel.display()), body);
}

/// Ends the run: "ok", or an error message.
pub fn done(status: &str) {
    send("/done", status.as_bytes().to_vec());
}

/// Ends the run on panic. The request starts inside the hook because the module traps right
/// after it returns.
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let msg = format!("panic: {info}");
        web_sys::console::error_1(&msg.clone().into());
        let _ = start_post("/done", msg.as_bytes());
    }));
}

/// Logs to the browser console and forwards the given crates' info lines to the server.
struct WebLogger {
    forward: &'static [&'static str],
}

impl log::Log for WebLogger {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Info
    }

    fn log(&self, r: &log::Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let ours = self.forward.iter().any(|p| r.target().starts_with(p));
        if !ours && r.level() > log::Level::Warn {
            return;
        }
        let line = format!("{} {}: {}", r.level(), r.target(), r.args());
        web_sys::console::log_1(&line.clone().into());
        if ours || r.level() <= log::Level::Error {
            send("/log", line.into_bytes());
        }
    }

    fn flush(&self) {}
}

/// Installs the logger: info from crates whose target starts with one of `forward`, warnings
/// from all crates; errors are also forwarded to the server.
pub fn init_logger(forward: &'static [&'static str]) {
    let logger = Box::leak(Box::new(WebLogger { forward }));
    if log::set_logger(logger).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
}
