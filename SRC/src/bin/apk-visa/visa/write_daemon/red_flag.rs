// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The red flag: a VISA command that FAILED, or took longer than it should.
//!
//! Every exchange is timed. One that failed, or ran past `slow_after` (an
//! ordinary command's `slow_command_ms`, a bulk transfer's
//! `slow_bulk_command_ms`), is flagged three ways: `red_flag` on its `/Reply`,
//! a 🚩 line in this log, and — because `/Reply` is what the OS API's capture
//! recorder hears — a red-flag ticket there, opened or bumped
//! (`/api/os/captures/red-flags`). A slow command that worked still worked:
//! its answer is published as usual, the flag rides beside it.

use std::time::Duration;

/// `failed` or `slow`, the ticket's kind.
pub(super) fn kind(failed: bool) -> &'static str {
    if failed { "failed" } else { "slow" }
}

/// The `red_flag` object for one exchange, or `None` when it was fine.
/// `error` is the failure as said on `/Reply` (diagnosis included).
pub(super) fn assess(command: &str, elapsed: Duration, error: Option<&str>,
                     s: &apkaudio_visa::settings::Settings) -> Option<serde_json::Value> {
    let limit = s.slow_after(command);
    let slow = elapsed > limit;
    if error.is_none() && !slow {
        return None;
    }
    let why = match error {
        Some(e) => e.to_string(),
        None => format!("took {} ms, over the {} ms {} may take",
                        elapsed.as_millis(), limit.as_millis(),
                        if s.is_bulk(command) { "a bulk transfer" } else { "an ordinary command" }),
    };
    Some(serde_json::json!({
        "kind": kind(error.is_some()),
        "why": why,
        "elapsed_ms": elapsed.as_millis() as u64,
        "limit_ms": limit.as_millis() as u64,
        "slow": slow,
        // The problems catalogue's code (contracts/problems/problems.json).
        "code": if error.is_some() { "visa_command_failed" } else { "visa_command_slow" },
    }))
}

/// File `flag` against its GATEWAY, not the unit (ROAD-3732): the OS API's
/// ticket book keeps every unit's flag with `scope: gateway` on ONE ticket for
/// that gateway (`red_flags.py`), so a gateway that drops every link at once
/// is one ticket that counts them, not one "not answering" ticket per unit.
pub(super) fn on_gateway(mut flag: serde_json::Value, gateway: &str) -> serde_json::Value {
    flag["scope"] = "gateway".into();
    flag["gateway"] = gateway.into();
    flag
}

#[cfg(test)]
mod tests {
    use super::*;
    use apkaudio_visa::settings::settings;

    #[test]
    fn a_quick_good_command_is_no_flag() {
        assert!(assess("*IDN?", Duration::from_millis(40), None, settings()).is_none());
    }

    #[test]
    fn a_slow_good_command_is_a_slow_flag() {
        let s = settings();
        let f = assess("*IDN?", s.slow_command + Duration::from_millis(1), None, s).unwrap();
        assert_eq!(f["kind"], "slow");
        assert_eq!(f["code"], "visa_command_slow");
        assert_eq!(f["limit_ms"], s.slow_command.as_millis() as u64);
    }

    #[test]
    fn a_bulk_transfer_gets_the_bulk_limit() {
        let s = settings();
        assert!(assess(":WAVeform:DATA?", s.slow_command + Duration::from_millis(1), None, s).is_none());
        assert!(assess(":WAVeform:DATA?", s.slow_bulk_command + Duration::from_millis(1), None, s).is_some());
    }

    #[test]
    fn every_failure_is_a_flag_however_fast() {
        let f = assess(":VOLT?", Duration::from_millis(3), Some("timed out — error queue empty"), settings()).unwrap();
        assert_eq!(f["kind"], "failed");
        assert_eq!(f["why"], "timed out — error queue empty");
        assert_eq!(f["slow"], false);
    }

    #[test]
    fn a_gateway_failure_is_flagged_on_the_gateway() {
        let f = assess(":VOLT?", Duration::from_millis(3), Some("gateway closed the connection"), settings()).unwrap();
        let f = on_gateway(f, "44.44.44.222");
        assert_eq!(f["scope"], "gateway");
        assert_eq!(f["gateway"], "44.44.44.222");
        assert_eq!(f["kind"], "failed");
        assert_eq!(f["code"], "visa_command_failed");
    }
}
