// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Serial resource NAMES, and nothing else.
//!
//! This is the cheap half of serial discovery: which `ASRL` addresses exist on
//! this machine. It opens nothing and sends nothing, so it stays fast enough to
//! run beside the mDNS browse and the subnet sweep in
//! [`crate::scan_for_devices`].
//!
//! What is actually ATTACHED to those addresses is a different and much more
//! expensive question — baud, framing and flow control all have to be
//! negotiated before a port will say who it is — and it is answered by
//! [`crate::serial_hunter::hunt`].
//!
//! It used to answer both badly. `read_dir("/dev")` matching `ttyUSB*` and
//! `ttyACM*` looks right until you notice what it leaves out and what it lets
//! in: it never saw a motherboard `ttyS*` at all, and downstream nothing
//! filtered the 31 phantom 8250 nodes Linux registers unconditionally. Triage
//! now decides, in one place, and both callers get the same answer.

use crate::serial_hunter;

/// Every serial port on this machine worth addressing, as VISA resources.
///
/// Serial ports, then USB instruments (USBTMC — see `crate::usbtmc`): both are
/// local buses, found by looking at this machine rather than at the network.
pub fn discover_local_devices() -> Vec<String> {
    serial_hunter::triage_ports()
        .into_iter()
        .map(|candidate| format!("ASRL{}::INSTR", candidate.path))
        .chain(crate::usbtmc::discover())
        .collect()
}
