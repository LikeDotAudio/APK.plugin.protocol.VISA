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
    // The wait ticks the runner too, every TICK_WHILE_IDLE: an interval longer
    // than the runner's stall window (120 s) is a slow scan, not a stalled one.
    let timer = tokio::time::sleep(std::time::Duration::from_secs(interval));
    tokio::pin!(timer);
    let mut ticker = tokio::time::interval(TICK_WHILE_IDLE);
    loop {
        tokio::select! {
            _ = &mut timer => {
                println!("⏰ [VISA AGENT] {}s background discovery timer triggered.", interval);
                return Some(false);
            }
            msg = rescan_rx.recv() => {
                // `None`: the channel closed, and the loop ends.
                msg?;
                println!("🔁 [VISA AGENT] Rescan triggered from the bus.");
                return Some(true);
            }
            _ = ticker.tick() => apk_plugin_runner::tick(),
        }
    }
}

/// How often the idle wait tells the runner it is still alive — well inside
/// the runner's default 120 s stall window.
const TICK_WHILE_IDLE: std::time::Duration = std::time::Duration::from_secs(15);
