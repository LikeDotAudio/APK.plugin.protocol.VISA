// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! A loopback address of its own for every test that talks to a fake
//! instrument or gateway (ROAD-3779).
//!
//! The turn table in `vxi11/link.rs` is process-wide and keyed by HOST (the
//! golden rule: one exchange in flight per gateway), and cargo runs tests in
//! parallel. Tests that shared 127.0.0.1 or 127.0.0.2 waited out each other's
//! turns, gaps and backoffs and timed out about four runs in five. Every
//! address in 127.0.0.0/8 is loopback on Linux, so each test takes the next
//! one here and its host's turns are its own.

use std::sync::atomic::{AtomicU32, Ordering};

/// The next unused loopback address, 127.0.1.1 upward (127.0.0.x is left to
/// the few fixed addresses real code names).
pub(crate) fn own_loopback() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("127.0.{}.{}", 1 + n / 254, 1 + n % 254)
}
