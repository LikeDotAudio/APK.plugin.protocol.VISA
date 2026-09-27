// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Judging one heartbeat answer against the device document it should confirm.

/// What one heartbeat probe proved.
#[derive(Debug, PartialEq)]
pub(super) enum HeartbeatVerdict {
    /// The instrument recorded here answered, as itself.
    Verified,
    /// Nothing identifiable answered (timeout, error, no document to compare).
    Silent,
    /// Something answered — and it is a different instrument (its `*IDN?`).
    Impostor(String),
}

/// Judge one probe answer against the document it is meant to confirm.
///
/// Pure, so the rule is testable: presence is `*IDN?` answering at the
/// resource NOW as the instrument the document names. With no document there is
/// nothing to be the same AS, so nothing is verified.
pub(super) fn heartbeat_verdict(
    doc: Option<&serde_json::Map<String, serde_json::Value>>,
    answer: Option<&serde_json::Value>,
) -> HeartbeatVerdict {
    let Some(answer) = answer else { return HeartbeatVerdict::Silent };
    if answer.get("error").is_some() {
        return HeartbeatVerdict::Silent;
    }
    let raw = answer.get("raw_idn").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let Some(doc) = doc else { return HeartbeatVerdict::Silent };
    if apkaudio_bench::device_doc::same_instrument(doc, answer) {
        HeartbeatVerdict::Verified
    } else if raw.is_empty() {
        HeartbeatVerdict::Silent
    } else {
        HeartbeatVerdict::Impostor(raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn doc(make: &str, model: &str, serial: &str) -> serde_json::Map<String, serde_json::Value> {
        apkaudio_bench::device_doc::from_pairs([
            ("manufacturer", make.to_string()),
            ("model", model.to_string()),
            ("serial", serial.to_string()),
            ("resource", "TCPIP::44.44.44.155::INSTR".to_string()),
        ])
    }

    fn idn(make: &str, model: &str, serial: &str) -> serde_json::Value {
        json!({"manufacturer": make, "model": model, "serial": serial,
               "raw_idn": format!("{make},{model},{serial},1.0")})
    }

    #[test]
    fn only_the_recorded_instrument_answering_counts_as_alive() {
        let generator = doc("Agilent Technologies", "33210A", "MY48000299");
        assert_eq!(
            heartbeat_verdict(Some(&generator), Some(&idn("Agilent Technologies", "33210A", "MY48000299"))),
            HeartbeatVerdict::Verified
        );
        // DHCP handed .155 to something else that also answers *IDN?.
        assert_eq!(
            heartbeat_verdict(Some(&generator), Some(&idn("Rigol", "DS1054Z", "DS1ZA0000"))),
            HeartbeatVerdict::Impostor("Rigol,DS1054Z,DS1ZA0000,1.0".into())
        );
        // Same model, another box.
        assert!(matches!(
            heartbeat_verdict(Some(&generator), Some(&idn("Agilent Technologies", "33210A", "MY00000001"))),
            HeartbeatVerdict::Impostor(_)
        ));
        // Nothing, an error, or no document to compare with: never alive.
        assert_eq!(heartbeat_verdict(Some(&generator), None), HeartbeatVerdict::Silent);
        assert_eq!(heartbeat_verdict(Some(&generator), Some(&json!({"error": "VI_ERROR_TMO"}))),
                   HeartbeatVerdict::Silent);
        assert_eq!(heartbeat_verdict(None, Some(&idn("Agilent Technologies", "33210A", "MY48000299"))),
                   HeartbeatVerdict::Silent);
    }

    #[test]
    fn a_serial_less_meter_is_verified_on_make_and_model() {
        let meter = doc("HEWLETT-PACKARD", "34401A", "0");
        assert_eq!(heartbeat_verdict(Some(&meter), Some(&idn("HEWLETT-PACKARD", "34401A", "0"))),
                   HeartbeatVerdict::Verified);
        assert!(matches!(
            heartbeat_verdict(Some(&meter), Some(&idn("HEWLETT-PACKARD", "3478A", "0"))),
            HeartbeatVerdict::Impostor(_)
        ));
    }
}
