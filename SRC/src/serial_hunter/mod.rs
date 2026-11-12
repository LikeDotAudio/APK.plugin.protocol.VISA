// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Find instruments on RS-232, where "reachable" is not a yes/no question.
//!
//! This module owns serial discovery: which ports are real, what is physically
//! attached to them, and what line settings — if any — an instrument on the far
//! end will answer to. It publishes nothing and opens no sockets; it hands
//! findings back and the caller decides what reaches the bus.
//!
//! WHY THIS IS NOT THE USB ENUMERATOR IT REPLACES THE GUTS OF.
//!
//! A TCPIP resource either answers on a port or it does not, and one probe
//! settles it. A serial resource has no such address. Baud, data bits, parity,
//! stop bits and flow control all have to match before a single legible byte
//! crosses, and every wrong combination fails EXACTLY as a dead cable does:
//! silence until the timeout. The old enumerator named `/dev/ttyUSB0` and let
//! pyvisa open it at its 9600-8N1 default, so an instrument set to anything
//! else was indistinguishable from an empty socket — invisible, with nothing
//! logged to argue with.
//!
//! So discovery here is three separate questions, cheapest first, and each one
//! is reported even when the next one fails:
//!
//!   1. IS THE PORT REAL — `/sys/class/tty` triage. This box advertises 32
//!      `ASRL` resources through pyvisa and 31 of them are phantom 8250s that
//!      were never wired to a UART. Probing those is not slow, it is 31 ports
//!      times the whole ladder of timeouts, and it is the reason a serial scan
//!      has to triage before it probes.
//!   2. WHAT IS ATTACHED — USB vendor, product and serial straight off sysfs.
//!      Free, needs no line settings, survives a replug, and identifies the
//!      ADAPTER even when the instrument behind it says nothing.
//!   3. WHAT WILL IT TALK TO — modem line state, then the negotiation ladder.
//!
//! NEGATIVE FINDINGS ARE FINDINGS. A port that enumerates and stays mute is
//! returned with `Status::Mute` and its evidence attached, because the failure
//! this module exists to end is a silent port being dropped on the floor: the
//! instrument was missing from the Discovered tab and there was no row, no
//! timestamp and no line state to reason from. A mute port with DSR low is a
//! cable or a powered-down meter; a mute port with DSR high is a settings
//! mismatch. Those are different problems and the caller cannot tell them apart
//! unless both are published.
//!
//! NOTHING HERE MAY WRITE A COMMAND THAT CHANGES INSTRUMENT STATE. The ladder
//! sends identity queries only. A serial port may be a console, a UPS or a GPS
//! as easily as a DMM, and this module is the one that has to assume it is.
//!
//! THE TESTS ARE HARDWARE-FREE ON PURPOSE. Each file carries its own.
//! The parts of serial discovery that can be got wrong silently are the parts
//! that do not touch a port: what counts as an identity, what order the ladder
//! walks, and which key a cached rung is filed under. A test that needed a DMM
//! plugged in would not run on CI and would not have caught any of those.

mod cache;
mod finding;
mod hold;
mod idn;
mod ladder;
mod line;
mod line_settings;
mod node;
mod pinned;
mod rung;
mod scan;
mod triage;
mod usb;

pub use cache::cached_settings_for_path;
pub use finding::{SerialFinding, Status};
pub use hold::{hold_port, PortHold};
pub use idn::Idn;
pub use line::{read_line_state, LineState};
pub use line_settings::{Flow, LineSettings, FALLBACK_SETTINGS};
pub use node::{device_node, open_port};
pub use pinned::{parse_settings, pinned_settings};
pub use scan::{hunt, hunt_port, hunt_resource_names};
pub use triage::{triage_ports, SerialCandidate};
pub use usb::UsbIdentity;
