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

use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serialport::{DataBits, FlowControl, Parity, StopBits};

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

/// What the USB layer says is plugged in, independent of anything it says.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct UsbIdentity {
    pub vid: String,
    pub pid: String,
    pub serial: String,
    pub product: String,
    pub manufacturer: String,
}

impl UsbIdentity {
    /// The key the ladder cache is filed under.
    ///
    /// Prefers the USB serial because it survives a replug into a different
    /// port; falls back to VID:PID, which does not distinguish two identical
    /// adapters but is better than re-walking the whole ladder every scan.
    pub fn cache_key(&self) -> Option<String> {
        if !self.serial.is_empty() {
            Some(format!("usb:{}", self.serial))
        } else if !self.vid.is_empty() {
            Some(format!("vidpid:{}:{}", self.vid, self.pid))
        } else {
            None
        }
    }

    pub fn describe(&self) -> String {
        let name = match (self.manufacturer.trim(), self.product.trim()) {
            ("", "") => "USB serial adapter".to_string(),
            ("", p) => p.to_string(),
            (m, "") => m.to_string(),
            (m, p) => format!("{m} {p}"),
        };
        if self.vid.is_empty() {
            name
        } else {
            format!("{name} ({}:{})", self.vid, self.pid)
        }
    }
}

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

    fn bits(&self) -> DataBits {
        match self.bits {
            7 => DataBits::Seven,
            _ => DataBits::Eight,
        }
    }

    fn parity(&self) -> Parity {
        match self.parity {
            'E' => Parity::Even,
            'O' => Parity::Odd,
            _ => Parity::None,
        }
    }

    fn stop_bits(&self) -> StopBits {
        match self.stop_bits {
            2 => StopBits::Two,
            _ => StopBits::One,
        }
    }

    fn flow(&self) -> FlowControl {
        match self.flow {
            Flow::XonXoff => FlowControl::Software,
            Flow::RtsCts => FlowControl::Hardware,
            Flow::None => FlowControl::None,
        }
    }
}

/// A parsed `*IDN?` (or dialect equivalent) response.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Idn {
    pub manufacturer: String,
    pub model: String,
    pub serial: String,
    pub firmware: String,
    pub raw: String,
}

impl Idn {
    /// Split a comma-separated identity the way every SCPI instrument formats it.
    ///
    /// A non-SCPI dialect answers with one unsplittable line; that lands whole
    /// in `raw` with `model` carrying it too, so the knowledge base still gets
    /// something to match on rather than the string "Unknown".
    pub fn parse(raw: &str) -> Idn {
        let trimmed = raw.trim().trim_matches(char::from(0)).trim();
        let parts: Vec<&str> = trimmed.split(',').map(|p| p.trim()).collect();
        if parts.len() >= 2 {
            Idn {
                manufacturer: parts[0].to_string(),
                model: parts[1].to_string(),
                serial: parts.get(2).unwrap_or(&"").to_string(),
                firmware: parts.get(3).unwrap_or(&"").to_string(),
                raw: trimmed.to_string(),
            }
        } else {
            Idn {
                manufacturer: "Unknown".to_string(),
                model: trimmed.to_string(),
                serial: String::new(),
                firmware: String::new(),
                raw: trimmed.to_string(),
            }
        }
    }
}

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

