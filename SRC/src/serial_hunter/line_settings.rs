// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! A complete line configuration and its `serialport` translation.

use serde::{Deserialize, Serialize};
use serialport::{DataBits, FlowControl, Parity, StopBits};

/// Flow control, as a value that survives a round trip through the cache.
///
/// This is an enum rather than the obvious `&'static str` because the cache is
/// JSON on disk: a borrowed string cannot be deserialized into an owned struct,
/// and a `String` would let a typo become a silently-unmatched rung.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Flow {
    None,
    XonXoff,
    RtsCts,
}

impl Flow {
    pub fn label(&self) -> &'static str {
        match self {
            Flow::None => "none",
            Flow::XonXoff => "xonxoff",
            Flow::RtsCts => "rtscts",
        }
    }
}

/// One rung of the ladder: a complete line configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineSettings {
    pub baud: u32,
    pub bits: u8,
    /// `N`, `E` or `O`.
    pub parity: char,
    pub stop_bits: u8,
    pub flow: Flow,
}

impl LineSettings {
    pub fn label(&self) -> String {
        format!(
            "{} {}{}{} {}",
            self.baud,
            self.bits,
            self.parity,
            self.stop_bits,
            self.flow.label()
        )
    }

    pub(super) fn bits(&self) -> DataBits {
        match self.bits {
            7 => DataBits::Seven,
            _ => DataBits::Eight,
        }
    }

    pub(super) fn parity(&self) -> Parity {
        match self.parity {
            'E' => Parity::Even,
            'O' => Parity::Odd,
            _ => Parity::None,
        }
    }

    pub(super) fn stop_bits(&self) -> StopBits {
        match self.stop_bits {
            2 => StopBits::Two,
            _ => StopBits::One,
        }
    }

    pub(super) fn flow(&self) -> FlowControl {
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
    fn settings_label_round_trips_the_fields_an_operator_needs() {
        let s = LineSettings { baud: 9600, bits: 8, parity: 'N', stop_bits: 1, flow: Flow::None };
        assert_eq!(s.label(), "9600 8N1 none");
    }
}
