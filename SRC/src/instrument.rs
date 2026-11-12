// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! One question to one instrument, over whichever transport its VISA resource
//! names: the `*IDN?` probe the scan and the heartbeat ask, and the SCPI write
//! the Write daemon runs.
//!
//! WAS TWO `python3 -c` PROGRAMS (`VISA_PROBE_SCRIPT`, `VISA_WRITE_SCRIPT`),
//! run once per question in the `plugins-python` image. They are native now,
//! and the image is the plain plugin one. What they did is kept, rule for rule:
//!
//!   * `TCPIP::<host>::<device>::INSTR` — VXI-11 to the device the resource
//!     NAMES (`gpib7,5` behind a gateway), through [`crate::vxi11`]. This was
//!     the hand-written Python client; no device clear, no lock expiry.
//!   * `TCPIP::<host>::INSTR` — VXI-11 to `inst0`. This was pyvisa's path, and
//!     it keeps pyvisa's two habits: DEVICE CLEAR after a failed exchange, and
//!     (probe only) the gateway's lock-expiry page after "error creating link:
//!     3" / VI_ERROR_IO.
//!   * `TCPIP::<host>::<port>::SOCKET` — raw SCPI over TCP, newline terminated.
//!   * `ASRL<path>::INSTR` — the serial hunter's: probed with `hunt_port` at the
//!     port's declared or negotiated settings, written at the same settings.
//!     NEVER at a guessed 9600-8N1: the ladder's guesses made four meters beep.
//!   * `USB<n>::0x<vid>::0x<pid>[::<serial>]::INSTR` — through the kernel's
//!     usbtmc driver (`/dev/usbtmc<N>`); see `usbtmc`.
//!   * `GPIB…` (local) — a clear error. It needs a linux-gpib backend this
//!     image has never carried; pyvisa-py failed on it here too, only less
//!     plainly.
//!
//! What pyvisa's session also did — its own open/close — is the VXI-11
//! client's create_link / destroy_link, on every path out. The deadline that
//! used to be a subprocess ceiling (SIGTERM, then SIGKILL) is a deadline on
//! every socket operation, so no question outlives it by more than its
//! teardown.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::settings::Settings;
use crate::vxi11::{self, Vxi11Error};

/// What a VISA resource string asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resource {
    /// VXI-11 to `device` on `host`. `explicit_device`: the resource named the
    /// device (`gpib7,5`, `hislip0`); `false` is the bare `TCPIP::host::INSTR`
    /// form, whose device is `inst0`.
    Vxi11 { host: String, device: String, explicit_device: bool },
    /// Raw SCPI over TCP.
    Socket { host: String, port: u16 },
    /// A serial port, by its path (`/dev/ttyUSB0`).
    Serial { path: String },
    /// A USB instrument, through the kernel's usbtmc driver — see `usbtmc`.
    Usb { resource: String },
    /// A resource this agent cannot speak, and why.
    Unsupported { reason: String },
}

/// The LINK a resource is reached over — what two commands must not use at
/// the same time. Every GPIB address behind one gateway shares its host; a
/// socket is its host:port; a tty and a USB device are themselves. The write
/// daemon runs commands on different links in parallel, one per link.
pub fn link_key(resource: &str) -> String {
    match parse_resource(resource) {
        Resource::Vxi11 { host, .. } => format!("vxi11:{}", host.to_ascii_lowercase()),
        Resource::Socket { host, port } => format!("socket:{}:{port}", host.to_ascii_lowercase()),
        Resource::Serial { path } => format!("serial:{path}"),
        Resource::Usb { resource } => format!("usb:{resource}"),
        Resource::Unsupported { .. } => format!("other:{resource}"),
    }
}

