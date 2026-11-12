// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! What each unit is doing, from its REAL transactions (owner, 2026-11-06):
//!
//! * **busy** — a real transaction (a Write or a query off the bus) is on it now.
//! * **ready** — a real transaction answered within `activity_ready_ms` (30 s):
//!   it is assumed at the ready, and nothing pokes it.
//! * **standby** — nothing real for `activity_standby_ms` (40 s): waiting.
//! * **wake** — in standby for `activity_wake_ms` (60 s) since the last real
//!   answer or the last wake: the heartbeat may ask it once.
//!
//! The heartbeat asks ONLY a unit that is due a wake — never one that is busy,
//! never one a real answer has just vouched for. A probe is not a real
//! transaction: it neither marks busy nor resets the clocks; only a wake does.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::settings::Settings;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Busy,
    Ready,
    Standby,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Busy => "busy",
            State::Ready => "ready",
            State::Standby => "standby",
        }
    }
}

#[derive(Default, Clone)]
struct Unit {
    in_flight: u32,
    last_answer: Option<Instant>,
    last_wake: Option<Instant>,
    /// What was last said on the bus, so a state is published once per change.
    said: Option<State>,
}

/// The three clocks, from config.ini.
#[derive(Clone, Copy, Debug)]
pub struct Clocks {
    pub ready: Duration,
    pub standby: Duration,
    pub wake: Duration,
}

impl Clocks {
    pub fn of(s: &Settings) -> Clocks {
        Clocks { ready: s.activity_ready, standby: s.activity_standby, wake: s.activity_wake }
    }
}

fn units() -> &'static Mutex<HashMap<String, Unit>> {
    static UNITS: OnceLock<Mutex<HashMap<String, Unit>>> = OnceLock::new();
    UNITS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn key(resource: &str) -> String {
    resource.trim().to_ascii_lowercase()
}

/// Held for as long as a real transaction is on `resource`. Say [`Busy::answered`]
/// when it got its answer; dropped without that, the clocks are left alone.
pub struct Busy {
    key: String,
    answered: bool,
}

/// A real transaction starts on `resource`.
pub fn busy(resource: &str) -> Busy {
    let key = key(resource);
    units().lock().unwrap().entry(key.clone()).or_default().in_flight += 1;
    Busy { key, answered: false }
}

impl Busy {
    pub fn answered(&mut self) {
        self.answered = true;
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        let mut map = units().lock().unwrap();
        let unit = map.entry(self.key.clone()).or_default();
        unit.in_flight = unit.in_flight.saturating_sub(1);
        if self.answered {
            unit.last_answer = Some(Instant::now());
        }
    }
}

fn state_of(unit: &Unit, now: Instant, c: Clocks) -> State {
    if unit.in_flight > 0 {
        return State::Busy;
    }
    match unit.last_answer {
        Some(t) if now.saturating_duration_since(t) < c.standby => State::Ready,
        _ => State::Standby,
    }
}

/// What `resource` is doing now.
pub fn state(resource: &str, c: Clocks) -> State {
    let map = units().lock().unwrap();
    map.get(&key(resource)).map(|u| state_of(u, Instant::now(), c)).unwrap_or(State::Standby)
}

/// Is `resource` due a wake? Not busy, no real answer within `ready`, and
/// `wake` since the later of its last real answer and its last wake. A unit
/// never touched is due at once (that is its first heartbeat).
pub fn due_wake(resource: &str, c: Clocks) -> bool {
    due_wake_at(resource, Instant::now(), c)
}

fn due_wake_at(resource: &str, now: Instant, c: Clocks) -> bool {
    let map = units().lock().unwrap();
    let Some(u) = map.get(&key(resource)) else { return true };
    if u.in_flight > 0 {
        return false;
    }
    if u.last_answer.is_some_and(|t| now.saturating_duration_since(t) < c.ready) {
        return false;
    }
    let last = u.last_answer.max(u.last_wake);
    last.is_none_or(|t| now.saturating_duration_since(t) >= c.wake)
}

/// How long ago `resource` last gave a real answer (a transaction said
/// [`Busy::answered`]), or `None` when it never has. A real answer is proof the
/// unit is there, as itself — the trust window banks it (ROAD-3743: a meter kept
/// busy by an open panel never idled for a heartbeat, went stale after 300 s
/// while answering every two seconds, and the recorder wrote a NULL per value).
pub fn last_answer_age(resource: &str) -> Option<std::time::Duration> {
    let map = units().lock().unwrap();
    map.get(&key(resource))
        .and_then(|u| u.last_answer)
        .map(|t| Instant::now().saturating_duration_since(t))
}

/// The heartbeat woke `resource` (asked it once): its wake clock restarts.
pub fn woke(resource: &str) {
    units().lock().unwrap().entry(key(resource)).or_default().last_wake = Some(Instant::now());
}

/// The state to publish for `resource`, if it changed since the last one said.
pub fn changed(resource: &str, c: Clocks) -> Option<State> {
    let mut map = units().lock().unwrap();
    let unit = map.entry(key(resource)).or_default();
    let now = state_of(unit, Instant::now(), c);
    if unit.said == Some(now) {
        return None;
    }
    unit.said = Some(now);
    Some(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    const C: Clocks = Clocks {
        ready: Duration::from_secs(30),
        standby: Duration::from_secs(40),
        wake: Duration::from_secs(60),
    };

    #[test]
    fn busy_then_ready_then_standby_then_due_a_wake() {
        let r = "TCPIP::activity-test::gpib7,1::INSTR";
        assert!(due_wake(r, C), "never touched: its first heartbeat is due");
        let mut b = busy(r);
        assert_eq!(state(r, C), State::Busy);
        assert!(!due_wake(r, C), "never woken while busy");
        b.answered();
        drop(b);
        assert_eq!(state(r, C), State::Ready);
        let t = Instant::now();
        assert!(!due_wake_at(r, t + Duration::from_secs(29), C), "assumed ready for 30 s");
        assert!(!due_wake_at(r, t + Duration::from_secs(45), C), "standby, not yet a minute");
        assert!(due_wake_at(r, t + Duration::from_secs(61), C), "a minute: woken up");
        let map = units().lock().unwrap();
        let u = map.get(&key(r)).unwrap();
        assert_eq!(state_of(u, t + Duration::from_secs(35), C), State::Ready);
        assert_eq!(state_of(u, t + Duration::from_secs(41), C), State::Standby);
    }

    #[test]
    fn a_real_answer_has_an_age_and_a_failed_one_none() {
        let r = "ASRL/dev/ttyAGE0::INSTR";
        assert!(last_answer_age(r).is_none(), "never answered");
        drop(busy(r));
        assert!(last_answer_age(r).is_none(), "a failed transaction vouches for nothing");
        let mut b = busy(r);
        b.answered();
        drop(b);
        assert!(last_answer_age(r).is_some_and(|a| a.as_secs() < 2));
    }

    #[test]
    fn a_failed_transaction_vouches_for_nothing() {
        let r = "TCPIP::activity-test-fail::INSTR";
        drop(busy(r));
        assert_eq!(state(r, C), State::Standby);
        assert!(due_wake(r, C));
    }

    #[test]
    fn a_wake_restarts_the_minute_and_a_change_is_said_once() {
        let r = "TCPIP::activity-test-wake::INSTR";
        woke(r);
        assert!(!due_wake(r, C));
        assert_eq!(changed(r, C), Some(State::Standby));
        assert_eq!(changed(r, C), None);
    }
}
