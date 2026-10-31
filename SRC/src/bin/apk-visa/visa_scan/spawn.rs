// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The entry point: the scan task.
//!
//! THE PRESENCE TRACKER IS THE RUNNER'S (RP-11). The instruments' STATUS, one
//! retained document per instrument at `APK.audio/Discovery/visa/{deviceId}`
//! (PLAN-3318.01), comes from the same tracker every discovery plugin reports
//! through; the runner starts it from config.ini's `presence_protocols = visa`
//! and `presence_inactive_after_s = 300` — the trust window,
//! `VERIFIED_TTL_SECS`, held equal by `settings::tests`.

use std::path::PathBuf;

/// Start the VISA scan loop. Returns immediately, with the task's handle: the
/// caller watches it, because a scan task that ends (returns or panics) is a
/// dead agent the plugin runner has to hear about.
pub(crate) fn spawn(
    root: PathBuf,
    mqtt_host: String,
    mqtt_port: u16,
    no_scan: bool,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(super::agent::run(root, mqtt_host, mqtt_port, no_scan))
}
