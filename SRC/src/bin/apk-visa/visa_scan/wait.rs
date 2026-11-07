// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Between passes: the scan interval, and the wait for whichever comes first —
//! the timer or a Rescan from the bus.

/// Seconds between timer passes. `0` (the default) = DISCOVER ONCE.
///
/// DISCOVER ONCE (owner, 2026-11-06). A timer pass every 30 s re-ran the
/// whole hunt — the E5810's find page twice, `*IDN?` to every unit, a
/// portmapper knock on every host of the subnet — about every 90 s, forever.
/// That is the knocking that has wedged this bench's gateways before (see the
/// heartbeat's note), and on 2026-11-06 it rode on top of the boot snapshot
/// that took 44.44.44.222 down. Now the bench is discovered at boot and again
/// only when asked: a Rescan on the bus, or a `*RST`. Between, liveness is
/// the heartbeat's job alone. A bench that wants the old timer sets this.
pub(super) fn visa_scan_interval_secs() -> u64 {
    std::env::var("APKAUDIO_VISA_SCAN_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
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
    if interval == 0 {
        println!("⏸️  [VISA AGENT] Discovered once — next pass only on a Rescan: publish 1 to {}.", apkaudio_visa::bus_topics::rescan());
    } else {
        println!("⏸️  [VISA AGENT] Scan idle — auto-rescan in {}s or publish 1 to {}.", interval, apkaudio_visa::bus_topics::rescan());
    }
    // The wait ticks the runner too, every TICK_WHILE_IDLE: an interval longer
    // than the runner's stall window (120 s) is a slow scan, not a stalled one.
    // 0 = no timer at all: a sleep far past any uptime.
    let secs = if interval == 0 { u64::from(u32::MAX) } else { interval };
    let timer = tokio::time::sleep(std::time::Duration::from_secs(secs));
    tokio::pin!(timer);
    let mut ticker = tokio::time::interval(TICK_WHILE_IDLE);
    loop {
        tokio::select! {
            _ = &mut timer, if interval != 0 => {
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
