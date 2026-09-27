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

mod cache;
mod finding;
mod idn;
mod ladder;
mod line;
mod line_settings;
mod node;
mod pinned;
mod rung;
mod triage;
mod usb;

pub use cache::cached_settings_for_path;
pub use finding::{SerialFinding, Status};
pub use idn::Idn;
pub use line::{read_line_state, LineState};
pub use line_settings::{Flow, LineSettings, FALLBACK_SETTINGS};
pub use node::{device_node, open_port};
pub use pinned::{parse_settings, pinned_settings};
pub use triage::{triage_ports, SerialCandidate};
pub use usb::UsbIdentity;

use cache::{load_cache, save_cache};
use ladder::ladder;
use rung::try_rung;

// ---------------------------------------------------------------------------
// 5. The scan
// ---------------------------------------------------------------------------

/// Probe every real serial port and report what each one turned out to be.
///
/// Every candidate produces exactly one finding, including the ones that say
/// nothing — see the module header on why negatives are published.
pub fn hunt() -> Vec<SerialFinding> {
    let candidates = triage_ports();
    if candidates.is_empty() {
        return Vec::new();
    }

    println!(
        "   🔌 [SERIAL] {} real port(s) after triage: {}",
        candidates.len(),
        candidates
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );

    let mut cache = load_cache();
    let mut cache_dirty = false;
    let mut findings = Vec::new();

    for candidate in candidates {
        findings.push(probe_candidate(&candidate, &mut cache, &mut cache_dirty, true));
    }

    if cache_dirty {
        save_cache(&cache);
    }

    findings
}

/// Everything one port is asked, and the one finding it produces.
///
/// `ladder_allowed` is false for a single-port refresh: that port is asked at
/// its declared or last-known-good settings or not at all, because the ladder
/// is how four meters ended up beeping (see `pinned_settings`), and a button
/// press must never be what starts it.
fn probe_candidate(
    candidate: &SerialCandidate,
    cache: &mut std::collections::HashMap<String, LineSettings>,
    cache_dirty: &mut bool,
    ladder_allowed: bool,
) -> SerialFinding {
    let resource = format!("ASRL{}::INSTR", candidate.path);
    let line = read_line_state(&candidate.path).unwrap_or_default();

    let cache_key = candidate.usb.as_ref().and_then(|u| u.cache_key());
    let preferred = cache_key.as_ref().and_then(|k| cache.get(k).copied());
    if let Some(p) = preferred {
        println!(
            "   ↩️  [SERIAL] {} — trying last-known-good {} first",
            candidate.name,
            p.label()
        );
    }

    // A declared port gets one rung and no ladder — see `pinned_settings`.
    let pinned = pinned_settings(&candidate.name, candidate.usb.as_ref());
    let rungs = match (pinned, preferred) {
        (Some(p), _) => vec![p],
        (None, Some(p)) if !ladder_allowed => vec![p],
        (None, None) if !ladder_allowed => {
            println!(
                "   ⏭️  [SERIAL] {} — no declared or last-known-good settings; a refresh does not walk the ladder",
                candidate.name
            );
            return SerialFinding {
                evidence: "not asked: no declared (APK_SERIAL_SETTINGS) or last-known-good settings, \
                           and a single-port refresh never walks the baud/framing ladder"
                    .to_string(),
                resource,
                path: candidate.path.clone(),
                usb: candidate.usb.clone(),
                line,
                settings: None,
                idn: None,
                status: Status::Skipped,
                rungs_tried: 0,
            };
        }
        (None, _) => ladder(preferred, line),
    };
    let mut tried = 0usize;
    let mut found: Option<(LineSettings, Idn)> = None;
    let mut denied: Option<String> = None;

    for rung in rungs {
        tried += 1;
        match try_rung(&candidate.path, rung, pinned.is_some()) {
            Ok(Some(idn)) => {
                found = Some((rung, idn));
                break;
            }
            Ok(None) => {}
            Err(e) => {
                denied = Some(e);
                break;
            }
        }
    }

    match (found, denied) {
        (Some((settings, idn)), _) => {
            println!(
                "   ✅ [SERIAL] {} — {} at {} ({} rung(s))",
                candidate.name,
                idn.raw,
                settings.label(),
                tried
            );
            if let Some(key) = cache_key {
                if cache.get(&key) != Some(&settings) {
                    cache.insert(key, settings);
                    *cache_dirty = true;
                }
            }
            SerialFinding {
                evidence: format!(
                    "identified at {} after {tried} rung(s); {}",
                    settings.label(),
                    line.summary()
                ),
                resource,
                path: candidate.path.clone(),
                usb: candidate.usb.clone(),
                line,
                settings: Some(settings),
                idn: Some(idn),
                status: Status::Identified,
                rungs_tried: tried,
            }
        }
        (None, Some(err)) => {
            println!(
                "   🚫 [SERIAL] {} — cannot open ({err}); another process is probably holding it",
                candidate.name
            );
            SerialFinding {
                evidence: format!("port could not be opened: {err}"),
                resource,
                path: candidate.path.clone(),
                usb: candidate.usb.clone(),
                line,
                settings: None,
                idn: None,
                status: Status::Denied,
                rungs_tried: tried,
            }
        }
        (None, None) => {
            // The two mute cases are different problems and the operator
            // cannot tell them apart from a row that just says "not found".
            let diagnosis = if line.any_asserted() {
                "far end is powered and driving the handshake lines, but answered no dialect \
                 on any rung — check the instrument's interface is set to RS-232 rather than \
                 GPIB, and that its flow control matches the cable"
            } else {
                "no handshake lines asserted — nothing attached, instrument powered down, or a \
                 straight-through cable where a null-modem is needed"
            };
            println!(
                "   ⚠️  [SERIAL] {} — mute after {tried} rung(s). {}",
                candidate.name,
                line.summary()
            );
            SerialFinding {
                evidence: format!("{tried} rung(s) tried, {}; {diagnosis}", line.summary()),
                resource,
                path: candidate.path.clone(),
                usb: candidate.usb.clone(),
                line,
                settings: None,
                idn: None,
                status: Status::Mute,
                rungs_tried: tried,
            }
        }
    }
}

/// Ask ONE port again, now — the Discovered VISA tab's refresh.
///
/// `None` when `path` is not a port triage would probe (gone, a phantom UART,
/// the console, denylisted). Never walks the ladder: see `probe_candidate`.
pub fn hunt_port(path: &str) -> Option<SerialFinding> {
    let candidate = triage_ports().into_iter().find(|c| c.path == path)?;
    let mut cache = load_cache();
    let mut cache_dirty = false;
    let finding = probe_candidate(&candidate, &mut cache, &mut cache_dirty, false);
    if cache_dirty {
        save_cache(&cache);
    }
    Some(finding)
}

/// Resource strings only — the shape the existing enumerator contract promises.
pub fn hunt_resource_names() -> Vec<String> {
    hunt().into_iter().map(|f| f.resource).collect()
}
