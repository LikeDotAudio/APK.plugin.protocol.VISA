// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Triage — which ports are real, reachable and not a console, best first.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use super::usb::usb_identity_for;
use super::{device_node, UsbIdentity};

/// A candidate port and the sysfs facts that came free with it.
#[derive(Debug, Clone)]
pub struct SerialCandidate {
    pub path: String,
    pub name: String,
    pub usb: Option<UsbIdentity>,
    /// Lower sorts first. USB-attached ports outrank motherboard UARTs because
    /// an instrument someone just plugged in is the one being looked for.
    pub rank: u8,
}

/// Ports the scan must never write to.
///
/// The kernel console is the one that matters: sending `*IDN?` to it scribbles
/// on the system log device, and on a serial-console box it is also how you
/// interrupt a bootloader. Read from `/proc/consoles` rather than hard-coded,
/// because which tty that is differs per machine.
pub(super) fn console_ports() -> HashSet<String> {
    let mut denied = HashSet::new();
    if let Ok(contents) = fs::read_to_string("/proc/consoles") {
        for line in contents.lines() {
            if let Some(name) = line.split_whitespace().next() {
                denied.insert(name.to_string());
            }
        }
    }
    // Operator override, colon-free and space-free by construction: a
    // comma-separated list of bare tty names.
    if let Ok(extra) = std::env::var("APK_SERIAL_DENYLIST") {
        for name in extra.split(',') {
            let name = name.trim().trim_start_matches("/dev/");
            if !name.is_empty() {
                denied.insert(name.to_string());
            }
        }
    }
    denied
}

/// Every serial port on this machine that is worth a probe, best first.
///
/// The `ttyS*` rule is the whole reason this function exists. Linux registers
/// `ttyS0`–`ttyS31` unconditionally; `/sys/class/tty/ttySN/type` is `0`
/// (`PORT_UNKNOWN`) for the ones with no UART behind them. Keeping only the
/// typed ones took this box from 32 candidates to 2.
pub fn triage_ports() -> Vec<SerialCandidate> {
    let denied = console_ports();
    let mut candidates = Vec::new();
    // Real ports sysfs can see and this process cannot open. Reported, never
    // dropped quietly: four online adapters vanished from discovery exactly
    // this way, the orchestrator's container seeing them in /sys/class/tty and
    // having no /dev node for any of them, and not one line said so.
    let mut unreachable: Vec<String> = Vec::new();

    let entries = match fs::read_dir("/sys/class/tty") {
        Ok(e) => e,
        Err(e) => {
            apk_plugin_runner::elog!(error, "   🛑 [SERIAL] /sys/class/tty unreadable ({e}) — no serial discovery this pass");
            return candidates;
        }
    };

    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let dev_path = format!("/dev/{name}");

        let rank = if name.starts_with("ttyUSB") || name.starts_with("ttyACM") {
            0
        } else if name.starts_with("ttyS") {
            // PORT_UNKNOWN means the 8250 driver registered a node for a UART
            // that is not there. Skip silently: there are 31 of them and each
            // one would otherwise cost a full ladder of timeouts.
            let port_type = fs::read_to_string(format!("/sys/class/tty/{name}/type"))
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            if port_type.is_empty() || port_type == "0" {
                continue;
            }
            1
        } else {
            // ttyprintk, ptys, virtual consoles — never instruments.
            continue;
        };

        if denied.contains(&name) {
            continue;
        }
        if !Path::new(&device_node(&dev_path)).exists() {
            unreachable.push(name);
            continue;
        }

        candidates.push(SerialCandidate {
            path: dev_path,
            usb: usb_identity_for(&name),
            name,
            rank,
        });
    }

    if !unreachable.is_empty() {
        unreachable.sort();
        apk_plugin_runner::elog!(
            error,
            "   🛑 [SERIAL] {} real port(s) have no device node here ({}) — in a container, \
             bind the host /dev and set APK_SERIAL_DEV_DIR, plus device_cgroup_rules for the tty majors",
            unreachable.len(),
            unreachable.join(", ")
        );
    }

    candidates.sort_by(|a, b| a.rank.cmp(&b.rank).then_with(|| a.name.cmp(&b.name)));
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triage_never_returns_a_phantom_uart() {
        // Runs anywhere: on a box with no serial hardware the list is simply empty.
        // What it must never contain is a ttyS with PORT_UNKNOWN, because those are
        // registered unconditionally and there are 31 of them.
        for candidate in triage_ports() {
            if candidate.name.starts_with("ttyS") {
                let port_type = std::fs::read_to_string(format!(
                    "/sys/class/tty/{}/type",
                    candidate.name
                ))
                .unwrap_or_default();
                assert_ne!(port_type.trim(), "0", "{} is a phantom UART", candidate.name);
            }
        }
    }
}