/// Parse one VISA resource string. Case-insensitive in its keywords, as VISA is.
pub fn parse_resource(resource: &str) -> Resource {
    let resource = resource.trim();
    let parts: Vec<&str> = resource.split("::").collect();
    let upper = parts.first().map(|p| p.to_ascii_uppercase()).unwrap_or_default();
    let unsupported = |reason: String| Resource::Unsupported { reason };

    if let Some(board) = upper.strip_prefix("TCPIP") {
        if !board.chars().all(|c| c.is_ascii_digit()) {
            return unsupported(format!("{resource}: not a TCPIP resource"));
        }
        let host = parts.get(1).map(|h| h.trim()).unwrap_or("");
        if host.is_empty() {
            return unsupported(format!("{resource}: no host"));
        }
        let kind = parts.last().map(|k| k.to_ascii_uppercase()).unwrap_or_default();
        return match (parts.len(), kind.as_str()) {
            (3, "INSTR") => Resource::Vxi11 {
                host: host.to_string(),
                device: "inst0".to_string(),
                explicit_device: false,
            },
            (4, "INSTR") => {
                let device = parts[2].trim();
                if device.is_empty() {
                    return unsupported(format!("{resource}: empty device name"));
                }
                Resource::Vxi11 {
                    host: host.to_string(),
                    device: device.to_string(),
                    // A numeric "device" is what the Python client left to
                    // pyvisa; it keeps pyvisa's path (clear, lock expiry).
                    explicit_device: !device.chars().all(|c| c.is_ascii_digit()),
                }
            }
            (4, "SOCKET") => match parts[2].trim().parse::<u16>() {
                Ok(port) if port != 0 => Resource::Socket { host: host.to_string(), port },
                _ => unsupported(format!("{resource}: {:?} is not a port", parts[2])),
            },
            _ => unsupported(format!("{resource}: not a TCPIP INSTR or SOCKET resource")),
        };
    }
    if upper.starts_with("ASRL") && parts.len() == 2 && parts[1].eq_ignore_ascii_case("INSTR") {
        let path = parts[0][4..].trim();
        if path.is_empty() {
            return unsupported(format!("{resource}: no serial port named"));
        }
        return Resource::Serial { path: path.to_string() };
    }
    if upper.starts_with("USB") {
        return match crate::usbtmc::parse(resource) {
            Some(_) => Resource::Usb { resource: resource.to_string() },
            None => unsupported(format!("{resource}: not a USB<n>::0x<vid>::0x<pid>[::<serial>]::INSTR resource")),
        };
    }
    if upper.starts_with("GPIB") {
        return unsupported(format!(
            "{resource}: a local GPIB board needs linux-gpib, which this image does not carry \
             (a GPIB instrument behind a LAN gateway is TCPIP::<gateway>::gpibN,M::INSTR)"
        ));
    }
    unsupported(format!("{resource}: not a VISA resource this agent speaks"))
}

/// A `*IDN?` reply as the probe's JSON record. The split every SCPI
/// instrument answers in: make, model, serial, firmware — fields missing from
/// the reply are `Unknown` (model) or empty, and `raw_idn` is the whole line.
pub fn idn_record(idn: &str) -> Value {
    let raw = idn.trim();
    let parts: Vec<&str> = raw.split(',').map(str::trim).collect();
    let part = |i: usize, missing: &str| parts.get(i).map(|p| p.to_string()).unwrap_or_else(|| missing.to_string());
    json!({
        "manufacturer": part(0, "Unknown"),
        "model": part(1, "Unknown"),
        "serial": part(2, ""),
        "firmware": part(3, ""),
        "raw_idn": raw,
    })
}

fn error_record(why: impl std::fmt::Display) -> Value {
    let why = why.to_string();
    json!({ "error": if why.is_empty() { "no response".to_string() } else { why } })
}

/// The longest a probe can take: its deadline, plus the one teardown round
/// trip allowed past it. What the heartbeat paces its rotation by — the job
/// the Python ceiling (deadline + 1 s, then SIGTERM) used to do.
pub fn probe_ceiling(s: &Settings) -> Duration {
    s.probe_deadline + s.destroy_timeout
}

/// Ask `resource` who it is. Always a JSON record: the identity
/// (`manufacturer`, `model`, `serial`, `firmware`, `raw_idn`), or `{"error"}`.
/// Blocking; the agent runs it off its runtime.
pub fn probe_idn(resource: &str, s: &Settings) -> Value {
    let deadline = Instant::now() + s.probe_deadline;
    let answer = match parse_resource(resource) {
        Resource::Vxi11 { host, device, explicit_device } => {
            let asked = vxi11::exchange(
                &vxi11::Exchange {
                    host: &host,
                    device: &device,
                    command: "*IDN?",
                    want_reply: true,
                    io_timeout: s.probe_io_timeout,
                    deadline,
                    // A gateway instrument too (gpib7,30,6): a failed exchange left
                    // unread is the NEXT one's answer — the bench's 66104A answered a
                    // scan's *IDN? with "+16" and was published as an unknown.
                    clear_on_failure: true,
                },
                s,
            );
            if let Err(why) = &asked {
                // pyvisa's path only, as before: a gateway holding a stuck
                // VXI-11 lock refuses the link, and its expiry page frees it
                // for the next pass.
                if !explicit_device && why.suggests_stuck_lock() {
                    expire_gateway_locks(&host, s);
                }
            }
            asked.map_err(|e| e.to_string())
        }
        Resource::Socket { host, port } => {
            socket_exchange(&host, port, "*IDN?", true, s.probe_io_timeout, deadline, s)
        }
        Resource::Serial { path } => return probe_serial(&path),
        Resource::Usb { resource } => crate::usbtmc::exchange(&resource, "*IDN?", true, s.probe_io_timeout)
            .map(|raw| vxi11::decode_reply(&raw)),
        Resource::Unsupported { reason } => Err(reason),
    };
    match answer {
        // A reply that leads with an integer ("+0,\"No error\"", "-113,...", "+16") is
        // an error-queue or reading answer left over from another exchange, never an
        // identity: filed as one it becomes a device called "+0" (ROAD-3539).
        Ok(idn) if crate::pyvisa_wrapper::error_code(&idn).is_some() =>
            error_record(format!("not an identity: {:?} is a left-over error-queue or reading reply", idn.trim())),
        Ok(idn) if !idn.trim().is_empty() => idn_record(&idn),
        Ok(_) => error_record("empty *IDN? reply"),
        Err(why) => error_record(why),
    }
}

