// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The VXI-11 client's turn-taking: ONE EXCHANGE IN FLIGHT PER GATEWAY, the
//! strap's quiet time and per-address backoff, and whose failure it was.
//! Split out of `vxi11.rs` (ROAD-3758); every name is re-exported there.

use std::collections::HashMap;
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::settings::Settings;

use super::{remaining, stopping, Vxi11Error};

// ── one exchange per gateway at a time ─────────────────────────────────────
//
// THE GOLDEN RULE OF GPIB (owner, 2026-11-04): one exchange in flight per
// instrument. The write daemon already ran one job per link, but the scan's
// and the heartbeat's *IDN? probes came in beside it on the same gateway —
// and each read the other's answer: the 66104A at gpib7,30,6 answered *IDN?
// with "+16" and was published as an unknown. Every VXI-11 exchange now takes
// its HOST's turn here, whoever asks, for as long as its link is open.

/// One host's pacing: held right now, not before `free_at`, failures in a row.
#[derive(Default)]
pub(super) struct Pace {
    pub(super) held: bool,
    pub(super) free_at: Option<Instant>,
    pub(super) failures: u32,
}

pub(super) fn turns() -> &'static (Mutex<HashMap<String, Pace>>, Condvar) {
    static TURNS: OnceLock<(Mutex<HashMap<String, Pace>>, Condvar)> = OnceLock::new();
    TURNS.get_or_init(|| (Mutex::new(HashMap::new()), Condvar::new()))
}

/// The strap (config.ini `host_min_gap_ms`, `host_backoff_ms`,
/// `host_backoff_max_ms`): quiet time after each exchange, longer after a failure.
#[derive(Clone, Copy, Debug)]
pub struct Strap {
    pub gap: Duration,
    pub backoff: Duration,
    pub backoff_max: Duration,
}

impl Strap {
    pub fn of(s: &Settings) -> Strap {
        Strap { gap: s.host_min_gap, backoff: s.host_backoff, backoff_max: s.host_backoff_max }
    }

    /// Quiet time owed after an exchange that ended this way.
    pub(super) fn quiet(&self, failures: u32) -> Duration {
        if failures == 0 {
            return self.gap;
        }
        let doubled = self.backoff.saturating_mul(1u32 << failures.saturating_sub(1).min(16));
        doubled.min(self.backoff_max).max(self.gap)
    }
}

/// This host's turn, held until dropped. Say how it went with [`HostTurn::failed`]
/// (the GATEWAY failed: every address on it waits the backoff) or
/// [`HostTurn::address_failed`] (ONE ADDRESS failed: only it waits the
/// backoff, the gateway's other addresses keep the gap); a turn dropped
/// without either counts as a success.
///
/// ONE HUNG ADDRESS NEVER DARKENS ITS GATEWAY (ROAD-3723). The backoff used to
/// be the host's alone, so the 66000A at gpib7,30 timing out again and again
/// pushed the whole E5810 into a quiet time doubling to 60 s — and the scopes
/// at gpib7,6 and gpib7,16, asked meanwhile with ordinary deadlines, gave up
/// in the queue without ever being sent. The turn is still ONE PER GATEWAY
/// (the GPIB bus behind it is one bus); the backoff is per address.
pub struct HostTurn {
    pub(super) key: String,
    pub(super) address: Option<String>,
    pub(super) strap: Strap,
    pub(super) failed: Option<Blame>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Blame {
    Gateway,
    Address,
}

pub(super) fn address_key(host: &str, device: &str) -> String {
    format!("{}/{}", host.to_ascii_lowercase(), device.to_ascii_lowercase())
}

impl HostTurn {
    /// Wait for `host` to be free AND past its quiet time — never past
    /// `deadline` (TimedOut), never once the process is stopping (Stopped).
    pub fn take(host: &str, deadline: Instant) -> Result<HostTurn, Vxi11Error> {
        HostTurn::take_strapped(host, deadline, Strap::of(crate::settings::settings()))
    }

    pub fn take_strapped(host: &str, deadline: Instant, strap: Strap) -> Result<HostTurn, Vxi11Error> {
        HostTurn::take_for(host, None, deadline, strap)
    }

