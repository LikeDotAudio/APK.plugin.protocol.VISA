// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The result record the caller publishes: one per port, negatives included.

use serde::{Deserialize, Serialize};

use super::{Idn, LineSettings, LineState, UsbIdentity};

/// How far a port got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    /// Answered a dialect query with a parseable identity.
    Identified,
    /// Real port, opened cleanly, and said nothing on any rung of the ladder.
    Mute,
    /// Could not be opened — held by another process, or permissions.
    Denied,
    /// Deliberately not probed: the system console or an operator denylist.
    Skipped,
}

impl Status {
    /// The word published to the retained tree.
    pub fn as_str(&self) -> &'static str {
        match self {
            Status::Identified => "identified",
            Status::Mute => "unidentified",
            Status::Denied => "port-busy",
            Status::Skipped => "skipped",
        }
    }
}

/// Everything learned about one serial port in one scan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SerialFinding {
    /// The VISA resource string, unchanged in shape from the old enumerator so
    /// existing callers keep working.
    pub resource: String,
    pub path: String,
    pub usb: Option<UsbIdentity>,
    pub line: LineState,
    pub settings: Option<LineSettings>,
    pub idn: Option<Idn>,
    pub status: Status,
    /// One human sentence naming what was tried and what came back — this is
    /// what gets published for a mute port, and it is the entire point of
    /// reporting negatives.
    pub evidence: String,
    /// How many rungs were walked before giving up or succeeding.
    pub rungs_tried: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mute_port_is_a_published_status_not_an_absence() {
        // The whole point of the engine: silence has to reach the bus as a row.
        assert_eq!(Status::Mute.as_str(), "unidentified");
        assert_eq!(Status::Identified.as_str(), "identified");
        assert_eq!(Status::Denied.as_str(), "port-busy");
    }
}
