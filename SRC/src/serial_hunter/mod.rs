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

use std::io::Write;
use std::time::Duration;

mod cache;
mod finding;
mod idn;
mod line;
mod line_settings;
mod node;
mod pinned;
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
use idn::legible;

// ---------------------------------------------------------------------------
// 3. The ladder
// ---------------------------------------------------------------------------

/// Identity queries, in the order they are worth asking.
///
/// `*IDN?` is IEEE 488.2 and answers for anything built after about 1990. The
/// rest are here because bench DMMs outlive their standards: a Fluke 8842A
/// wants a bare CR, and several Keithley 
/// units predate `*IDN?` entirely and answer a status query instead. Each entry
/// is (query, terminator, description) and every one of them is READ-ONLY.
const DIALECTS: [(&str, &str, &str); 5] = [
    ("*IDN?", "\n", "SCPI"),
    ("*IDN?", "\r\n", "SCPI CRLF"),
    ("*IDN?", "\r", "SCPI CR"),
    ("ID?", "\r\n", "legacy ID?"),
    ("U0X", "\r\n", "Keithley status"),
];

/// Baud rates, most likely first.
///
/// 9600 leads because it is the power-on default of almost every bench
/// instrument with a DB-9 on it, and the slow tail is not padding: an HP 34401A
/// tops out at 9600 and can be sitting on 300.
const BAUDS: [u32; 10] = [9600, 19200, 38400, 115200, 57600, 4800, 2400, 1200, 600, 300];

/// Framings, most likely first. 8N1 is the default almost everywhere; the 7-bit
/// even/odd pair is what the older HP and Fluke units ship configured for.
const FRAMINGS: [(u8, char, u8); 3] = [(8, 'N', 1), (7, 'E', 1), (7, 'O', 1)];

/// Flow control, most likely first.
///
/// `None` first because it is what a correctly-wired three-wire cable needs.
/// `RtsCts` is last and matters: an instrument in hardware-handshake mode with
/// a full cable will not send until RTS/CTS agree, and `None` cannot make it.
const FLOWS: [Flow; 3] = [Flow::None, Flow::XonXoff, Flow::RtsCts];

/// The full ladder, cached combination first.
///
/// Ordered by joint probability rather than by nesting convenience: every
/// framing at 9600 comes before anything at 19200, because a wrong baud and a
/// wrong parity are equally silent but a wrong baud is far more likely to be
/// the thing that is wrong.
///
/// HARDWARE FLOW CONTROL IS DROPPED WHEN CTS IS LOW, and that is a correctness
/// rule before it is a speed one. `write_all` on a port in RTS/CTS mode blocks
/// until the far end raises CTS — there is no read timeout to rescue it, so a
/// three-wire cable does not make that rung fail, it makes the scan hang
/// forever. CTS is sampled before any byte is sent precisely so this decision
/// can be made from evidence.
fn ladder(preferred: Option<LineSettings>, line: LineState) -> Vec<LineSettings> {
    let flows: Vec<Flow> = FLOWS
        .iter()
        .copied()
        .filter(|f| *f != Flow::RtsCts || line.cts)
        .collect();

    let mut rungs = Vec::with_capacity(BAUDS.len() * FRAMINGS.len() * flows.len());
    if let Some(p) = preferred {
        rungs.push(p);
    }
    for &baud in BAUDS.iter() {
        for &(bits, parity, stop) in FRAMINGS.iter() {
            for &flow in flows.iter() {
                let candidate = LineSettings {
                    baud,
                    bits,
                    parity,
                    stop_bits: stop,
                    flow,
                };
                if Some(candidate) != preferred {
                    rungs.push(candidate);
                }
            }
        }
    }
    rungs
}

/// How long to wait for a first byte at a given baud.
///
/// Scaled, not fixed. A fixed 220 ms is generous at 115200 and too SHORT at
/// 300, where writing the six characters of `*IDN?\n` occupies 200 ms on its
/// own before the instrument has heard the question. Ten bits per character
/// covers start and stop bits; the doubling leaves room for the reply to come
/// back at the same rate.
fn rung_timeout(baud: u32, chars: usize) -> Duration {
    let bits = (chars * 10) as u64;
    let transit_ms = (bits * 1000) / baud.max(300) as u64;
    Duration::from_millis((transit_ms * 2).clamp(140, 900))
}

/// Ask one port, configured one way, who it is.
///
/// TWO PHASES, AND THE SPLIT IS WHAT MAKES THE LADDER AFFORDABLE. Phase one
/// asks `*IDN?` and waits only to learn whether ANY byte comes back. A wrong
/// baud is silent no matter which dialect is spoken, so walking five dialects
/// at a wrong baud is five times the cost of learning nothing — it is what
/// turned a 90-rung ladder into a ten-minute scan. Only when bytes actually
/// arrive does phase two spend real time finding the dialect that parses.
///
/// Returns `Ok(None)` for a clean open that produced no bytes — the ordinary
/// case on 89 of 90 rungs — and `Err` only when the port could not be opened at
/// all, which is worth abandoning the whole ladder for.
///
/// `pinned` is a port whose settings the operator declared: it is asked once,
/// patiently, and never walked through the other dialects — see
/// [`pinned_settings`] for why a second query is not free.
fn try_rung(path: &str, settings: LineSettings, pinned: bool) -> Result<Option<Idn>, String> {
    let timeout = if pinned {
        Duration::from_millis(1000)
    } else {
        rung_timeout(settings.baud, 8)
    };
    let mut port = serialport::new(device_node(path), settings.baud)
        .data_bits(settings.bits())
        .parity(settings.parity())
        .stop_bits(settings.stop_bits())
        .flow_control(settings.flow())
        .timeout(timeout)
        .open()
        .map_err(|e| e.to_string())?;

    let _ = port.write_data_terminal_ready(true);
    let _ = port.write_request_to_send(true);

    // Phase one: is anything there at all?
    let _ = port.clear(serialport::ClearBuffer::All);
    if port.write_all(b"*IDN?\n").is_err() {
        return Ok(None);
    }
    let _ = port.flush();
    let first = read_until_quiet(&mut *port);
    if first.is_empty() {
        return Ok(None);
    }

    // Phase two: something answered. Now it is worth finding the dialect that
    // yields a legible identity — starting with the reply already in hand,
    // because SCPI instruments answer the phase-one query correctly.
    if let Some(idn) = legible(&first) {
        return Ok(Some(idn));
    }
    if pinned {
        return Ok(None);
    }

    for (query, terminator, _label) in DIALECTS.iter() {
        let _ = port.clear(serialport::ClearBuffer::All);
        let message = format!("{query}{terminator}");
        if port.write_all(message.as_bytes()).is_err() {
            continue;
        }
        let _ = port.flush();
        if let Some(idn) = legible(&read_until_quiet(&mut *port)) {
            return Ok(Some(idn));
        }
    }

    Ok(None)
}

/// Read until the line goes quiet rather than until a buffer fills.
///
/// An instrument answers in one short line. A fixed-size read would block for
/// the whole timeout on every rung, which is the difference between a scan that
/// finishes and one that does not.
fn read_until_quiet(port: &mut dyn serialport::SerialPort) -> Vec<u8> {
    let mut collected: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 256];
    loop {
        match port.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                collected.extend_from_slice(&chunk[..n]);
                if collected.contains(&b'\n') || collected.len() > 512 {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    collected
}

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

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
