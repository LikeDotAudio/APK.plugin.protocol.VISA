// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The scan task's body: boot, then pass after pass for the life of the agent.

use std::path::PathBuf;

use super::{boot, pass, wait};

/// The background task `spawn` starts. Returns only when the rescan channel
/// closes.
pub(super) async fn run(root: PathBuf, mqtt_host: String, mqtt_port: u16, no_scan: bool) {
    println!("🚀 [AGENT] Launching Native VISA Agent (Background Scan)...");

    let mqtt_client = boot::client::connect(&mqtt_host, mqtt_port);
    let (shared, mut rescan_rx) = boot::services::start(&mqtt_host, mqtt_port);
    boot::adopt::adopt_retained(&mqtt_client, &mqtt_host, mqtt_port, &shared.topic_to_resource);

    // Whether the pass about to run starts from a clean slate of trust:
    // the boot pass and any pass a live Rescan asked for. A timer pass
    // does not demote first — each document is still held to its own
    // VERIFIED_TTL_SECS by the heartbeat and by every reader.
    let mut clean_slate = true;

    // --no-scan: come up on what is already known.
    //
    // The scan is the slow, noisy part of a boot — a subnet gateway hunt
    // plus an *IDN? probe per candidate — and it is pure waste when the
    // bench has not changed and you only want the site back. Skipping the
    // FIRST pass leaves everything else intact: the write daemon, the
    // heartbeat, the panels built from the retained tree, and the rescan
    // trigger. The instruments are the ones the last scan found.
    if no_scan {
        wait::announce_no_scan(&mqtt_client, &shared.scanning_flag);
        match wait::next_pass(&mut rescan_rx).await {
            Some(next) => clean_slate = next,
            None => return,
        }
    }

    loop {
        pass::run_pass(&mqtt_client, &shared, &root, clean_slate).await;
        match wait::next_pass(&mut rescan_rx).await {
            Some(next) => clean_slate = next,
            None => break,
        }
    }
}
