// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The entry point: the presence tracker, and the scan task.

use std::path::PathBuf;

/// How long an instrument may go unsighted before its presence says offline.
///
/// The trust window and nothing longer: an instrument is present only while its
/// last identity-proving answer is younger than `VERIFIED_TTL_SECS`. This was
/// three passes (990 s) — which is how a generator whose DHCP lease had moved
/// went on reading online for a quarter of an hour at an address a Chromecast
/// now holds.
const PRESENCE_INACTIVE_AFTER: std::time::Duration =
    std::time::Duration::from_secs(apkaudio_bench::device_doc::VERIFIED_TTL_SECS);

/// Start the VISA scan loop. Returns immediately, with the task's handle: the
/// caller watches it, because a scan task that ends (returns or panics) is a
/// dead agent the plugin runner has to hear about.
pub(crate) fn spawn(
    root: PathBuf,
    mqtt_host: String,
    mqtt_port: u16,
    no_scan: bool,
) -> tokio::task::JoinHandle<()> {
    // The instruments' STATUS, one retained document per instrument at
    // `APK.audio/Discovery/visa/{deviceId}` (PLAN-3318.01) — the same tracker
    // every discovery plugin reports through, with its own session and its one
    // five-second tick.
    apk_plugin_runner::presence::start(
        "visa",
        &mqtt_host,
        mqtt_port,
        vec!["visa".to_string()],
        Some(PRESENCE_INACTIVE_AFTER),
    );

    tokio::spawn(super::agent::run(root, mqtt_host, mqtt_port, no_scan))
}
