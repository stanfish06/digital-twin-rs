use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// A UI or scene event, with CloudEvents 1.0 attribute names. `type` is reverse-DNS style:
/// `dt.part.click`, `dt.part.hover`, `dt.camera.move`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub id: String,
    pub source: String,
    #[serde(rename = "type")]
    pub kind: String,
    /// RFC 3339 UTC time.
    pub time: String,
    #[serde(default)]
    pub data: serde_json::Value,
}

impl Event {
    /// An event stamped with the current wall-clock time; `seq` makes `id` unique per source.
    pub fn now(source: &str, seq: u64, kind: &str, data: serde_json::Value) -> Self {
        let ns = web_time::SystemTime::now()
            .duration_since(web_time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as i64);
        Self {
            id: format!("{source}-{seq}"),
            source: source.to_owned(),
            kind: kind.to_owned(),
            time: rfc3339(ns),
            data,
        }
    }

    /// Hover and camera events keep only the latest; a consumer wants where things are now.
    pub fn conflates(&self) -> bool {
        matches!(self.kind.as_str(), "dt.part.hover" | "dt.camera.move")
    }

    /// Whether `pattern` selects this event: an exact type, or a prefix ending in `*`.
    pub fn matches(&self, pattern: &str) -> bool {
        match pattern.strip_suffix('*') {
            Some(prefix) => self.kind.starts_with(prefix),
            None => self.kind == pattern,
        }
    }
}