    /// [`HostTurn::take_strapped`] for one `device` on `host`: it waits for the
    /// gateway AND for that address's own quiet time (its backoff after its
    /// own failures). An address still quiet past the deadline gives up at
    /// once, without holding anyone else up.
    pub fn take_for(host: &str, device: Option<&str>, deadline: Instant, strap: Strap) -> Result<HostTurn, Vxi11Error> {
        let key = host.to_ascii_lowercase();
        let address = device.map(|d| address_key(host, d));
        let (lock, cvar) = turns();
        let mut map = lock.lock().unwrap();
        loop {
            let now = Instant::now();
            let own_quiet = address
                .as_ref()
                .and_then(|a| map.get(a))
                .and_then(|p| p.free_at)
                .filter(|t| *t > now);
            let pace = map.entry(key.clone()).or_default();
            let quiet_until = pace.free_at.filter(|t| *t > now).max(own_quiet);
            if !pace.held && quiet_until.is_none() {
                pace.held = true;
                return Ok(HostTurn { key, address, strap, failed: None });
            }
            if stopping() {
                return Err(Vxi11Error::Stopped);
            }
            // A host (or address) still quiet past the deadline is not worth waiting for.
            if quiet_until.is_some_and(|t| t >= deadline) {
                // Quiet because the GATEWAY failed (its backoff, not this
                // address's): the gateway is to blame for this one too.
                if pace.failures > 0 && pace.free_at.filter(|t| *t > now) == quiet_until {
                    blame_gateway(host);
                }
                return Err(Vxi11Error::TimedOut);
            }
            let left = remaining(deadline);
            if left.is_zero() {
                return Err(Vxi11Error::TimedOut);
            }
            let nap = quiet_until.map(|t| t - now).unwrap_or(left).min(left).min(Duration::from_millis(100));
            map = cvar.wait_timeout(map, nap).unwrap().0;
        }
    }

    /// The GATEWAY failed on this turn (no connection, no link, links closed):
    /// the host gets the backoff, not the gap.
    pub fn failed(&mut self) {
        self.failed = Some(Blame::Gateway);
    }

    /// This turn's ADDRESS failed (its link was made, then it went quiet):
    /// that address gets the backoff; the gateway only the gap. A turn taken
    /// without a device blames the gateway.
    pub fn address_failed(&mut self) {
        self.failed = Some(if self.address.is_some() { Blame::Address } else { Blame::Gateway });
    }
}

impl Drop for HostTurn {
    fn drop(&mut self) {
        let (lock, cvar) = turns();
        let mut map = lock.lock().unwrap();
        let now = Instant::now();
        let host_failed = self.failed == Some(Blame::Gateway);
        let pace = map.entry(self.key.clone()).or_default();
        pace.held = false;
        pace.failures = if host_failed { pace.failures.saturating_add(1) } else { 0 };
        let quiet = self.strap.quiet(pace.failures);
        if pace.failures > 0 && pace.failures <= 8 {
            println!("      🪢 [VISA] {}: failed {} in a row — left alone {} ms", self.key, pace.failures, quiet.as_millis());
        }
        pace.free_at = Some(now + quiet);
        if let Some(address) = &self.address {
            let own = map.entry(address.clone()).or_default();
            if self.failed == Some(Blame::Address) {
                own.failures = own.failures.saturating_add(1);
                let quiet = self.strap.quiet(own.failures);
                own.free_at = Some(now + quiet);
                if own.failures <= 8 {
                    println!("      🪢 [VISA] {address}: failed {} in a row — this address left alone {} ms; the gateway's other addresses go on",
                             own.failures, quiet.as_millis());
                }
            } else if self.failed.is_none() {
                own.failures = 0;
                own.free_at = None;
            }
        }
        cvar.notify_all();
    }
}

// ── whose failure was it: the gateway's ──────────────────────────────────
//
// ONE GATEWAY TICKET, NOT ONE PER UNIT (ROAD-3732). An exchange that failed
// because of its GATEWAY — no connection, no link, the connection closed, or
// refused inside the gateway's backoff after such a failure — says so here,
// per thread (a write worker runs its exchange on its own thread), so the
// worker files the failure against the gateway instead of calling the unit
// "not answering". The same classification the backoff uses (`HostTurn::failed`).

thread_local! {
    pub(super) static GATEWAY_FAILED: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

pub(super) fn blame_gateway(host: &str) {
    GATEWAY_FAILED.with(|g| *g.borrow_mut() = Some(host.to_ascii_lowercase()));
}

/// The gateway THIS THREAD's last exchange failed on (it, not the unit behind
/// it, was to blame), or None — taken: a second call says None. Read it right
/// after the exchange, before anything else runs one on this thread.
pub fn take_gateway_failure() -> Option<String> {
    GATEWAY_FAILED.with(|g| g.borrow_mut().take())
}
