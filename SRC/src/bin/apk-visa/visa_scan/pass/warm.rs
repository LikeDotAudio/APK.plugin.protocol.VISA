// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The warm start: what the last run found, asked about first.

use std::collections::HashMap;

use crate::visa::{probe_idn_by_host, scan_log, set_scan_state};

use super::Pass;

/// WARM START — what the last run found, asked about first.
///
/// A cold sweep is the expensive way to learn something this bench
/// already knows. The retained tree on the broker still carries the
/// `resource` string of every instrument the previous run identified, and
/// those addresses are the single best guess about where the instruments
/// are now: benches do not rearrange themselves between reboots.
///
/// So they are probed before the sweep starts, not after it finishes.
/// The Discovered tab repopulates in about a second on a warm boot
/// instead of after a full subnet walk, and an instrument that HAS moved
/// costs one failed probe and is then found by the sweep like any other.
/// Nothing is trusted here — a remembered address still has to answer
/// `*IDN?` for itself before it is published.
///
/// ⚠️ NEVER ASRL. The warm start used to probe through pyvisa, which
/// opened a serial port at 9600-8N1 — garbage to the bench's 7E 34401As,
/// which beep an error for every line — and by its /dev path, which in a
/// container is not the node (APK_SERIAL_DEV_DIR is). A remembered
/// serial resource was then also "already asked", so the hunter below
/// skipped it and the meters went stale after one pass. The probe hands
/// ASRL to the hunter now, but the second half still holds: serial is
/// the hunter's pass alone, every pass.
///
/// Returns the resources it asked (the sweep does not ask them twice) and
/// this pass's gateway listings so far.
pub(super) async fn warm_start(
    mqtt_client: &rumqttc::Client,
    pass: &mut Pass,
    known_resources: &[String],
) -> (Vec<String>, HashMap<String, Option<Vec<String>>>) {
    let warm: Vec<String> = known_resources
        .iter()
        .filter(|r| !r.trim().is_empty() && !r.starts_with("ASRL"))
        .cloned()
        .collect();
    // Which hosts are LAN/GPIB gateways THIS pass, asked fresh. A
    // remembered `…::gpib7,1::INSTR` on a host that is not one (a LAN
    // instrument answers any VXI-11 device name as itself) is dropped
    // before it can be probed — see `scanner::gateway_backed`.
    let (warm, gateway_listings) = tokio::task::spawn_blocking(move || {
        let mut listings = std::collections::HashMap::new();
        let kept = apkaudio_visa::scanner::keep_gateway_backed(warm, &mut listings);
        (kept, listings)
    }).await.unwrap_or_default();
    if !warm.is_empty() {
        scan_log(mqtt_client, "info", format!(
            "{} instrument(s) remembered from the last run — checking those first…", warm.len()));
        pass.attribute(mqtt_client, probe_idn_by_host(warm.clone()).await);
        // Rebuilt here, before the sweep, because this is the moment the
        // warm start is FOR: the bench that has not moved is on screen now
        // rather than at the end of a subnet walk. The rows still say
        // scanning — the sweep has not run, and a remembered instrument is
        // not yet a confirmed inventory. Asked for by announcing `scanning`
        // again: the announcement is the panel builder's rebuild request.
        set_scan_state(mqtt_client, "scanning");
    }
    (warm, gateway_listings)
}