/// Formats nanoseconds since the Unix epoch as RFC 3339 UTC with milliseconds.
pub fn rfc3339(ns: i64) -> String {
    let ms = ns.div_euclid(1_000_000);
    let (secs, milli) = (ms.div_euclid(1000), ms.rem_euclid(1000));
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from days since 1970-01-01 (H. Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{milli:03}Z",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

/// Bounded queue for one event consumer. Conflating events replace the queued event of the
/// same type; others drop the oldest event when full and count the loss.
#[derive(Debug)]
pub struct Sink {
    queue: VecDeque<Event>,
    capacity: usize,
    pub dropped: u64,
}

impl Sink {
    pub fn new(capacity: usize) -> Self {
        Self {
            queue: VecDeque::new(),
            capacity: capacity.max(1),
            dropped: 0,
        }
    }

    pub fn push(&mut self, e: Event) {
        if e.conflates()
            && let Some(slot) = self.queue.iter_mut().find(|q| q.kind == e.kind)
        {
            *slot = e;
            return;
        }
        if self.queue.len() == self.capacity {
            self.queue.pop_front();
            self.dropped += 1;
        }
        self.queue.push_back(e);
    }

    pub fn pop(&mut self) -> Option<Event> {
        self.queue.pop_front()
    }

    pub fn len(&self) -> usize {
        self.queue.len()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
}

/// Events a hook emits while it runs; `Bus::dispatch` queues them after the hook returns.
#[derive(Debug, Default)]
pub struct Emitter {
    pending: Vec<(String, serde_json::Value)>,
}

impl Emitter {
    pub fn emit(&mut self, kind: &str, data: serde_json::Value) {
        self.pending.push((kind.to_owned(), data));
    }
}

/// Identifies a hook for `Bus::off`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HookId(u64);

type Hook<C> = Box<dyn FnMut(&Event, &mut C, &mut Emitter)>;

/// The viewer's event queue and its hooks. Input and components `emit` events; `dispatch`
/// runs the hooks of each queued event in order against a context `C` and hands the events on
/// to the outside sinks. Events emitted inside a hook join the queue and run in the same
/// `dispatch`, after the events already queued (gpui flushes effects the same way).
pub struct Bus<C> {
    source: String,
    seq: u64,
    queue: Sink,
    hooks: Vec<(u64, String, Hook<C>)>,
    next_hook: u64,
}

/// Events one `dispatch` runs at most; the rest wait for the next call, so hooks that keep
/// emitting cannot stall a frame.
pub const MAX_DISPATCH: usize = 1024;

impl<C> Bus<C> {
    /// `source` names this viewer in event ids; `capacity` bounds the queue (`Sink` policy).
    pub fn new(source: &str, capacity: usize) -> Self {
        Self {
            source: source.to_owned(),
            seq: 0,
            queue: Sink::new(capacity),
            hooks: Vec::new(),
            next_hook: 0,
        }
    }

    /// Runs `hook` for every event whose type matches `pattern` (exact, or a prefix ending in
    /// `*`). Hooks run in the order they were added.
    pub fn on(&mut self, pattern: &str, hook: impl FnMut(&Event, &mut C, &mut Emitter) + 'static) -> HookId {
        self.next_hook += 1;
        self.hooks.push((self.next_hook, pattern.to_owned(), Box::new(hook)));
        HookId(self.next_hook)
    }

    pub fn off(&mut self, id: HookId) {
        self.hooks.retain(|(h, ..)| *h != id.0);
    }

    pub fn emit(&mut self, kind: &str, data: serde_json::Value) {
        self.seq += 1;
        self.queue.push(Event::now(&self.source, self.seq, kind, data));
    }

    /// Events lost to a full queue.
    pub fn dropped(&self) -> u64 {
        self.queue.dropped
    }

    /// Runs the hooks of queued events, including those the hooks emit, and returns the events
    /// that ran, in order.
    pub fn dispatch(&mut self, ctx: &mut C) -> Vec<Event> {
        let mut done = Vec::new();
        let mut emitter = Emitter::default();
        while done.len() < MAX_DISPATCH {
            let Some(event) = self.queue.pop() else { break };
            for (_, pattern, hook) in &mut self.hooks {
                if event.matches(pattern) {
                    hook(&event, ctx, &mut emitter);
                }
            }
            for (kind, data) in emitter.pending.drain(..) {
                self.seq += 1;
                self.queue.push(Event::now(&self.source, self.seq, &kind, data));
            }
            done.push(event);
        }
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hooks_run_in_order_and_emitted_events_follow_the_queue() {
        let mut bus: Bus<Vec<String>> = Bus::new("t", 16);
        bus.on("dt.part.click", |e, log, emit| {
            log.push(format!("select {}", e.data));
            emit.emit("dt.panel.open", e.data.clone());
        });
        bus.on("dt.*", |e, log, _| log.push(format!("all {}", e.kind)));
        bus.emit("dt.part.click", serde_json::json!(7));
        bus.emit("dt.camera.move", serde_json::json!(0));
        let mut log = Vec::new();
        let ran: Vec<String> = bus.dispatch(&mut log).into_iter().map(|e| e.kind).collect();
        assert_eq!(ran, ["dt.part.click", "dt.camera.move", "dt.panel.open"]);
        assert_eq!(
            log,
            [
                "select 7",
                "all dt.part.click",
                "all dt.camera.move",
                "all dt.panel.open"
            ]
        );
    }

    #[test]
    fn a_hook_that_always_emits_is_cut_off_per_dispatch_and_off_removes_it() {
        let mut bus: Bus<u32> = Bus::new("t", 4);
        let id = bus.on("loop", |_, n, emit| {
            *n += 1;
            emit.emit("loop", serde_json::Value::Null);
        });
        bus.emit("loop", serde_json::Value::Null);
        let mut n = 0;
        assert_eq!(bus.dispatch(&mut n).len(), MAX_DISPATCH);
        assert_eq!(n, MAX_DISPATCH as u32);
        bus.off(id);
        bus.dispatch(&mut n);
        assert_eq!(n, MAX_DISPATCH as u32, "no hook after off");
    }

    fn ev(kind: &str, n: i64) -> Event {
        Event {
            id: n.to_string(),
            source: "t".into(),
            kind: kind.into(),
            time: String::new(),
            data: serde_json::json!(n),
        }
    }

    #[test]
    fn hover_conflates_and_clicks_drop_oldest_with_a_count() {
        let mut s = Sink::new(2);
        s.push(ev("dt.part.hover", 1));
        s.push(ev("dt.part.hover", 2));
        assert_eq!(s.len(), 1);
        assert_eq!(s.pop().unwrap().data, serde_json::json!(2), "latest hover kept");
        for n in 0..3 {
            s.push(ev("dt.part.click", n));
        }
        assert_eq!(s.dropped, 1);
        assert_eq!(s.pop().unwrap().data, serde_json::json!(1), "oldest click dropped");
    }

    #[test]
    fn rfc3339_formats_known_instants() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00.000Z");
        // 2000-02-29T12:34:56.789Z, a leap day.
        assert_eq!(rfc3339(951_827_696_789_000_000), "2000-02-29T12:34:56.789Z");
    }

    #[test]
    fn patterns_match_exact_types_and_prefixes() {
        let e = ev("dt.part.click", 0);
        assert!(e.matches("dt.part.click") && e.matches("dt.*") && e.matches("*"));
        assert!(!e.matches("dt.part.hover") && !e.matches("dt.part"));
    }
}
