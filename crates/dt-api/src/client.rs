//! WebSocket client with one interface on both targets. Frames sent before the socket opens are
//! queued. `poll` never blocks; call it once per frame.

use crate::wire::{BATCH_OPCODE, ClientMsg, ServerMsg, decode_batch};
use dt_data::Sample;

#[derive(Debug)]
pub enum Incoming {
    Opened,
    Control(ServerMsg),
    Batch(Vec<Sample>),
    Closed(String),
}

fn parse_text(s: &str) -> Incoming {
    match serde_json::from_str::<ServerMsg>(s) {
        Ok(m) => Incoming::Control(m),
        Err(e) => Incoming::Control(ServerMsg::Error {
            message: format!("bad control frame: {e}"),
        }),
    }
}

fn parse_binary(b: &[u8]) -> Option<Incoming> {
    match b.first() {
        Some(&BATCH_OPCODE) => Some(match decode_batch(b) {
            Ok(s) => Incoming::Batch(s),
            Err(e) => Incoming::Control(ServerMsg::Error { message: e }),
        }),
        _ => None,
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use super::*;
    use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
    use std::time::Duration;
    use tungstenite::Message;

    enum Out {
        Text(String),
        Binary(Vec<u8>),
    }

    /// A socket thread owns the connection; channels carry frames in and out.
    pub struct Connection {
        tx: Sender<Out>,
        rx: Receiver<Incoming>,
    }

    impl Connection {
        pub fn connect(url: &str) -> Self {
            let (tx, out_rx) = channel::<Out>();
            let (in_tx, rx) = channel::<Incoming>();
            let url = url.to_owned();
            // A twin with many live layers starts with more than the 16 MB that a frame has by default.
            let config = tungstenite::protocol::WebSocketConfig::default()
                .max_message_size(None)
                .max_frame_size(None);
            std::thread::spawn(move || {
                let (mut ws, _) = match tungstenite::client::connect_with_config(&url, Some(config), 3) {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = in_tx.send(Incoming::Closed(format!("connect {url}: {e}")));
                        return;
                    }
                };
                // Short read timeout so the same thread can also send.
                if let tungstenite::stream::MaybeTlsStream::Plain(s) = ws.get_ref() {
                    let _ = s.set_read_timeout(Some(Duration::from_millis(5)));
                }
                let _ = in_tx.send(Incoming::Opened);
                loop {
                    loop {
                        match out_rx.try_recv() {
                            Ok(Out::Text(t)) => {
                                let _ = ws.send(Message::text(t));
                            }
                            Ok(Out::Binary(b)) => {
                                let _ = ws.send(Message::binary(b));
                            }
                            Err(TryRecvError::Empty) => break,
                            // The Connection was dropped.
                            Err(TryRecvError::Disconnected) => {
                                let _ = ws.close(None);
                                return;
                            }
                        }
                    }
                    let msg = match ws.read() {
                        Ok(m) => m,
                        Err(tungstenite::Error::Io(e))
                            if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) =>
                        {
                            continue;
                        }
                        Err(e) => {
                            let _ = in_tx.send(Incoming::Closed(e.to_string()));
                            return;
                        }
                    };
                    let inc = match msg {
                        Message::Text(t) => Some(parse_text(&t)),
                        Message::Binary(b) => parse_binary(&b),
                        Message::Close(c) => Some(Incoming::Closed(c.map_or(String::new(), |c| c.reason.to_string()))),
                        _ => None,
                    };
                    if let Some(i) = inc
                        && in_tx.send(i).is_err()
                    {
                        return;
                    }
                }
            });
            Self { tx, rx }
        }

        pub fn send(&self, m: &ClientMsg) {
            let _ = self.tx.send(Out::Text(serde_json::to_string(m).expect("serializable")));
        }

        pub fn send_binary(&self, b: Vec<u8>) {
            let _ = self.tx.send(Out::Binary(b));
        }

        pub fn poll(&self) -> Vec<Incoming> {
            self.rx.try_iter().collect()
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod imp {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::prelude::Closure;

    enum Out {
        Text(String),
        Binary(Vec<u8>),
    }

    #[derive(Default)]
    struct Shared {
        incoming: Vec<Incoming>,
        open: bool,
        pending: Vec<Out>,
    }

    /// The browser's WebSocket; its callbacks push into a queue that `poll` drains.
    pub struct Connection {
        ws: Option<web_sys::WebSocket>,
        shared: Rc<RefCell<Shared>>,
        _callbacks: Vec<Closure<dyn FnMut(wasm_bindgen::JsValue)>>,
    }

    fn send_now(ws: &web_sys::WebSocket, o: &Out) {
        let _ = match o {
            Out::Text(t) => ws.send_with_str(t),
            Out::Binary(b) => ws.send_with_u8_array(b),
        };
    }

    impl Connection {
        pub fn connect(url: &str) -> Self {
            let shared = Rc::new(RefCell::new(Shared::default()));
            let ws = match web_sys::WebSocket::new(url) {
                Ok(ws) => ws,
                Err(e) => {
                    shared
                        .borrow_mut()
                        .incoming
                        .push(Incoming::Closed(format!("connect {url}: {e:?}")));
                    return Self {
                        ws: None,
                        shared,
                        _callbacks: Vec::new(),
                    };
                }
            };
            ws.set_binary_type(web_sys::BinaryType::Arraybuffer);
            let mut callbacks = Vec::new();
            {
                let sh = shared.clone();
                let w = ws.clone();
                let cb = Closure::<dyn FnMut(wasm_bindgen::JsValue)>::new(move |_| {
                    let mut s = sh.borrow_mut();
                    s.open = true;
                    for o in std::mem::take(&mut s.pending) {
                        send_now(&w, &o);
                    }
                    s.incoming.push(Incoming::Opened);
                });
                ws.set_onopen(Some(cb.as_ref().unchecked_ref()));
                callbacks.push(cb);
            }
            {
                let sh = shared.clone();
                let cb = Closure::<dyn FnMut(wasm_bindgen::JsValue)>::new(move |e: wasm_bindgen::JsValue| {
                    let e: web_sys::MessageEvent = e.unchecked_into();
                    let data = e.data();
                    let inc = if let Some(t) = data.as_string() {
                        Some(parse_text(&t))
                    } else {
                        parse_binary(&js_sys::Uint8Array::new(&data).to_vec())
                    };
                    if let Some(i) = inc {
                        sh.borrow_mut().incoming.push(i);
                    }
                });
                ws.set_onmessage(Some(cb.as_ref().unchecked_ref()));
                callbacks.push(cb);
            }
            {
                let sh = shared.clone();
                let cb = Closure::<dyn FnMut(wasm_bindgen::JsValue)>::new(move |e: wasm_bindgen::JsValue| {
                    let e: web_sys::CloseEvent = e.unchecked_into();
                    sh.borrow_mut()
                        .incoming
                        .push(Incoming::Closed(format!("closed ({}) {}", e.code(), e.reason())));
                });
                ws.set_onclose(Some(cb.as_ref().unchecked_ref()));
                callbacks.push(cb);
            }
            Self {
                ws: Some(ws),
                shared,
                _callbacks: callbacks,
            }
        }

        fn push(&self, o: Out) {
            let Some(ws) = &self.ws else { return };
            let mut s = self.shared.borrow_mut();
            if s.open {
                send_now(ws, &o);
            } else {
                s.pending.push(o);
            }
        }

        pub fn send(&self, m: &ClientMsg) {
            self.push(Out::Text(serde_json::to_string(m).expect("serializable")));
        }

        pub fn send_binary(&self, b: Vec<u8>) {
            self.push(Out::Binary(b));
        }

        pub fn poll(&self) -> Vec<Incoming> {
            std::mem::take(&mut self.shared.borrow_mut().incoming)
        }
    }

    impl Drop for Connection {
        fn drop(&mut self) {
            if let Some(ws) = &self.ws {
                let _ = ws.close();
            }
        }
    }
}

pub use imp::Connection;