/// A serial instrument's probe is the hunter's, at the port's declared or
/// cached settings, asked once — never the ladder. The record carries the
/// hunter's own parse of the identity, the one its row was published from, so
/// the heartbeat compares like with like.
fn probe_serial(path: &str) -> Value {
    let Some(finding) = crate::serial_hunter::hunt_port(path) else {
        return error_record(format!("{path} is not a port on this machine now"));
    };
    match finding.idn {
        Some(idn) if !idn.raw.trim().is_empty() => json!({
            "manufacturer": idn.manufacturer,
            "model": idn.model,
            "serial": idn.serial,
            "firmware": idn.firmware,
            "raw_idn": idn.raw,
        }),
        _ => error_record(finding.evidence),
    }
}

/// Run one SCPI command. A query (anything with `?`) returns its reply; a
/// set returns `""`. `Err` is a failure, never a reading.
///
/// The reply timeout follows the question ([`Settings::write_timeout_for`]),
/// and the whole exchange is held to that plus `write_deadline_slack`.
pub fn write(resource: &str, command: &str, s: &Settings) -> Result<String, String> {
    write_bytes(resource, command, s).map(|raw| vxi11::decode_reply(&raw))
}

/// [`write`], with the reply's bytes exactly as sent: a definite-length block
/// (`#<d><len><bytes>`, a screen image or a binary trace) whole, header
/// included; any other reply its first line. The timeout is INACTIVITY, not
/// size: every chunk that arrives restarts it, so a big answer still flowing is
/// never cut off, and one that stops flowing is an `Err`.
pub fn write_bytes(resource: &str, command: &str, s: &Settings) -> Result<Vec<u8>, String> {
    write_bytes_within(resource, command, s.write_timeout_for(command), s)
}

/// [`write_bytes`] with the reply timeout given rather than looked up — the
/// error-queue drain asks with a short one of its own.
pub fn write_bytes_within(resource: &str, command: &str, io_timeout: Duration, s: &Settings) -> Result<Vec<u8>, String> {
    if !crate::trace::on() {
        return write_bytes_untraced(resource, command, io_timeout, s);
    }
    let parsed = parse_resource(resource);
    let started = Instant::now();
    crate::trace::step("exchange", || {
        let mut doc = json!({"resource": resource, "command": command, "wire": crate::trace::show(format!("{command}\n").as_bytes()),
            "terminator": "\\n", "want_reply": s.wants_reply(command), "io_timeout_ms": io_timeout.as_millis() as u64,
            "deadline_ms": (io_timeout + s.write_deadline_slack).as_millis() as u64, "link": link_key(resource)});
        match &parsed {
            Resource::Vxi11 { host, device, .. } => {
                doc["transport"] = "vxi11".into();
                doc["gateway"] = host.as_str().into();
                doc["device"] = device.as_str().into();
                if let Some(addr) = gpib_address(device) { doc["gpib_address"] = addr; }
            }
            Resource::Socket { host, port } => { doc["transport"] = "socket".into(); doc["host"] = host.as_str().into(); doc["port"] = (*port).into(); }
            Resource::Serial { path } => { doc["transport"] = "serial".into(); doc["path"] = path.as_str().into(); }
            Resource::Usb { .. } => { doc["transport"] = "usbtmc".into(); }
            Resource::Unsupported { reason } => { doc["transport"] = "unsupported".into(); doc["why"] = reason.as_str().into(); }
        }
        doc
    });
    let out = write_bytes_untraced(resource, command, io_timeout, s);
    crate::trace::step("exchange_end", || match &out {
        Ok(raw) => json!({"command": command, "ok": true, "ms": crate::trace::ms_since(started), "bytes": raw.len(), "raw": crate::trace::show(raw)}),
        Err(why) => json!({"command": command, "ok": false, "ms": crate::trace::ms_since(started), "error": why}),
    });
    out
}

