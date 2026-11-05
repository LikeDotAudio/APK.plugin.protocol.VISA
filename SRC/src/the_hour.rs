// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! THE HOUR, as this plugin obeys it — the owner's law of 2026-11-04: in the
//! ten seconds before every hour "there is a full complete shut down,
//! reconnection and pause of all recording".
//!
//! AUDIO.komand owns the schedule and publishes ONE retained document,
//! `APK.audio/Time/Hour` (contracts `timeHour`, payload `TimeHour`):
//! `{phase, hour, since, until?}`. This module reads it and answers two
//! questions for the rest of the plugin:
//!
//! * [`writes_held`] — `boom` or `reconnecting`: the write daemon bounces every
//!   `…/Write` (the bench is shut down) and the write daemon's hour thread
//!   drains, closes and re-opens every session (`write_daemon/the_hour.rs`).
//! * [`probes_held`] — the same, and `self_test` too: the heartbeat asks no
//!   `*IDN?` while an instrument may be in the middle of its own `*TST?` (a
//!   serial port has one conversation at a time).
//!
//! A HELD PHASE DECAYS AT `until` (+ [`GRACE_MS`]): a retained `boom` left by a
//! KOMAND that died mid-cycle must not hold this plugin for ever. No `until`
//! on a held phase is not trusted at all.
//!
//! Holds no MQTT client: the router feeds [`ingest`] and reads the answers.

use std::sync::atomic::{AtomicI64, AtomicU8, Ordering};

/// The topic. Spelled here because this crate is pinned to the sdk-v2.0 tag,
/// which predates the family; contracts `topics::time_hour()` builds the same
/// string.
pub const TOPIC: &str = "APK.audio/Time/Hour";

/// How long past `until` a hold is still honoured — the two clocks (KOMAND's
/// official one, this host's own) differ by a measured offset of milliseconds.
pub const GRACE_MS: i64 = 2_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Running = 0,
    Boom = 1,
    Reconnecting = 2,
    SelfTest = 3,
}

impl Phase {
    pub fn parse(word: &str) -> Option<Phase> {
        match word {
            "running" => Some(Phase::Running),
            "boom" => Some(Phase::Boom),
            "reconnecting" => Some(Phase::Reconnecting),
            "self_test" => Some(Phase::SelfTest),
            _ => None,
        }
    }

    fn from_u8(n: u8) -> Phase {
        match n {
            1 => Phase::Boom,
            2 => Phase::Reconnecting,
            3 => Phase::SelfTest,
            _ => Phase::Running,
        }
    }
}

/// One hour document, as far as this plugin reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Doc {
    pub phase: Phase,
    /// Unix ms. `None` on running — and on a held phase that forgot it, which
    /// is then read as running.
    pub until_ms: Option<i64>,
}

/// Read the document tolerantly: phase and until, nothing else. An empty or
/// unreadable payload is `running` — nothing holds without saying so.
pub fn parse(payload: &str) -> Doc {
    let running = Doc { phase: Phase::Running, until_ms: None };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(payload) else { return running };
    let Some(phase) = v.get("phase").and_then(|p| p.as_str()).and_then(Phase::parse) else { return running };
    let until_ms = v.get("until").and_then(|u| u.as_str()).and_then(apkaudio_contracts::time::unix_ms_from_iso);
    if phase != Phase::Running && until_ms.is_none() {
        return running;
    }
    Doc { phase, until_ms }
}

/// The phase in force at `now_ms` — a held phase past `until` + grace is over.
pub fn in_force(doc: &Doc, now_ms: i64) -> Phase {
    match doc.until_ms {
        Some(until) if now_ms < until + GRACE_MS => doc.phase,
        _ => Phase::Running,
    }
}

static PHASE: AtomicU8 = AtomicU8::new(Phase::Running as u8);
static UNTIL_MS: AtomicI64 = AtomicI64::new(0);

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Take a document off the bus. Returns the phase it puts in force, so the
/// caller can act on a change.
pub fn ingest(payload: &str) -> Phase {
    let doc = parse(payload);
    UNTIL_MS.store(doc.until_ms.unwrap_or(0), Ordering::SeqCst);
    PHASE.store(doc.phase as u8, Ordering::SeqCst);
    in_force(&doc, now_ms())
}

/// The phase in force now.
pub fn current() -> Phase {
    let doc = Doc {
        phase: Phase::from_u8(PHASE.load(Ordering::SeqCst)),
        until_ms: Some(UNTIL_MS.load(Ordering::SeqCst)).filter(|u| *u > 0),
    };
    in_force(&doc, now_ms())
}

/// When the current hold ends (unix ms), for the bounce message.
pub fn until_ms() -> i64 {
    UNTIL_MS.load(Ordering::SeqCst)
}

/// `boom` or `reconnecting`: every write is bounced.
pub fn writes_held() -> bool {
    matches!(current(), Phase::Boom | Phase::Reconnecting)
}

/// Writes held, or an instrument in its self-test: no heartbeat probe.
pub fn probes_held() -> bool {
    current() != Phase::Running
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOOM: &str = r#"{"phase":"boom","hour":"2026-11-04T16:00:00.000Z","since":"2026-11-04T15:59:50.000Z","until":"2026-11-04T15:59:53.000Z","official":true,"source":"komand","schemaVersion":1}"#;
    const UNTIL: i64 = 1_793_807_993_000; // 2026-11-04T15:59:53.000Z

    #[test]
    fn a_boom_holds_until_its_until_and_a_grace_after() {
        let doc = parse(BOOM);
        assert_eq!(doc, Doc { phase: Phase::Boom, until_ms: Some(UNTIL) });
        assert_eq!(in_force(&doc, UNTIL - 1), Phase::Boom);
        assert_eq!(in_force(&doc, UNTIL + GRACE_MS - 1), Phase::Boom);
        assert_eq!(in_force(&doc, UNTIL + GRACE_MS), Phase::Running, "a stale retained boom decays");
    }

    #[test]
    fn nothing_holds_without_saying_until_when() {
        assert_eq!(parse(r#"{"phase":"boom"}"#).phase, Phase::Running);
        assert_eq!(parse("").phase, Phase::Running);
        assert_eq!(parse("not json").phase, Phase::Running);
        assert_eq!(parse(r#"{"phase":"paused","until":"2026-11-04T15:59:53.000Z"}"#).phase, Phase::Running);
    }

    #[test]
    fn every_phase_word_is_the_contracts() {
        for (w, p) in [("boom", Phase::Boom), ("reconnecting", Phase::Reconnecting),
                       ("self_test", Phase::SelfTest), ("running", Phase::Running)] {
            assert_eq!(Phase::parse(w), Some(p));
        }
    }

    #[test]
    fn the_topic_is_the_time_family() {
        assert_eq!(TOPIC, format!("{}/Time/Hour", apkaudio_contracts::topics::ROOT));
    }
}
