// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! THE EXCHANGE TRACE — every low-level step of ONE job, for "🐞 Retry with
//! debug" (owner, 2026-11-11: "this retries the command and follows the scpi
//! commands in a debugger").
//!
//! A row of the device window's Failed Commands log said `write error 15 —
//! :SYSTem:ERRor? did not answer either` and nothing else: which link, which
//! GPIB address, what bytes went out, which read gave up, whether the clear
//! was sent. This is that, step by step, in time order — the host's turn, the
//! portmapper, the connect, create_link, each device_write and device_read
//! with its bytes and latency, the device clear, destroy_link, the error-queue
//! drain and its answers, and the verdict.
//!
//! OPT-IN, PER JOB, NEVER ON BY DEFAULT. A `/Write` envelope that says
//! `"trace": true` (with its asker's `correlation_id`) installs a sink on the
//! worker thread for that one job ([`start`]); every [`step`] below is a
//! thread-local read that returns at once when no sink is installed, and its
//! fields are built only when one is (the closure). No sink, no traffic.
//!
//! THREAD-LOCAL IS EXACT HERE: one job runs start to finish on one worker
//! thread — the exchange, the diagnosis's error query, the clear — and no
//! other job runs on that thread meanwhile, so a step can only belong to the
//! traced job.

use std::cell::RefCell;
use std::time::Instant;

use serde_json::{json, Map, Value};

/// Where each step goes as it happens (the worker publishes it on the bus).
pub type Sink = Box<dyn FnMut(&Value)>;

struct Active {
    /// Whose job this is (its asker's `correlation_id`).
    label: String,
    started: Instant,
    seq: u32,
    sink: Sink,
    steps: Vec<Value>,
}

thread_local! {
    static ACTIVE: RefCell<Option<Active>> = const { RefCell::new(None) };
}

/// Is a trace being kept on this thread right now?
pub fn on() -> bool {
    ACTIVE.with(|a| a.borrow().is_some())
}

/// Record one step: `name` and the fields `fields()` gives (an object), with
/// its sequence number and milliseconds since the trace started. Nothing at
/// all — not even the fields — when no trace is on.
pub fn step(name: &str, fields: impl FnOnce() -> Value) {
    ACTIVE.with(|a| {
        let mut a = a.borrow_mut();
        let Some(active) = a.as_mut() else { return };
        active.seq += 1;
        let mut doc = Map::new();
        doc.insert("seq".into(), active.seq.into());
        doc.insert("t_ms".into(), json!(ms_since(active.started)));
        doc.insert("step".into(), name.into());
        if let Value::Object(more) = fields() {
            doc.extend(more);
        }
        let doc = Value::Object(doc);
        (active.sink)(&doc);
        active.steps.push(doc);
    });
}

/// The trace of one job, kept until [`Trace::finish`] (or dropped: the sink
/// is removed either way, so a panic cannot leave the thread tracing).
pub struct Trace(());

/// Start tracing the job `label` on this thread. A trace already running is replaced.
pub fn start(label: &str, sink: Sink) -> Trace {
    ACTIVE.with(|a| *a.borrow_mut() = Some(Active { label: label.to_string(), started: Instant::now(), seq: 0, sink,
                                                     steps: Vec::new() }));
    Trace(())
}

/// The job being traced on this thread, if any — so an answer said for ANOTHER
/// job meanwhile (a held unit's queue, answered at once) never carries this trace.
pub fn label() -> Option<String> {
    ACTIVE.with(|a| a.borrow().as_ref().map(|a| a.label.clone()))
}

/// Every step so far, in order (the trace goes on).
pub fn steps() -> Vec<Value> {
    ACTIVE.with(|a| a.borrow().as_ref().map(|a| a.steps.clone()).unwrap_or_default())
}

impl Trace {
    /// Every step recorded, in order; the thread stops tracing.
    pub fn finish(self) -> Vec<Value> {
        ACTIVE.with(|a| a.borrow_mut().take().map(|a| a.steps).unwrap_or_default())
    }
}

impl Drop for Trace {
    fn drop(&mut self) {
        let _ = ACTIVE.try_with(|a| a.borrow_mut().take());
    }
}

/// The most bytes of one wire buffer a step shows; the length is always said.
pub const SHOW_BYTES: usize = 256;

/// Bytes as a reader sees them on a wire: printable ASCII as itself, `\n`,
/// `\r`, `\t` spelled, anything else `\xNN` — so a terminator or a stray
/// control byte is visible. Cut at [`SHOW_BYTES`], saying how much was left.
pub fn show(bytes: &[u8]) -> String {
    let mut out = String::new();
    for b in bytes.iter().take(SHOW_BYTES) {
        match *b {
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            b'\\' => out.push_str("\\\\"),
            b if b.is_ascii_graphic() || b == b' ' => out.push(b as char),
            b => out.push_str(&format!("\\x{b:02x}")),
        }
    }
    if bytes.len() > SHOW_BYTES {
        out.push_str(&format!("… (+{} bytes)", bytes.len() - SHOW_BYTES));
    }
    out
}

/// Milliseconds since `t`, to a tenth.
pub fn ms_since(t: Instant) -> f64 {
    (t.elapsed().as_secs_f64() * 10_000.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn nothing_is_built_or_said_when_no_trace_is_on() {
        assert!(!on());
        step("never", || panic!("fields built with no trace on"));
    }

    #[test]
    fn a_trace_keeps_its_steps_in_order_and_says_each_as_it_happens() {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let h = heard.clone();
        let t = start("retry-1", Box::new(move |s: &Value| h.lock().unwrap().push(s["step"].as_str().unwrap().to_string())));
        assert!(on());
        assert_eq!(label().as_deref(), Some("retry-1"));
        step("connect", || json!({"addr": "10.0.0.5:1024"}));
        step("write", || json!({"bytes": 6}));
        assert_eq!(steps().len(), 2);
        let steps = t.finish();
        assert!(!on(), "finish stops tracing");
        assert_eq!(steps.len(), 2);
        assert_eq!((steps[0]["seq"].as_u64(), steps[1]["seq"].as_u64()), (Some(1), Some(2)));
        assert_eq!(steps[0]["addr"], "10.0.0.5:1024");
        assert!(steps[1]["t_ms"].as_f64().unwrap() >= steps[0]["t_ms"].as_f64().unwrap());
        assert_eq!(*heard.lock().unwrap(), vec!["connect", "write"]);
    }

    #[test]
    fn a_dropped_trace_leaves_the_thread_quiet() {
        {
            let _t = start("x", Box::new(|_| {}));
            assert!(on());
        }
        assert!(!on());
    }

    #[test]
    fn wire_bytes_show_their_terminator_and_control_bytes() {
        assert_eq!(show(b"*IDN?\n"), "*IDN?\\n");
        assert_eq!(show(b"+0,\"No error\"\r\n"), "+0,\"No error\"\\r\\n");
        assert_eq!(show(&[0x01, b'A', 0xff]), "\\x01A\\xff");
        let long = vec![b'x'; SHOW_BYTES + 10];
        assert!(show(&long).ends_with("… (+10 bytes)"));
    }
}