/// `gpib7,5` → {board 7, primary 5}; `gpib7,30,2` adds the secondary — the
/// address a GPIB unit answers behind its gateway, for the trace.
fn gpib_address(device: &str) -> Option<Value> {
    let rest = device.to_ascii_lowercase();
    let rest = rest.strip_prefix("gpib")?;
    let mut n = rest.split(',').map(|p| p.trim().parse::<u32>().ok());
    let board = n.next()??;
    let primary = n.next()??;
    let secondary = n.next().flatten();
    Some(json!({"board": board, "primary": primary, "secondary": secondary}))
}

fn write_bytes_untraced(resource: &str, command: &str, io_timeout: Duration, s: &Settings) -> Result<Vec<u8>, String> {
    let want_reply = s.wants_reply(command);
    let deadline = Instant::now() + io_timeout + s.write_deadline_slack;
    match parse_resource(resource) {
        Resource::Vxi11 { host, device, explicit_device: _ } => {
            let x = vxi11::Exchange {
                host: &host,
                device: &device,
                command,
                want_reply,
                io_timeout,
                deadline,
                // EVERY failed exchange is cleared, behind a gateway too: GPIB's
                // "forget what you were saying". Not clearing left a timed-out
                // answer in a 66104A's buffer for the next query to read
                // (2026-11-04: *IDN? answered "+16", a reading "6 answers to 1").
                clear_on_failure: true,
            };
            match vxi11::exchange_bytes(&x, s) {
                // A LOCK LEFT BY THE LAST FAILURE is not this command's fault.
                // The gateway holds an abandoned link's lock after a timeout
                // and refuses what follows (`write error 11`, several in a
                // row); its expiry page frees it, and the command is asked
                // once more, on a fresh clock. A second failure is the answer.
                Err(why) if why.suggests_stuck_lock() => {
                    apk_plugin_runner::elog!(warn, "      🔓 [VISA] {host}: {why} — expiring the gateway's locks and asking once more");
                    crate::trace::step("expire_locks", || json!({"gateway": host, "after": why.to_string(),
                        "page": s.gateway_expire_page, "why": "a lock left by the last failure looks like this; the gateway's expiry page frees it and the command is asked once more"}));
                    expire_gateway_locks(&host, s);
                    let deadline = Instant::now() + io_timeout + s.write_deadline_slack;
                    vxi11::exchange_bytes(&vxi11::Exchange { deadline, ..x }, s)
                }
                other => other,
            }
            .map_err(|e| e.to_string())
        }
        Resource::Socket { host, port } => socket_exchange_bytes(&host, port, command, want_reply, io_timeout, deadline, s),
        Resource::Serial { path } => serial_exchange(&path, command, want_reply, io_timeout, deadline),
        Resource::Usb { resource } => crate::usbtmc::exchange(&resource, command, want_reply, io_timeout),
        Resource::Unsupported { reason } => Err(reason),
    }
}

/// Raw SCPI over TCP: connect, send `command\n`, and for a query read to the
/// first newline. Every step inside `deadline`; the read inside `io_timeout`
/// as well, and sliced by `stop_poll` so a process stop is noticed.
pub fn socket_exchange(
    host: &str,
    port: u16,
    command: &str,
    want_reply: bool,
    io_timeout: Duration,
    deadline: Instant,
    s: &Settings,
) -> Result<String, String> {
    socket_exchange_bytes(host, port, command, want_reply, io_timeout, deadline, s).map(|raw| vxi11::decode_reply(&raw))
}

/// A reply read to its end is whole: a definite-length block or a HOYI frame
/// when all of its declared bytes are in (its payload may hold any byte, `\n`
/// included), and anything else at its first newline. `#0` is the
/// indefinite-length block, which ends at a newline like text.
pub fn reply_complete(buf: &[u8]) -> bool {
    match frame_len(buf) {
        Some(total) => buf.len() >= total,
        None => buf.contains(&b'\n'),
    }
}

/// The whole length of the self-delimiting binary reply `buf` starts — an
/// IEEE 488.2 definite-length block or a HOYI frame — `usize::MAX` while its
/// header is still arriving, `None` when it is neither.
pub fn frame_len(buf: &[u8]) -> Option<usize> {
    block_len(buf).or_else(|| hoyi_len(buf))
}

