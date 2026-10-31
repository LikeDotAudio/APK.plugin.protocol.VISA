// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! A complete line configuration and its `serialport` translation.

use serialport::{DataBits, FlowControl, Parity, StopBits};

/// THE CONTRACT'S TYPES (audit 2026-10-30, `APK_SERIAL_SETTINGS` parser):
/// `apkaudio_contracts::serial_settings::{Flow, LineSettings}` have the same
/// fields and the same serde spelling (`flow` lowercase) as the copies this
/// file held, so the on-disk cache still reads. PLUGIN.SERIAL_COM uses the
/// same module. Only the `serialport` translation is this crate's, as an
/// extension trait.
pub use apkaudio_contracts::serial_settings::{Flow, LineSettings};

/// `LineSettings` → `serialport`'s builder values.
pub(super) trait SerialportLine {
    fn data_bits(&self) -> DataBits;
    fn parity_bits(&self) -> Parity;
    fn stop(&self) -> StopBits;
    fn flow_control(&self) -> FlowControl;
}

impl SerialportLine for LineSettings {
    fn data_bits(&self) -> DataBits {
        match self.bits {
            7 => DataBits::Seven,
            _ => DataBits::Eight,
        }
    }

    fn parity_bits(&self) -> Parity {
        match self.parity {
            'E' => Parity::Even,
            'O' => Parity::Odd,
            _ => Parity::None,
        }
    }

    fn stop(&self) -> StopBits {
        match self.stop_bits {
            2 => StopBits::Two,
            _ => StopBits::One,
        }
    }

    fn flow_control(&self) -> FlowControl {
        match self.flow {
            Flow::XonXoff => FlowControl::Software,
            Flow::RtsCts => FlowControl::Hardware,
            Flow::None => FlowControl::None,
        }
    }
}

/// The settings to open a port with when nothing better is known.
///
/// 9600-8N1 with no flow control is the power-on default of essentially every
/// bench instrument with a DB-9 on it. It is a guess, and it is labelled one:
/// a caller that gets no bytes should run the hunter rather than conclude the
/// port is dead.
pub const FALLBACK_SETTINGS: LineSettings = LineSettings {
    baud: 9600,
    bits: 8,
    parity: 'N',
    stop_bits: 1,
    flow: Flow::None,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_serialport_translation_reads_every_field() {
        let s = LineSettings { baud: 9600, bits: 7, parity: 'E', stop_bits: 2, flow: Flow::RtsCts };
        assert_eq!(s.data_bits(), DataBits::Seven);
        assert_eq!(s.parity_bits(), Parity::Even);
        assert_eq!(s.stop(), StopBits::Two);
        assert_eq!(s.flow_control(), FlowControl::Hardware);
    }

    #[test]
    fn settings_label_round_trips_the_fields_an_operator_needs() {
        let s = LineSettings { baud: 9600, bits: 8, parity: 'N', stop_bits: 1, flow: Flow::None };
        assert_eq!(s.label(), "9600 8N1 none");
    }
}