// ---------------------------------------------------------------------------
// 1. Triage — which ports are worth opening
// ---------------------------------------------------------------------------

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
fn console_ports() -> HashSet<String> {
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

/// Walk up the sysfs device chain to the USB device node and read its identity.
///
/// The tty's own `device` link points at the usb-serial INTERFACE, not the
/// device, so `idVendor` is one or two levels up — hence the walk rather than a
/// fixed relative path, which is what makes this work for both `ttyUSB` (via
/// `usb-serial`) and `ttyACM` (via `cdc_acm`).
fn usb_identity_for(name: &str) -> Option<UsbIdentity> {
    let start = PathBuf::from(format!("/sys/class/tty/{name}/device"));
    let mut directory = fs::canonicalize(&start).ok()?;
    for _ in 0..6 {
        if directory.join("idVendor").exists() {
            let read = |f: &str| -> String {
                fs::read_to_string(directory.join(f))
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default()
            };
            return Some(UsbIdentity {
                vid: read("idVendor"),
                pid: read("idProduct"),
                serial: read("serial"),
                product: read("product"),
                manufacturer: read("manufacturer"),
            });
        }
        if !directory.pop() {
            break;
        }
    }
    None
}

/// The node to OPEN for a port whose identity is `path` (`/dev/ttyUSB0`).
///
/// IN A CONTAINER THE TWO ARE NOT THE SAME FILE. `/sys` is the host's, so sysfs
/// lists every adapter plugged into the machine — but `/dev` is the container's
/// own tmpfs, and a USB serial adapter plugged in after `up` (or at all, without
/// a `devices:` entry that would refuse to start on a box without one) never
/// gets a node there. The node sees the host's `/dev` bind-mounted somewhere
/// else and names that directory in `APK_SERIAL_DEV_DIR`; this is where the two
/// meet. The resource string keeps saying `/dev/…`, because that is the name
/// the port has on the machine it is plugged into.
pub fn device_node(path: &str) -> String {
    node_under(path, std::env::var("APK_SERIAL_DEV_DIR").ok().as_deref())
}

/// [`device_node`] with the directory passed in, so it can be tested without
/// touching the process environment.
fn node_under(path: &str, dev_dir: Option<&str>) -> String {
    match (dev_dir.map(str::trim), path.strip_prefix("/dev/")) {
        (Some(dir), Some(name)) if !dir.is_empty() => {
            format!("{}/{name}", dir.trim_end_matches('/'))
        }
        _ => path.to_string(),
    }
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
            eprintln!("   🛑 [SERIAL] /sys/class/tty unreadable ({e}) — no serial discovery this pass");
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
        eprintln!(
            "   🛑 [SERIAL] {} real port(s) have no device node here ({}) — in a container, \
             bind the host /dev and set APK_SERIAL_DEV_DIR, plus device_cgroup_rules for the tty majors",
            unreachable.len(),
            unreachable.join(", ")
        );
    }

    candidates.sort_by(|a, b| a.rank.cmp(&b.rank).then_with(|| a.name.cmp(&b.name)));
    candidates
}

// ---------------------------------------------------------------------------
// 2. Line state
// ---------------------------------------------------------------------------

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

/// Turn raw bytes into an identity, or reject them as line noise.
///
/// Bytes arriving but not being characters is the classic wrong-baud
/// signature, and it must NOT be reported as an identity — that is how an
/// instrument ends up in the knowledge base filed under a name made of framing
/// errors.
fn legible(raw: &[u8]) -> Option<Idn> {
    if raw.is_empty() {
        return None;
    }
    let text = String::from_utf8_lossy(raw);
    let clean: String = text
        .chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .collect();
    let clean = clean.trim().to_string();

    let printable = clean.chars().filter(|c| c.is_ascii_graphic()).count();
    if clean.len() < 2 || printable * 2 < clean.len() {
        return None;
    }
    Some(Idn::parse(&clean))
}

// ---------------------------------------------------------------------------
// 3b. Declared settings — the ladder's off switch
// ---------------------------------------------------------------------------

/// Parse `9600 7E2` or `9600 7E2 rtscts` (the shape [`LineSettings::label`]
/// prints) back into settings. Flow defaults to none.
pub fn parse_settings(text: &str) -> Option<LineSettings> {
    let mut words = text.split_whitespace();
    let baud: u32 = words.next()?.parse().ok()?;
    let framing: Vec<char> = words.next()?.to_ascii_uppercase().chars().collect();
    let (bits, parity, stop_bits) = match framing.as_slice() {
        [b @ ('7' | '8'), p @ ('N' | 'E' | 'O'), s @ ('1' | '2')] => {
            (*b as u8 - b'0', *p, *s as u8 - b'0')
        }
        _ => return None,
    };
    let flow = match words.next().map(|w| w.to_ascii_lowercase()) {
        None => Flow::None,
        Some(w) if w == "none" => Flow::None,
        Some(w) if w == "xonxoff" => Flow::XonXoff,
        Some(w) if w == "rtscts" => Flow::RtsCts,
        Some(_) => return None,
    };
    if words.next().is_some() {
        return None;
    }
    Some(LineSettings { baud, bits, parity, stop_bits, flow })
}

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
    let spec = std::env::var("APK_SERIAL_SETTINGS").ok()?;
    pinned_from(&spec, name, usb.map(|u| u.serial.as_str()).unwrap_or(""))
}