/// The N9340B debug channel's frame (`:DEBug:REMote …`, undocumented; read out
/// of the vendor PC software, `SCPI.DefSCPI` / `FILESCPI`). Wire constants:
///
/// ```text
///  0..4   b"HOYI"          magic
///  4      function code    1 STATE · 2 PTRACe · 3 TRACe<n> · 5 markers
///  5      status code      '0' (48) is success on the file commands
///  6..8   data length      u16 LE — the bytes from offset 29 on
///  8      frame state      0/2 more to come (send NEXT) · 1/3 last
///  9..13  frame counter    u32 LE
///  29..   data
///  last   b"\n"
/// ```
///
/// So the whole frame is `29 + length + 1` bytes — a trace is 29 + 6464 + 1 =
/// 6494 (10 bytes of trace header, then 461 × {f64 Hz, f32 amplitude, u16 y}).
/// The `\n` cannot end it: the data is binary and holds 0x0A freely.
pub fn hoyi_len(buf: &[u8]) -> Option<usize> {
    const MAGIC: &[u8; 4] = b"HOYI";
    const LEN_AT: usize = 6;
    const DATA_AT: usize = 29;
    if buf.len() < MAGIC.len() {
        return MAGIC.starts_with(buf).then_some(usize::MAX).filter(|_| !buf.is_empty());
    }
    if &buf[..MAGIC.len()] != MAGIC {
        return None;
    }
    let Some(len) = buf.get(LEN_AT..LEN_AT + 2) else { return Some(usize::MAX) };
    Some(DATA_AT + u16::from_le_bytes([len[0], len[1]]) as usize + 1)
}

/// The whole length (header included) of the definite-length block `buf`
/// starts, `usize::MAX` while its header is still arriving, `None` when `buf`
/// is not one.
pub fn block_len(buf: &[u8]) -> Option<usize> {
    if buf.first() != Some(&b'#') {
        return None;
    }
    let Some(&d) = buf.get(1) else { return Some(usize::MAX) };
    let digits = (d as char).to_digit(10)? as usize;
    if digits == 0 {
        return None;
    }
    let Some(len) = buf.get(2..2 + digits) else { return Some(usize::MAX) };
    let len: usize = std::str::from_utf8(len).ok()?.parse().ok()?;
    Some(2 + digits + len)
}

/// The reply, cut to what it is: a block or frame to its declared end, text to
/// its first line.
pub fn reply_bytes(mut buf: Vec<u8>) -> Vec<u8> {
    match frame_len(&buf) {
        Some(total) if total <= buf.len() => { buf.truncate(total); buf }
        _ => buf.split(|b| *b == b'\n').next().unwrap_or_default().to_vec(),
    }
}

