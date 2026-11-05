// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! What a declared instrument's sheet says that the daemons need BETWEEN scan
//! passes, written by `visa_scan::pass::declared` on every pass:
//!
//! * ALWAYS ON (`declared.always_on`). Owner, 2026-11-04: "assume it's always
//!   on" — the HP 3235 router. It answers nothing, so the only evidence there
//!   ever was is its gateway's word, and asking for that on every sweep and
//!   every heartbeat made it slow and made it flap `stale` ↔ `declared`. An
//!   always-on device is published present on its sheet's word, carries
//!   `always_on: "1"` in its document, and is stepped over by the sweep's clean
//!   slate (`clean_slate`), the five-minute trust window (`heartbeat`) and the
//!   hour's `*IDN?` reconnect (`write_daemon::the_hour`). A deliberate,
//!   per-device exception to "nothing unverified is trusted", declared in the
//!   one place that knows the box.
//! * LISTEN-ONLY (`declared.listen_only`): never sent a query — the hour's
//!   reconnect would spend the whole probe timeout on it, holding the GPIB
//!   gateway every other instrument on it is queued behind.
//! * ON THE HOUR (`declared.on_the_hour`): commands sent at EXACTLY hh:00:00 by
//!   this host's clock — the router's chak-chuck, Close_All then Open_All, so
//!   the frame is heard to work every hour and ends with nothing connected.
//!   Sent straight to the instrument, past the hour's write hold: the hold
//!   bounces what the bench asks for while it is shut down, and this is the
//!   reset itself.

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Duration;

use apkaudio_visa::instrument;
use apkaudio_visa::settings::settings;

/// The document field an always-on device carries.
pub(crate) const ALWAYS_ON_FIELD: &str = "always_on";

/// One declared instrument's top-of-the-hour commands.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Chime {
    pub(crate) prefix: String,
    pub(crate) resource: String,
    pub(crate) model: String,
    /// SCPI, already resolved from the model's KOMAND table.
    pub(crate) scpi: Vec<String>,
    /// The pause between two commands, so two clacks are heard as two.
    pub(crate) gap: Duration,
}

#[derive(Default)]
struct Registry {
    always_on: HashSet<String>,
    listen_only: HashSet<String>,
    chimes: Vec<Chime>,
}

static REGISTRY: Mutex<Option<Registry>> = Mutex::new(None);

fn with<T>(f: impl FnOnce(&mut Registry) -> T) -> T {
    let mut guard = REGISTRY.lock().unwrap();
    f(guard.get_or_insert_with(Registry::default))
}

/// Replace what the sheets declared — one call per scan pass, so a sheet that
/// drops a flag drops it here on the next pass.
pub(crate) fn replace(always_on: HashSet<String>, listen_only: HashSet<String>, chimes: Vec<Chime>) {
    with(|r| *r = Registry { always_on, listen_only, chimes });
}

/// Is this resource declared always on?
pub(crate) fn is_always_on(resource: &str) -> bool {
    with(|r| r.always_on.contains(resource))
}

/// Is this resource declared listen-only (never to be sent a query)?
pub(crate) fn is_listen_only(resource: &str) -> bool {
    with(|r| r.listen_only.contains(resource))
}

/// Does this device document say it is always on?
pub(crate) fn doc_is_always_on(doc: &serde_json::Map<String, serde_json::Value>) -> bool {
    match doc.get(ALWAYS_ON_FIELD) {
        Some(serde_json::Value::String(s)) => matches!(s.trim(), "1" | "true"),
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::Number(n)) => n.as_u64() == Some(1),
        _ => false,
    }
}

fn chimes() -> Vec<Chime> {
    with(|r| r.chimes.clone())
}

const HOUR_MS: u128 = 3_600_000;

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// The next top of the hour after `now_ms`, in unix ms.
fn next_hour(now_ms: u128) -> u128 {
    (now_ms / HOUR_MS + 1) * HOUR_MS
}

/// Start the top-of-the-hour thread. It sleeps to hh:00:00 — in steps of at
/// most 30 s, so a clock that is stepped (NTP) is followed rather than slept
/// through — and sends every declared chime, each instrument on its own thread
/// so two frames clack together.
pub(crate) fn spawn_chime(client: rumqttc::Client) {
    std::thread::spawn(move || loop {
        let at = next_hour(now_ms());
        loop {
            let now = now_ms();
            if now >= at {
                break;
            }
            std::thread::sleep(Duration::from_millis(((at - now) as u64).min(30_000)));
        }
        let late_ms = now_ms().saturating_sub(at);
        for chime in chimes() {
            let client = client.clone();
            std::thread::spawn(move || ring(&client, &chime, late_ms));
        }
        // Never twice for one hour, however the clock moved.
        std::thread::sleep(Duration::from_millis(1_000));
    });
}

fn ring(client: &rumqttc::Client, chime: &Chime, late_ms: u128) {
    let mut said = Vec::new();
    for (i, scpi) in chime.scpi.iter().enumerate() {
        if i > 0 && !chime.gap.is_zero() {
            std::thread::sleep(chime.gap);
        }
        let outcome = instrument::write(&chime.resource, scpi, settings());
        let ok = outcome.is_ok();
        super::write_daemon::publish_done(client, &chime.prefix, &chime.resource, scpi,
                                          outcome.as_ref().map(|_| ()).map_err(|e| e.as_str()));
        said.push(format!("{scpi}{}", if ok { "" } else { " ✗" }));
        if !ok {
            break;
        }
    }
    let all = said.len() == chime.scpi.len() && !said.iter().any(|s| s.ends_with('✗'));
    // On the device's own document, so its touch panel's status says it: when
    // the frame last chimed, what it was sent, and whether every step went.
    super::publish::publish_patch(client, &chime.prefix, &[
        ("last_chime", serde_json::Value::from(said.join(" → "))),
        ("last_chime_at", serde_json::Value::from(apkaudio_bench::device_doc::now_secs().to_string())),
        ("last_chime_ok", serde_json::Value::from(if all { "1" } else { "0" })),
    ]);
    super::scan_log(client, if all { "info" } else { "warn" }, format!(
        "THE HOUR — {} on the hour (+{late_ms} ms): {}",
        chime.model, said.join(" → ")));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_next_hour_is_the_next_whole_hour() {
        assert_eq!(next_hour(0), HOUR_MS);
        assert_eq!(next_hour(HOUR_MS - 1), HOUR_MS);
        assert_eq!(next_hour(HOUR_MS), 2 * HOUR_MS, "AT the hour, the next one is an hour on");
    }

    #[test]
    fn a_document_says_always_on_in_any_spelling_the_bus_carries() {
        let doc = |v: serde_json::Value| json!({ "always_on": v }).as_object().unwrap().clone();
        assert!(doc_is_always_on(&doc(json!("1"))));
        assert!(doc_is_always_on(&doc(json!(true))));
        assert!(doc_is_always_on(&doc(json!(1))));
        assert!(!doc_is_always_on(&doc(json!("0"))));
        assert!(!doc_is_always_on(&json!({}).as_object().unwrap().clone()));
    }

    #[test]
    fn a_pass_replaces_what_the_last_one_declared() {
        replace(["R1".to_string()].into(), ["R1".to_string()].into(), vec![]);
        assert!(is_always_on("R1") && is_listen_only("R1"));
        replace(HashSet::new(), HashSet::new(), vec![]);
        assert!(!is_always_on("R1") && !is_listen_only("R1"));
    }
}