/// [`pinned_settings`] with the spec passed in, testable without the environment.
fn pinned_from(spec: &str, name: &str, usb_serial: &str) -> Option<LineSettings> {
    let mut by_serial = None;
    let mut by_name = None;
    let mut by_default = None;
    for entry in spec.split(',') {
        let Some((key, value)) = entry.split_once('=') else { continue };
        let key = key.trim().trim_start_matches("/dev/");
        let Some(settings) = parse_settings(value) else {
            eprintln!("   🛑 [SERIAL] APK_SERIAL_SETTINGS: cannot read `{}` — ignored", entry.trim());
            continue;
        };
        if !usb_serial.is_empty() && key == usb_serial {
            by_serial = Some(settings);
        } else if key == name {
            by_name = Some(settings);
        } else if key == "*" {
            by_default = Some(settings);
        }
    }
    by_serial.or(by_name).or(by_default)
}

// ---------------------------------------------------------------------------
// 4. The ladder cache
// ---------------------------------------------------------------------------

/// Where the last-known-good rung per adapter is remembered.
///
/// Runtime state, so it lives in the user cache and not in the repository: it
/// is machine-specific, it changes every scan, and thirteen agent sessions
/// share this checkout. A file here cannot collide with a commit.
fn cache_path() -> PathBuf {
    let base = std::env::var("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into())).join(".cache")
        });
    base.join("apkaudio").join("serial_ladder.json")
}

fn load_cache() -> std::collections::HashMap<String, LineSettings> {
    fs::read_to_string(cache_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_cache(cache: &std::collections::HashMap<String, LineSettings>) {
    let path = cache_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(cache) {
        let _ = fs::write(path, text);
    }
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

// ---------------------------------------------------------------------------
// 6. What the connect path needs
// ---------------------------------------------------------------------------

/// The line settings a previous scan proved work for the instrument on `path`.
///
/// Exists so `open_resource` does not have to re-run the ladder every time
/// somebody sends a command. Discovery negotiates once and writes it down; the
/// connect path reads it back.
///
/// Declared settings ([`pinned_settings`]) outrank the cache: the operator's
/// word is not something a scan gets to overrule.
pub fn cached_settings_for_path(path: &str) -> Option<LineSettings> {
    let name = path.trim_start_matches("/dev/");
    let usb = usb_identity_for(name);
    if let Some(p) = pinned_settings(name, usb.as_ref()) {
        return Some(p);
    }
    let key = usb?.cache_key()?;
    load_cache().get(&key).copied()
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

/// Open a serial port with a COMPLETE line configuration.
///
/// The one entry point for opening an `ASRL` resource. Everything that used to
/// be left to chance — baud, data bits, parity, stop bits, flow control, DTR,
/// and a read timeout — is set here, because the failure it replaces was a bare
/// `File::open` that inherited whatever the port was last left at and then
/// blocked forever on a read that no timeout applied to.
pub fn open_port(
    path: &str,
    settings: LineSettings,
    timeout: Duration,
) -> Result<Box<dyn serialport::SerialPort>, String> {
    let mut port = serialport::new(device_node(path), settings.baud)
        .data_bits(settings.bits())
        .parity(settings.parity())
        .stop_bits(settings.stop_bits())
        .flow_control(settings.flow())
        .timeout(timeout)
        .open()
        .map_err(|e| format!("{path}: {e}"))?;
    // Raised because an instrument in DTR/DSR flow control will not transmit
    // until it sees this. Not raising it is indistinguishable from a dead meter.
    let _ = port.write_data_terminal_ready(true);
    let _ = port.write_request_to_send(true);
    Ok(port)
}