fn socket_exchange_bytes(
    host: &str,
    port: u16,
    command: &str,
    want_reply: bool,
    io_timeout: Duration,
    deadline: Instant,
    s: &Settings,
) -> Result<Vec<u8>, String> {
    let Some(_counted) = vxi11::InFlight::enter() else { return Err(Vxi11Error::Stopped.to_string()) };
    // ONE EXCHANGE IN FLIGHT PER BOX, whoever asks (the golden rule): a socket
    // exchange takes its host's turn as a VXI-11 one does — the box's output
    // queue is one queue, whichever port reads it. Not strapped: the 250 ms
    // pacing is the VXI-11 gateways'.
    let unstrapped = vxi11::Strap { gap: Duration::ZERO, backoff: Duration::ZERO, backoff_max: Duration::ZERO };
    let _turn = vxi11::HostTurn::take_strapped(host, deadline, unstrapped).map_err(|e| e.to_string())?;
    let addr = std::net::ToSocketAddrs::to_socket_addrs(&(host, port))
        .ok()
        .and_then(|mut a| a.next())
        .ok_or_else(|| format!("{host}: no address"))?;
    let wait = s.connect_timeout.min(vxi11::remaining(deadline));
    if wait.is_zero() {
        return Err(Vxi11Error::TimedOut.to_string());
    }
    let asked = Instant::now();
    let stream = TcpStream::connect_timeout(&addr, wait).map_err(|e| e.to_string());
    crate::trace::step("connect", || json!({"addr": addr.to_string(), "transport": "socket", "wait_ms": wait.as_millis() as u64,
        "ms": crate::trace::ms_since(asked), "ok": stream.is_ok(), "error": stream.as_ref().err()}));
    let mut stream = stream?;
    let _ = stream.set_nodelay(true);
    // FLUSH PENDING INPUT BEFORE WRITING. An answer that came after an earlier
    // exchange gave up is still in the instrument's output queue, and a raw
    // socket has no device clear: read away whatever is already waiting, so
    // this question's read starts at this question's answer (ROAD-3610).
    let stale = flush_pending(&mut stream, s.socket_flush.min(vxi11::remaining(deadline)));
    crate::trace::step("flush", || json!({"quiet_ms": s.socket_flush.as_millis() as u64, "stale_bytes": stale.len(),
        "stale": crate::trace::show(&stale), "why": "a late answer from an earlier exchange is read away before this question"}));
    if !stale.is_empty() {
        eprintln!(
            "      ⇄ [VISA] {host}:{port}: flushed a late answer before {command:?}: {:?}",
            vxi11::decode_reply(&stale)
        );
    }
    let _ = stream.set_write_timeout(Some(vxi11::remaining(deadline).max(Duration::from_millis(1))));
    let wire = format!("{command}\n");
    let wrote = stream.write_all(wire.as_bytes()).map_err(|e| e.to_string());
    crate::trace::step("socket_write", || json!({"bytes": wire.len(), "wire": crate::trace::show(wire.as_bytes()),
        "terminator": "\\n", "ok": wrote.is_ok(), "error": wrote.as_ref().err()}));
    wrote?;
    if !want_reply {
        return Ok(Vec::new());
    }
    let asked = Instant::now();
    let mut until = (asked + io_timeout).min(deadline);
    let mut in_grace = false;
    let mut reply = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if vxi11::stopping() {
            return Err(Vxi11Error::Stopped.to_string());
        }
        let mut left = vxi11::remaining(until);
        if left.is_zero() && !in_grace {
            // READ TO THE TERMINATOR BEFORE GIVING UP. Hanging up now leaves a
            // slow answer in the queue for the next connection to read as its
            // own; a little longer reading takes it here, where it belongs.
            in_grace = true;
            crate::trace::step("grace", || json!({"after_ms": crate::trace::ms_since(asked), "grace_ms": s.late_answer_grace.as_millis() as u64,
                "bytes_so_far": reply.len(), "why": "past its timeout: read a little longer for the terminator rather than leave the answer for the next question"}));
            until = (Instant::now() + s.late_answer_grace).min(deadline);
            left = vxi11::remaining(until);
        }
        if left.is_zero() {
            crate::trace::step("socket_read", || json!({"ok": false, "error": "timed out", "after_ms": crate::trace::ms_since(asked),
                "bytes_so_far": reply.len(), "partial": crate::trace::show(&reply)}));
            // GIVING UP CLEARS THE UNIT when its model declares a LAN control
            // connection (ROAD-3673): DCL there empties its output queue, so an
            // answer later than the grace is never read by the next question.
            // A unit without one keeps the grace and the next one's flush.
            if let Some(control) = socket_control_port(host, port) {
                socket_device_clear(host, control, s);
            }
            return Err(Vxi11Error::TimedOut.to_string());
        }
        let _ = stream.set_read_timeout(Some(left.min(s.stop_poll)));
        match stream.read(&mut chunk) {
            Ok(0) => {
                crate::trace::step("socket_read", || json!({"closed": true, "after_ms": crate::trace::ms_since(asked), "bytes_so_far": reply.len()}));
                break;
            }
            Ok(n) => {
                reply.extend_from_slice(&chunk[..n]);
                let whole = reply_complete(&reply);
                crate::trace::step("socket_read", || json!({"ok": true, "bytes": n, "raw": crate::trace::show(&chunk[..n]),
                    "after_ms": crate::trace::ms_since(asked), "complete": whole}));
                if whole {
                    break;
                }
                // Still arriving: the timeout is inactivity, not size.
                until = Instant::now() + if in_grace { s.late_answer_grace } else { io_timeout };
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    if in_grace {
        apk_plugin_runner::elog!(
            warn,
            "      🐢 [VISA] {host}:{port}: {command:?} answered {} ms after it was asked — past its {} ms timeout, read in the grace",
            asked.elapsed().as_millis(),
            io_timeout.as_millis()
        );
    }
    // An answered exchange is the evidence this agent is serving (ROAD-3478).
    apk_plugin_runner::loopback::packet_received();
    Ok(reply_bytes(reply))
}

/// The LAN control port of the unit at each raw-socket link, from its
/// model's `lan_control_port` in knownDevices.json once it has identified
/// (ROAD-3673). Keyed by [`link_key`]; a link absent here has none.
fn socket_controls() -> &'static std::sync::Mutex<std::collections::HashMap<String, u16>> {
    static CONTROLS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, u16>>> = std::sync::OnceLock::new();
    CONTROLS.get_or_init(Default::default)
}

/// `model` identified at `resource`: a raw-socket resource whose model
/// declares a LAN control port gets it remembered, so a query there that
/// gives up sends DCL to it. Any other resource or model: nothing.
pub fn learn_model(resource: &str, model: &str) {
    if matches!(parse_resource(resource), Resource::Socket { .. }) {
        learn_control_port(resource, crate::known_devices::lan_control_port(model));
    }
}

/// Remember (or, with `None`, forget) the control port of the unit at `resource`.
pub fn learn_control_port(resource: &str, control: Option<u16>) {
    let key = link_key(resource);
    let mut map = socket_controls().lock().unwrap_or_else(|e| e.into_inner());
    match control {
        Some(port) => { map.insert(key, port); }
        None => { map.remove(&key); }
    }
}

fn socket_control_port(host: &str, port: u16) -> Option<u16> {
    let key = format!("socket:{}:{port}", host.to_ascii_lowercase());
    socket_controls().lock().unwrap_or_else(|e| e.into_inner()).get(&key).copied()
}

/// DEVICE CLEAR over a Keysight LAN unit's control connection: connect to
/// `control`, send `DCL\n`, and read for the `DCL` it says back when the clear
/// is done — one round trip inside `destroy_timeout`, the budget every other
/// clear has. Said in the log and the trace; a clear that fails is reported,
/// never the exchange's error (that is the timeout it is cleaning up after).
fn socket_device_clear(host: &str, control: u16, s: &Settings) -> bool {
    let started = Instant::now();
    let outcome = (|| -> Result<String, String> {
        let addr = std::net::ToSocketAddrs::to_socket_addrs(&(host, control))
            .ok()
            .and_then(|mut a| a.next())
            .ok_or_else(|| format!("{host}: no address"))?;
        let mut c = TcpStream::connect_timeout(&addr, s.connect_timeout.min(s.destroy_timeout)).map_err(|e| e.to_string())?;
        let _ = c.set_nodelay(true);
        let _ = c.set_write_timeout(Some(s.destroy_timeout));
        c.write_all(b"DCL\n").map_err(|e| e.to_string())?;
        let until = started + s.destroy_timeout;
        let mut said = Vec::new();
        let mut chunk = [0u8; 64];
        while !said.contains(&b'\n') {
            let left = vxi11::remaining(until);
            if left.is_zero() {
                return Err(format!("no DCL back in {} ms (said {:?})", s.destroy_timeout.as_millis(), String::from_utf8_lossy(&said)));
            }
            let _ = c.set_read_timeout(Some(left.min(s.stop_poll)));
            match c.read(&mut chunk) {
                Ok(0) => return Err("closed before saying DCL".into()),
                Ok(n) => said.extend_from_slice(&chunk[..n]),
                Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        Ok(String::from_utf8_lossy(&said).trim().to_string())
    })();
    let ok = matches!(&outcome, Ok(said) if said.eq_ignore_ascii_case("DCL"));
    crate::trace::step("dcl", || json!({"control": format!("{host}:{control}"), "ms": crate::trace::ms_since(started), "ok": ok,
        "said": outcome.as_ref().ok(), "error": outcome.as_ref().err(),
        "why": "the query gave up: DCL on the model's LAN control connection empties the unit's output queue, so its late answer is not read by the next question"}));
    match &outcome {
        Ok(_) if ok => eprintln!("      🧽 [VISA] {host}:{control}: DCL on the control connection after a socket query gave up"),
        Ok(said) => apk_plugin_runner::elog!(warn, "      ⚠️ [VISA] {host}:{control}: DCL sent, the unit said {said:?} rather than DCL"),
        Err(e) => apk_plugin_runner::elog!(warn, "      ⚠️ [VISA] {host}:{control}: DCL on the control connection failed — {e}"),
    }
    ok
}

/// Read and return whatever is already waiting on a fresh socket, until it
/// has been quiet for `quiet` (nothing at all is the usual case: one short wait).
fn flush_pending(stream: &mut TcpStream, quiet: Duration) -> Vec<u8> {
    let mut stale = Vec::new();
    if quiet.is_zero() {
        return stale;
    }
    let mut chunk = [0u8; 4096];
    let _ = stream.set_read_timeout(Some(quiet));
    while let Ok(n) = stream.read(&mut chunk) {
        if n == 0 {
            break;
        }
        stale.extend_from_slice(&chunk[..n]);
    }
    stale
}

/// SCPI over a serial port, at the settings the hunter declared or
/// negotiated for it — and refused, not guessed, when there are none.
fn serial_exchange(path: &str, command: &str, want_reply: bool, io_timeout: Duration, deadline: Instant) -> Result<Vec<u8>, String> {
    use crate::serial_hunter;
    let Some(_counted) = vxi11::InFlight::enter() else { return Err(Vxi11Error::Stopped.to_string()) };
    let settings = serial_hunter::cached_settings_for_path(path).ok_or_else(|| {
        format!("{path}: no declared or negotiated line settings — Refresh it (or declare APK_SERIAL_SETTINGS) first")
    })?;
    // ONE HOLDER PER PORT in this process (ROAD-3712): the hunter's probe of
    // this port waits for this exchange, and this exchange for it.
    let _hold = serial_hunter::hold_port(path, vxi11::remaining(deadline)).ok_or_else(|| {
        format!("{path}: this plugin is still on the port (a scan probe or an earlier exchange) — not opened beside it")
    })?;
    let mut until = (Instant::now() + io_timeout).min(deadline);
    let asked = Instant::now();
    let port = serial_hunter::open_port(path, settings, vxi11::remaining(until).max(Duration::from_millis(1)));
    crate::trace::step("serial_open", || json!({"path": path, "line": serde_json::to_value(settings).unwrap_or(Value::Null),
        "ms": crate::trace::ms_since(asked), "ok": port.is_ok(), "error": port.as_ref().err()}));
    let mut port = port?;
    let _ = port.clear(serialport::ClearBuffer::All);
    crate::trace::step("serial_flush", || json!({"why": "input and output buffers cleared before writing"}));
    let wire = format!("{command}\n");
    let wrote = port.write_all(wire.as_bytes()).map_err(|e| format!("{path}: {e}"));
    crate::trace::step("serial_write", || json!({"bytes": wire.len(), "wire": crate::trace::show(wire.as_bytes()),
        "terminator": "\\n", "ok": wrote.is_ok(), "error": wrote.as_ref().err()}));
    wrote?;
    let _ = port.flush();
    let asked = Instant::now();
    if !want_reply {
        return Ok(Vec::new());
    }
    let mut reply = Vec::new();
    let mut chunk = [0u8; 512];
    while !reply_complete(&reply) {
        let left = vxi11::remaining(until);
        if left.is_zero() {
            crate::trace::step("serial_read", || json!({"ok": false, "error": "timed out", "after_ms": crate::trace::ms_since(asked),
                "bytes_so_far": reply.len(), "partial": crate::trace::show(&reply)}));
            return Err(Vxi11Error::TimedOut.to_string());
        }
        let _ = port.set_timeout(left);
        match port.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                reply.extend_from_slice(&chunk[..n]);
                crate::trace::step("serial_read", || json!({"ok": true, "bytes": n, "raw": crate::trace::show(&chunk[..n]),
                    "after_ms": crate::trace::ms_since(asked), "complete": reply_complete(&reply)}));
                // Still arriving: the timeout is inactivity, not size.
                until = Instant::now() + io_timeout;
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => {
                crate::trace::step("serial_read", || json!({"ok": false, "error": "timed out", "after_ms": crate::trace::ms_since(asked),
                    "bytes_so_far": reply.len(), "partial": crate::trace::show(&reply)}));
                return Err(Vxi11Error::TimedOut.to_string());
            }
            Err(e) => return Err(format!("{path}: {e}")),
        }
    }
    // An answered exchange is the evidence this agent is serving (ROAD-3478).
    apk_plugin_runner::loopback::packet_received();
    Ok(reply_bytes(reply))
}

/// Ask a LAN/GPIB gateway to expire its VXI-11 locks (its `toexpire` page).
/// Best effort; nothing is read from the answer.
pub fn expire_gateway_locks(host: &str, s: &Settings) {
    let _ = crate::scanner::http_get(host, &s.gateway_expire_page, s.gateway_expire_timeout);
}

/// Pop the instrument's error queue: every entry it holds, oldest first, up
/// to `error_drain_max`. `Ok(vec![])` is an empty queue — the instrument
/// answered and has nothing to say. `Err` is the first question going
/// unanswered too, which is the instrument (or its link) not answering at all.
///
/// WHY THIS EXISTS. A query the instrument does not accept is, on most SCPI
/// boxes, not answered with an error — it is not answered. The refusal goes
/// into the error queue (`-113,"Undefined header"`) and the link just times
/// out, so "timed out" was the only thing anyone saw, row after row, with the
/// reason sitting one question away.
pub fn read_error_queue(resource: &str, s: &Settings) -> Result<Vec<String>, String> {
    let mut errors = Vec::new();
    for n in 0..s.error_drain_max {
        crate::trace::step("error_query", || json!({"query": s.error_query, "n": n + 1, "of_at_most": s.error_drain_max,
            "timeout_ms": s.error_query_timeout.as_millis() as u64}));
        let reply = match write_bytes_within(resource, &s.error_query, s.error_query_timeout, s) {
            Ok(raw) => vxi11::decode_reply(&raw).trim().to_string(),
            Err(why) if errors.is_empty() => {
                crate::trace::step("error_answer", || json!({"query": s.error_query, "ok": false, "error": why}));
                return Err(why);
            }
            // Part of the queue is already in hand; say that much.
            Err(_) => break,
        };
        crate::trace::step("error_answer", || json!({"query": s.error_query, "ok": true, "answer": reply,
            "code": crate::pyvisa_wrapper::error_code(&reply)}));
        match crate::pyvisa_wrapper::error_code(&reply) {
            Some(0) => break,
            Some(_) => errors.push(reply),
            // Not an error-queue reply (a stale answer to the command that
            // failed, arriving late): kept as evidence, and the drain ends.
            None => {
                errors.push(reply);
                break;
            }
        }
    }
    Ok(errors)
}

#[cfg(test)]
mod tests;
