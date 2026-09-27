// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Between passes: the scan interval, and the wait for whichever comes first —
//! the timer or a Rescan from the bus.

pub(super) fn visa_scan_interval_secs() -> u64 {
    std::env::var("APKAUDIO_VISA_SCAN_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(30)
}

/// `--no-scan`'s stand-in for the first pass: announce `idle` on what the bus
/// already holds and lower the scanning flag.
pub(super) fn announce_no_scan(mqtt_client: &rumqttc::Client, scanning_flag: &std::sync::atomic::AtomicBool) {
    println!("⏭️  [VISA AGENT] --no-scan — using the instruments already on the bus.");
    // `idle` is also the panel builder's cue to draw the retained tree.
    crate::visa::set_scan_state(mqtt_client, "idle");
    scanning_flag.store(false, std::sync::atomic::Ordering::Relaxed);
}

/// Wait for the timer or a Rescan. Returns whether the next pass starts from
/// a clean slate of trust (a Rescan does, a timer pass does not), or `None`
/// when the rescan channel has closed and the loop must end.
pub(super) async fn next_pass(rescan_rx: &mut tokio::sync::mpsc::Receiver<()>) -> Option<bool> {
    let interval = visa_scan_interval_secs();
    println!("⏸️  [VISA AGENT] Scan idle — auto-rescan in {}s or publish 1 to APK.audio/System/Protocols/visa/Device/Rescan.", interval);
    tokio::select! {
        _ = tokio::time::sleep(std::time::Duration::from_secs(interval)) => {
            println!("⏰ [VISA AGENT] {}s background discovery timer triggered.", interval);
            Some(false)
        }
        msg = rescan_rx.recv() => {
            // `None`: the channel closed, and the loop ends.
            msg?;
            println!("🔁 [VISA AGENT] Rescan triggered from the bus.");
            Some(true)
        }
    }
}
