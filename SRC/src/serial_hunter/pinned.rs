// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! `APK_SERIAL_SETTINGS` — the operator's declared settings, the ladder's off switch.

use super::{Flow, LineSettings, UsbIdentity};

/// Parse `9600 7E2` or `9600 7E2 rtscts` (the shape [`LineSettings::label`]
/// prints) back into settings. Flow defaults to none.
pub fn parse_settings(text: &str) -> Option<LineSettings> {
    let mut words = text.split_whitespace();
    let baud: u32 = words.next()?.parse().ok()?;
    let framing: Vec<char> = words.next()?.to_ascii_uppercase().chars().collect();
    let (bits, parity, stop_bits) = match framing.as_slice() {
        [b @ ('7' | '8'), p @ ('N' | 'E' | 'O'), s @ ('1' | '2')] => {
            (*b as u8 - b'0', *p, *s as u8 - b'0')
        }
        _ => return None,
    };
    let flow = match words.next().map(|w| w.to_ascii_lowercase()) {
        None => Flow::None,
        Some(w) if w == "none" => Flow::None,
        Some(w) if w == "xonxoff" => Flow::XonXoff,
        Some(w) if w == "rtscts" => Flow::RtsCts,
        Some(_) => return None,
    };
    if words.next().is_some() {
        return None;
    }
    Some(LineSettings { baud, bits, parity, stop_bits, flow })
}

/// The settings the operator declared for this port, if any.
///
/// WHY THIS EXISTS: THE LADDER IS NOT READ-ONLY IN PRACTICE. Every rung sends
/// `*IDN?`, and at a wrong baud or parity the instrument does not receive
/// `*IDN?` — it receives garbage, and a meter treats garbage as a command it
/// could not parse. Four bench meters on PL2303 adapters sat beeping error
/// after error until they were switched off (2026-09-26). A declared port is
/// asked once, at its settings, with the one query; the ladder never runs on it.
///
/// `APK_SERIAL_SETTINGS` is a comma-separated list of `key=settings`, where the
/// key is a bare tty name (`ttyUSB0`), a USB adapter serial (`EGCQb2A8J14` —
/// follows the meter to whatever port it is replugged into) or `*`. The most
/// specific key wins: adapter serial, then tty name, then `*`.
pub fn pinned_settings(name: &str, usb: Option<&UsbIdentity>) -> Option<LineSettings> {
    let spec = std::env::var("APK_SERIAL_SETTINGS").ok()?;
    pinned_from(&spec, name, usb.map(|u| u.serial.as_str()).unwrap_or(""))
}

/// [`pinned_settings`] with the spec passed in, testable without the environment.
pub(super) fn pinned_from(spec: &str, name: &str, usb_serial: &str) -> Option<LineSettings> {
    let mut by_serial = None;
    let mut by_name = None;
    let mut by_default = None;
    for entry in spec.split(',') {
        let Some((key, value)) = entry.split_once('=') else { continue };
        let key = key.trim().trim_start_matches("/dev/");
        let Some(settings) = parse_settings(value) else {
            eprintln!("   🛑 [SERIAL] APK_SERIAL_SETTINGS: cannot read `{}` — ignored", entry.trim());
            continue;
        };
        if !usb_serial.is_empty() && key == usb_serial {
            by_serial = Some(settings);
        } else if key == name {
            by_name = Some(settings);
        } else if key == "*" {
            by_default = Some(settings);
        }
    }
    by_serial.or(by_name).or(by_default)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declared_settings_parse_the_shape_the_label_prints() {
        let s = parse_settings("9600 7E2").unwrap();
        assert_eq!((s.baud, s.bits, s.parity, s.stop_bits, s.flow), (9600, 7, 'E', 2, Flow::None));
        assert_eq!(parse_settings(&s.label()), Some(s));
        assert_eq!(parse_settings("19200 8n1 rtscts").unwrap().flow, Flow::RtsCts);
        for bad in ["", "9600", "fast 8N1", "9600 9N1", "9600 8X1", "9600 8N1 maybe", "9600 8N1 none extra"] {
            assert_eq!(parse_settings(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_most_specific_declaration_wins() {
        let spec = "*=9600 7E2, ttyUSB1=19200 8N1, EQAKb2A8J14=4800 7O1";
        assert_eq!(pinned_from(spec, "ttyUSB0", "EGCQb2A8J14").unwrap().baud, 9600);
        assert_eq!(pinned_from(spec, "ttyUSB1", "").unwrap().baud, 19200);
        // The adapter serial follows the meter to whatever port it lands on.
        assert_eq!(pinned_from(spec, "ttyUSB1", "EQAKb2A8J14").unwrap().baud, 4800);
        assert_eq!(pinned_from("ttyUSB1=9600 7E2", "ttyUSB0", ""), None);
        assert_eq!(pinned_from("/dev/ttyUSB0=9600 7E2", "ttyUSB0", "").unwrap().baud, 9600);
    }
}
