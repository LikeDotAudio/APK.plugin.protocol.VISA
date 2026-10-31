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

/// How many proof periods a reported thing may miss before it dies
/// (contracts/DISCOVERY-LIFECYCLE.md stage 4: TTL = period ×3; the engine's
/// `VERIFY_PERIODS_MISSED`).
const PERIODS_MISSED: u64 = 3;

/// One proof period: the trust window over the misses it allows. A rotation
/// that fits here re-verifies every instrument once per period, so a single
/// missed probe (a busy gateway, a probe that sat out its ceiling) costs one
/// period of margin instead of the instrument (ROAD-3459).
pub(super) fn proof_period() -> std::time::Duration {
    std::time::Duration::from_secs(apkaudio_bench::device_doc::VERIFIED_TTL_SECS / PERIODS_MISSED)
}

/// The pause before the next heartbeat probe, for a bench of `devices`.
///
/// The configured interval, unless that would let a rotation outrun ONE PROOF
/// PERIOD: `devices × (pause + probe ceiling)` must stay inside
/// [`proof_period`]. A bench too big for that even at the half-second floor
/// falls back to fitting the whole trust window (`VERIFIED_TTL_SECS −
/// ROTATION_MARGIN_SECS`), as before — then one missed probe can bury an
/// instrument, and [`rotation_survives_a_miss`] says so.
pub(super) fn heartbeat_pause(configured_secs: u64, devices: usize) -> std::time::Duration {
    let configured_ms = configured_secs.saturating_mul(1000);
    if devices == 0 {
        return std::time::Duration::from_millis(configured_ms);
    }
    let ceiling_ms = u64::try_from(probe_ceiling().as_millis()).unwrap_or(u64::MAX);
    let period_ms = u64::try_from(proof_period().as_millis()).unwrap_or(u64::MAX);
    let fits_a_period = (ceiling_ms + 500).saturating_mul(devices as u64) <= period_ms;
    let target_ms = if fits_a_period {
        period_ms
    } else {
        (apkaudio_bench::device_doc::VERIFIED_TTL_SECS - ROTATION_MARGIN_SECS) * 1000
    };
    let pause_ms = (target_ms / devices as u64).saturating_sub(ceiling_ms).max(500);
    std::time::Duration::from_millis(pause_ms.min(configured_ms))
}

/// Can one full rotation at this pause visit every device inside the TTL, even
/// when every probe sits out its ceiling?
pub(super) fn rotation_fits(pause: std::time::Duration, devices: usize) -> bool {
    let per_device = pause + probe_ceiling();
    per_device * devices as u32
        <= std::time::Duration::from_secs(apkaudio_bench::device_doc::VERIFIED_TTL_SECS)
}

/// Does one full rotation fit inside one proof period, so a single missed
/// probe cannot bury a live instrument?
pub(super) fn rotation_survives_a_miss(pause: std::time::Duration, devices: usize) -> bool {
    (pause + probe_ceiling()) * devices as u32 <= proof_period()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rotation_re_verifies_every_device_inside_the_ttl() {
        let ttl = apkaudio_bench::device_doc::VERIFIED_TTL_SECS;
        // A small bench keeps the configured pace (3 × (20 s + ceiling) < 100 s).
        assert_eq!(heartbeat_pause(20, 3), std::time::Duration::from_secs(20));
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

    /// ROAD-3459: on the bench sizes this rig has (5-9 instruments), a rotation
    /// fits one proof period, so one missed probe never buries a live one.
    #[test]
    fn a_bench_that_fits_a_proof_period_survives_one_missed_probe() {
        let ceiling_ms = probe_ceiling().as_millis() as u64;
        let most = (proof_period().as_millis() as u64 / (ceiling_ms + 500)) as usize;
        assert!(most >= 9, "the rig's 9 instruments must fit a period (most = {most})");
        for devices in 1..=most {
            let pause = heartbeat_pause(20, devices);
            assert!(rotation_survives_a_miss(pause, devices),
                    "{devices} devices at {pause:?}: a rotation outruns one proof period");
        }
        // The old pacing (a rotation per whole window) did not: 9 devices at
        // the pause it chose took ~240 s, two and a half periods.
        let old_pause = std::time::Duration::from_secs((300 - 60) / 9).saturating_sub(probe_ceiling());
        assert!(!rotation_survives_a_miss(old_pause, 9));
    }
}
