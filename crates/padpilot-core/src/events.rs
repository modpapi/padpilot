use std::collections::VecDeque;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One thing that happened, for people and agents to read back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub seq: u64,
    pub at_ms: u64,
    pub kind: String,
    pub data: Value,
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// A ring of recent events, also appended to a JSONL file when one is given.
pub struct EventLog {
    inner: Mutex<Inner>,
    file: Option<PathBuf>,
    cap: usize,
}

struct Inner {
    next: u64,
    ring: VecDeque<Event>,
}

impl EventLog {
    pub fn new(file: Option<PathBuf>, cap: usize) -> EventLog {
        if let Some(dir) = file.as_ref().and_then(|f| f.parent()) {
            let _ = std::fs::create_dir_all(dir);
        }
        EventLog { inner: Mutex::new(Inner { next: 1, ring: VecDeque::new() }), file, cap: cap.max(1) }
    }

    pub fn push(&self, kind: &str, data: Value) -> Event {
        let ev = {
            let mut g = self.inner.lock().unwrap();
            let ev = Event { seq: g.next, at_ms: now_ms(), kind: kind.to_string(), data };
            g.next += 1;
            g.ring.push_back(ev.clone());
            while g.ring.len() > self.cap {
                g.ring.pop_front();
            }
            ev
        };
        tracing::info!(kind = %ev.kind, data = %ev.data, "event");
        if let Some(path) = &self.file {
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                if let Ok(line) = serde_json::to_string(&ev) {
                    let _ = writeln!(f, "{line}");
                }
            }
        }
        ev
    }

    /// Events with a sequence number above `seq` (0 for all kept).
    pub fn since(&self, seq: u64) -> Vec<Event> {
        let g = self.inner.lock().unwrap();
        g.ring.iter().filter(|e| e.seq > seq).cloned().collect()
    }

    pub fn last_seq(&self) -> u64 {
        self.inner.lock().unwrap().next - 1
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn events_since_returns_newer_only() {
        let log = EventLog::new(None, 100);
        let a = log.push("engine", json!({"up": true}));
        let b = log.push("session", json!({"playing": true}));
        assert_eq!(b.seq, a.seq + 1);
        let s = log.since(a.seq);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].kind, "session");
        assert_eq!(log.since(0).len(), 2);
    }

    #[test]
    fn events_ring_caps() {
        let log = EventLog::new(None, 3);
        for i in 0..5 { log.push("t", json!(i)); }
        let all = log.since(0);
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].data, json!(2));
    }

    #[test]
    fn events_append_to_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("events.jsonl");
        let log = EventLog::new(Some(p.clone()), 10);
        log.push("x", json!({"a": 1}));
        log.push("y", json!(null));
        let text = std::fs::read_to_string(&p).unwrap();
        assert_eq!(text.lines().count(), 2);
        let first: Event = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        assert_eq!(first.kind, "x");
    }
}

