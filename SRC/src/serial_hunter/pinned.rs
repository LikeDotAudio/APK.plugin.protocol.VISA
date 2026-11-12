// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! `APK_SERIAL_SETTINGS` — the operator's declared settings, the ladder's off switch.

use super::{LineSettings, UsbIdentity};

/// Parse `9600 7E2` or `9600 7E2 rtscts` — the contract's parser
/// (`apkaudio_contracts::serial_settings`, vectors in
/// contracts/vectors/serial_settings.json), shared with PLUGIN.SERIAL_COM.
pub use apkaudio_contracts::serial_settings::parse_settings;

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
    let spec = std::env::var(apkaudio_contracts::serial_settings::ENV).ok()?;
    pinned_from(&spec, name, usb.map(|u| u.serial.as_str()).unwrap_or(""))
}

/// [`pinned_settings`] with the spec passed in, testable without the
/// environment. The rule (serial > tty name > `*`, `/dev/` ignored) is the
/// contract's `SerialPins`; this only says what it could not read.
pub(super) fn pinned_from(spec: &str, name: &str, usb_serial: &str) -> Option<LineSettings> {
    let pins = apkaudio_contracts::serial_settings::SerialPins::parse(spec);
    for bad in &pins.rejected {
        apk_plugin_runner::elog!(error, "   🛑 [SERIAL] APK_SERIAL_SETTINGS: cannot read `{bad}` — ignored");
    }
    pins.for_port(name, usb_serial)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::Flow;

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
