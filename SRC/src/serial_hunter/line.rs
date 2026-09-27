// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The modem control lines — sampled, never written to as data.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::device_node;

/// Modem control lines, sampled with DTR and RTS asserted.
///
/// Read before any byte is sent because it is the one piece of evidence that
/// costs nothing and cannot lie about framing: these are voltages, not data, so
/// a baud rate mismatch has no bearing on them.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LineState {
    pub dsr: bool,
    pub cts: bool,
    pub cd: bool,
    pub ri: bool,
}

impl LineState {
    /// True when the far end is driving something back at us.
    ///
    /// A three-wire cable legitimately leaves all four low, so this is a hint
    /// and never a gate — nothing in this module refuses to probe on it.
    pub fn any_asserted(&self) -> bool {
        self.dsr || self.cts || self.cd || self.ri
    }

    pub fn summary(&self) -> String {
        format!(
            "DSR={} CTS={} CD={} RI={}",
            self.dsr as u8, self.cts as u8, self.cd as u8, self.ri as u8
        )
    }
}

/// Sample the modem lines with DTR and RTS asserted.
///
/// DTR is raised first and deliberately: an HP 34401A in its default DTR/DSR
/// flow-control mode will not transmit a byte until it sees DSR, which is our
/// DTR crossed. Sampling without raising it reports a working instrument as
/// mute, which is the exact misdiagnosis this function is here to prevent.
pub fn read_line_state(path: &str) -> Option<LineState> {
    let mut port = serialport::new(device_node(path), 9600)
        .timeout(Duration::from_millis(120))
        .open()
        .ok()?;
    let _ = port.write_data_terminal_ready(true);
    let _ = port.write_request_to_send(true);
    std::thread::sleep(Duration::from_millis(60));
    Some(LineState {
        dsr: port.read_data_set_ready().unwrap_or(false),
        cts: port.read_clear_to_send().unwrap_or(false),
        cd: port.read_carrier_detect().unwrap_or(false),
        ri: port.read_ring_indicator().unwrap_or(false),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_state_summary_is_stable_for_the_retained_payload() {
        let live = LineState { dsr: true, cts: false, cd: true, ri: false };
        assert_eq!(live.summary(), "DSR=1 CTS=0 CD=1 RI=0");
        assert!(live.any_asserted());
        assert!(!LineState::default().any_asserted());
    }
}
