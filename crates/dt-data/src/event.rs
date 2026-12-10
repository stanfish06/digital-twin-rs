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

#[cfg(test)]
mod tests {
    use super::*;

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
