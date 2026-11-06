// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Turning reply bytes into an identity, or rejecting them as line noise.

use serde::{Deserialize, Serialize};

/// A parsed `*IDN?` (or dialect equivalent) response.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Idn {
    pub manufacturer: String,
    pub model: String,
    pub serial: String,
    pub firmware: String,
    pub raw: String,
}

impl Idn {
    /// Split a comma-separated identity the way every SCPI instrument formats it.
    ///
    /// A non-SCPI dialect answers with one unsplittable line; that lands whole
    /// in `raw` with `model` carrying it too, so the knowledge base still gets
    /// something to match on rather than the string "Unknown".
    pub fn parse(raw: &str) -> Idn {
        let trimmed = raw.trim().trim_matches(char::from(0)).trim();
        let parts: Vec<&str> = trimmed.split(',').map(|p| p.trim()).collect();
        if parts.len() >= 2 {
            Idn {
                manufacturer: parts[0].to_string(),
                model: parts[1].to_string(),
                serial: parts.get(2).unwrap_or(&"").to_string(),
                firmware: parts.get(3).unwrap_or(&"").to_string(),
                raw: trimmed.to_string(),
            }
        } else {
            Idn {
                manufacturer: "Unknown".to_string(),
                model: trimmed.to_string(),
                serial: String::new(),
                firmware: String::new(),
                raw: trimmed.to_string(),
            }
        }
    }
}

/// Turn raw bytes into an identity, or reject them as line noise.
///
/// Bytes arriving but not being characters is the classic wrong-baud
/// signature, and it must NOT be reported as an identity — that is how an
/// instrument ends up in the knowledge base filed under a name made of framing
/// errors.
pub(super) fn legible(raw: &[u8]) -> Option<Idn> {
    if raw.is_empty() {
        return None;
    }
    let text = String::from_utf8_lossy(raw);
    let clean: String = text
        .chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .collect();
    let clean = clean.trim().to_string();

    let printable = clean.chars().filter(|c| c.is_ascii_graphic()).count();
    if clean.len() < 2 || printable * 2 < clean.len() {
        return None;
    }
    // An error-queue reply ("+0,\"No error\"") answers some other question, never
    // who the unit is (ROAD-3539). A bare number stays: a Keithley's U0X status word.
    if crate::pyvisa_wrapper::is_error_queue_reply(&clean) {
        return None;
    }
    Some(Idn::parse(&clean))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scpi_identity_splits_into_four_fields() {
        let idn = Idn::parse("HEWLETT-PACKARD,34401A,0,11-5-3");
        assert_eq!(idn.manufacturer, "HEWLETT-PACKARD");
        assert_eq!(idn.model, "34401A");
        assert_eq!(idn.serial, "0");
        assert_eq!(idn.firmware, "11-5-3");
    }

    #[test]
    fn identity_tolerates_whitespace_and_trailing_nulls() {
        let idn = Idn::parse("  AGILENT TECHNOLOGIES , 54641D , MY42000785 , A.02.20 \0\0");
        assert_eq!(idn.manufacturer, "AGILENT TECHNOLOGIES");
        assert_eq!(idn.model, "54641D");
        assert_eq!(idn.firmware, "A.02.20");
    }

    #[test]
    fn non_scpi_identity_survives_whole_rather_than_becoming_unknown() {
        // A legacy meter answers one unsplittable line. Dropping it on the floor is
        // how a real instrument ends up filed as "Unknown" with nothing to match on.
        let idn = Idn::parse("FLUKE 8842A REV 3.2");
        assert_eq!(idn.model, "FLUKE 8842A REV 3.2");
        assert_eq!(idn.raw, "FLUKE 8842A REV 3.2");
    }

    #[test]
    fn line_noise_is_not_an_identity() {
        // The wrong-baud signature: bytes arrive, none of them are characters.
        assert!(legible(&[0xFF, 0xFE, 0x00, 0x80, 0x81]).is_none());
        assert!(legible(b"").is_none());
        assert!(legible(b"+0,\"No error\"\n").is_none());
        assert!(legible(b"-113,\"Undefined header\"").is_none());
        assert!(legible(b"\r\n").is_none());
        assert!(legible(b"HEWLETT-PACKARD,34401A,0,11-5-3\r\n").is_some());
    }
}
