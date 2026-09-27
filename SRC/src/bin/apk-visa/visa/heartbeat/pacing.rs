// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Heartbeat pacing: keep one rotation of the bench inside the trust window.

use apkaudio_visa::settings::settings;

/// The longest one probe can hold its lane: its deadline plus the teardown
/// allowed past it (`instrument::probe_ceiling`, from config.ini).
pub(super) fn probe_ceiling() -> std::time::Duration {
    apkaudio_visa::instrument::probe_ceiling(settings())
}

/// Headroom kept under the TTL, so a rotation that runs a little long (a probe
/// that sat out its ceiling) still lands inside the window.
const ROTATION_MARGIN_SECS: u64 = 60;

/// The pause before the next heartbeat probe, for a bench of `devices`.
///
/// The configured interval, unless that would let the rotation outrun the trust
/// window: `devices × (pause + probe ceiling)` must stay inside
/// `VERIFIED_TTL_SECS − ROTATION_MARGIN_SECS`. Floored at half a second — below
/// that the gateways are the bottleneck, and [`rotation_fits`] says so.
pub(super) fn heartbeat_pause(configured_secs: u64, devices: usize) -> std::time::Duration {
    let configured_ms = configured_secs.saturating_mul(1000);
    if devices == 0 {
        return std::time::Duration::from_millis(configured_ms);
    }
    let budget_ms = (apkaudio_bench::device_doc::VERIFIED_TTL_SECS - ROTATION_MARGIN_SECS) * 1000
        / devices as u64;
    let ceiling_ms = u64::try_from(probe_ceiling().as_millis()).unwrap_or(u64::MAX);
    let pause_ms = budget_ms.saturating_sub(ceiling_ms).max(500);
    std::time::Duration::from_millis(pause_ms.min(configured_ms))
}

/// Can one full rotation at this pause visit every device inside the TTL, even
/// when every probe sits out its ceiling?
pub(super) fn rotation_fits(pause: std::time::Duration, devices: usize) -> bool {
    let per_device = pause + probe_ceiling();
    per_device * devices as u32
        <= std::time::Duration::from_secs(apkaudio_bench::device_doc::VERIFIED_TTL_SECS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rotation_re_verifies_every_device_inside_the_ttl() {
        let ttl = apkaudio_bench::device_doc::VERIFIED_TTL_SECS;
        // A small bench keeps the configured pace.
        assert_eq!(heartbeat_pause(20, 5), std::time::Duration::from_secs(20));
        // Every size up to what one probe ceiling allows fits inside the TTL.
        let ceiling_secs = probe_ceiling().as_secs_f64().ceil() as u64;
        for devices in 1..=((ttl / (ceiling_secs + 1)) as usize) {
            let pause = heartbeat_pause(20, devices);
            assert!(rotation_fits(pause, devices),
                    "{devices} devices at {pause:?} per tick overruns {ttl}s");
        }
        // 24 instruments at the old fixed 20 s was 8 minutes a rotation.
        assert!(!rotation_fits(std::time::Duration::from_secs(20), 24));
        assert!(rotation_fits(heartbeat_pause(20, 24), 24));
        // A bench too big for one probe per tick is reported, not hidden: the
        // unvisited ones are demoted by the stale sweep.
        assert!(!rotation_fits(heartbeat_pause(20, 500), 500));
    }
}
