// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! A VXI-11 client: ONC-RPC over TCP to an instrument's (or a LAN/GPIB
//! gateway's) DEVICE_CORE channel, and the portmapper lookup in front of it.
//!
//! WHY OUR OWN AND NOT A LIBRARY'S. This is the Rust form of the client that
//! used to be a `python3 -c` program (`VXI11_CLIENT_PY`), written because
//! pyvisa-py left links open on the bench's E5810. Measured there: after a read
//! times out, the gateway's LATE reply lands just as the client sends
//! DESTROY_LINK; pyvisa-py does not match replies to requests ("wrong xid in
//! reply 2 instead of 4"), the close fails, and the link stays OPEN on the
//! gateway for its 7200 s LAN keepalive. The status page listed them, and a
//! handful jammed the bus. So this client keeps four rules, and every one of
//! them is a failure that happened:
//!
//!   1. EVERY REPLY IS MATCHED TO ITS REQUEST by xid; a late reply to an
//!      earlier call is read and skipped, never taken as this call's answer.
//!   2. THE GATEWAY GIVES UP FIRST. The io_timeout sent with each call is
//!      shorter than this socket's own wait (`gateway_margin`), so the gateway
//!      answers "timed out" on a socket that is still open for the teardown.
//!   3. DESTROY_LINK ON EVERY PATH OUT — an error, a timeout, a process stop.
//!   4. A DEADLINE, NOT A KILL. Every socket operation is bounded by the
//!      caller's deadline, so an exchange ENDS BY CLOSING its link. The Python
//!      child used to be SIGTERMed and then SIGKILLed at a ceiling; a child
//!      killed mid-link left a session orphaned on the gateway.
//!
//! The wire constants below are the protocol (VXI-11 rev 1.0, RFC 5531, RFC
//! 1833) and are not tunable. Everything that IS — timeouts, ports, sizes —
//! arrives in [`crate::settings::Settings`].

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::settings::Settings;
use crate::trace;

// ── wire constants: ONC-RPC (RFC 5531) ─────────────────────────────────────
const RPC_VERSION: u32 = 2;
const MSG_CALL: u32 = 0;
const MSG_REPLY: u32 = 1;
const MSG_ACCEPTED: u32 = 0;
const ACCEPT_SUCCESS: u32 = 0;
const AUTH_NONE: u32 = 0;
/// Record marking (RFC 5531 §11): the top bit of a fragment header says
/// "last fragment"; the other 31 are its length.
const LAST_FRAGMENT: u32 = 0x8000_0000;
const FRAGMENT_LENGTH: u32 = 0x7FFF_FFFF;
/// An RPC reply's header ahead of the results: xid, direction, reply_stat,
/// verifier flavor + length, accept_stat — plus the verifier body, which RFC
/// 5531 caps at 400 bytes. The most a reply may exceed its payload by.
const REPLY_OVERHEAD: usize = 6 * 4 + 400;

// ── wire constants: portmapper (RFC 1833) ──────────────────────────────────
const PMAP_PROG: u32 = 100_000;
const PMAP_VERS: u32 = 2;
const PMAPPROC_GETPORT: u32 = 3;
const IPPROTO_TCP: u32 = 6;

// ── wire constants: VXI-11 DEVICE_CORE ─────────────────────────────────────
const DEVICE_CORE: u32 = 395_183;
const DEVICE_CORE_VERSION: u32 = 1;
const CREATE_LINK: u32 = 10;
const DEVICE_WRITE: u32 = 11;
const DEVICE_READ: u32 = 12;
const DEVICE_CLEAR: u32 = 15;
const DESTROY_LINK: u32 = 23;
// DEVICE_ASYNC, the abort channel (VXI-11 B.5): its own TCP port, named by
// create_link, so an abort is heard while the core channel is busy.
const DEVICE_ASYNC: u32 = 395_184;
const DEVICE_ASYNC_VERSION: u32 = 1;
const DEVICE_ABORT: u32 = 1;
/// device_write flag: this chunk ends the message (assert EOI).
const FLAG_END: u32 = 0x08;
/// device_read reason bits: the termination character, and END (EOI).
const REASON_CHR: u32 = 0x02;
const REASON_END: u32 = 0x04;
/// device_read termChar. Sent as the Python client sent it — without the
/// termchrset flag, so it is ignored and END is what ends a reply.
const TERM_CHAR_LF: u32 = b'\n' as u32;

/// VXI-11 Device_ErrorCode values this crate reads meaning into.
pub mod error_code {
    /// create_link: the device is not accessible — on the E5810 the symptom
    /// of a stuck lock ("error creating link: 3" in pyvisa's words).
    pub const DEVICE_NOT_ACCESSIBLE: i32 = 3;
    /// The gateway's own io_timeout expired — it gave up first, as intended.
    pub const IO_TIMEOUT: i32 = 15;
    /// Device locked by another link. After an exchange times out, the E5810
    /// keeps the abandoned link's lock for a while and refuses the next
    /// several commands with this — `write error 11`, in a run of them.
    pub const DEVICE_LOCKED: i32 = 11;
    /// An I/O error on the instrument's bus (VI_ERROR_IO).
    pub const IO_ERROR: i32 = 17;
}

// ── process stop ───────────────────────────────────────────────────────────
//
// What SIGTERM to the Python child used to be for. The process is asked to
// stop (`request_stop`, from `apk-visa`'s `close_links`, the runner's stop
// drain); every exchange in flight notices within `stop_poll`, abandons its
// current call and goes to DESTROY_LINK; the drain waits for `in_flight()`
// to reach zero before the exit. A new exchange refuses to start once stopping.

static STOPPING: AtomicBool = AtomicBool::new(false);
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

/// Ask every exchange in flight to wind down, and refuse new ones.
pub fn request_stop() {
    STOPPING.store(true, Ordering::SeqCst);
}

pub fn stopping() -> bool {
    STOPPING.load(Ordering::SeqCst)
}

/// Exchanges still holding a link (or a socket) open.
pub fn in_flight() -> usize {
    IN_FLIGHT.load(Ordering::SeqCst)
}

/// Counts one exchange in flight for as long as it lives.
pub struct InFlight(());

impl InFlight {
    /// `None` once the process is stopping: nothing new may open a link.
    pub fn enter() -> Option<InFlight> {
        IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
        if stopping() {
            IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        Some(InFlight(()))
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
    }
}

// ── errors ─────────────────────────────────────────────────────────────────

// ── one exchange per gateway at a time ─────────────────────────────────────
//
// THE GOLDEN RULE OF GPIB (owner, 2026-11-04): one exchange in flight per
// instrument. The write daemon already ran one job per link, but the scan's
// and the heartbeat's *IDN? probes came in beside it on the same gateway —
// and each read the other's answer: the 66104A at gpib7,30,6 answered *IDN?
// with "+16" and was published as an unknown. Every VXI-11 exchange now takes
// its HOST's turn here, whoever asks, for as long as its link is open.

/// One host's pacing: held right now, not before `free_at`, failures in a row.
#[derive(Default)]
struct Pace {
    held: bool,
    free_at: Option<Instant>,
    failures: u32,
}

fn turns() -> &'static (Mutex<HashMap<String, Pace>>, Condvar) {
    static TURNS: OnceLock<(Mutex<HashMap<String, Pace>>, Condvar)> = OnceLock::new();
    TURNS.get_or_init(|| (Mutex::new(HashMap::new()), Condvar::new()))
}

/// The strap (config.ini `host_min_gap_ms`, `host_backoff_ms`,
/// `host_backoff_max_ms`): quiet time after each exchange, longer after a failure.
#[derive(Clone, Copy, Debug)]
pub struct Strap {
    pub gap: Duration,
    pub backoff: Duration,
    pub backoff_max: Duration,
}

impl Strap {
    pub fn of(s: &Settings) -> Strap {
        Strap { gap: s.host_min_gap, backoff: s.host_backoff, backoff_max: s.host_backoff_max }
    }

    /// Quiet time owed after an exchange that ended this way.
    fn quiet(&self, failures: u32) -> Duration {
        if failures == 0 {
            return self.gap;
        }
        let doubled = self.backoff.saturating_mul(1u32 << failures.saturating_sub(1).min(16));
        doubled.min(self.backoff_max).max(self.gap)
    }
}

/// This host's turn, held until dropped. Say how it went with [`HostTurn::failed`]
/// (the GATEWAY failed: every address on it waits the backoff) or
/// [`HostTurn::address_failed`] (ONE ADDRESS failed: only it waits the
/// backoff, the gateway's other addresses keep the gap); a turn dropped
/// without either counts as a success.
///
/// ONE HUNG ADDRESS NEVER DARKENS ITS GATEWAY (ROAD-3723). The backoff used to
/// be the host's alone, so the 66000A at gpib7,30 timing out again and again
/// pushed the whole E5810 into a quiet time doubling to 60 s — and the scopes
/// at gpib7,6 and gpib7,16, asked meanwhile with ordinary deadlines, gave up
/// in the queue without ever being sent. The turn is still ONE PER GATEWAY
/// (the GPIB bus behind it is one bus); the backoff is per address.
pub struct HostTurn {
    key: String,
    address: Option<String>,
    strap: Strap,
    failed: Option<Blame>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Blame {
    Gateway,
    Address,
}

fn address_key(host: &str, device: &str) -> String {
    format!("{}/{}", host.to_ascii_lowercase(), device.to_ascii_lowercase())
}

impl HostTurn {
    /// Wait for `host` to be free AND past its quiet time — never past
    /// `deadline` (TimedOut), never once the process is stopping (Stopped).
    pub fn take(host: &str, deadline: Instant) -> Result<HostTurn, Vxi11Error> {
        HostTurn::take_strapped(host, deadline, Strap::of(crate::settings::settings()))
    }

    pub fn take_strapped(host: &str, deadline: Instant, strap: Strap) -> Result<HostTurn, Vxi11Error> {
        HostTurn::take_for(host, None, deadline, strap)
    }

    /// [`HostTurn::take_strapped`] for one `device` on `host`: it waits for the
    /// gateway AND for that address's own quiet time (its backoff after its
    /// own failures). An address still quiet past the deadline gives up at
    /// once, without holding anyone else up.
    pub fn take_for(host: &str, device: Option<&str>, deadline: Instant, strap: Strap) -> Result<HostTurn, Vxi11Error> {
        let key = host.to_ascii_lowercase();
        let address = device.map(|d| address_key(host, d));
        let (lock, cvar) = turns();
        let mut map = lock.lock().unwrap();
        loop {
            let now = Instant::now();
            let own_quiet = address
                .as_ref()
                .and_then(|a| map.get(a))
                .and_then(|p| p.free_at)
                .filter(|t| *t > now);
            let pace = map.entry(key.clone()).or_default();
            let quiet_until = pace.free_at.filter(|t| *t > now).max(own_quiet);
            if !pace.held && quiet_until.is_none() {
                pace.held = true;
                return Ok(HostTurn { key, address, strap, failed: None });
            }
            if stopping() {
                return Err(Vxi11Error::Stopped);
            }
            // A host (or address) still quiet past the deadline is not worth waiting for.
            if quiet_until.is_some_and(|t| t >= deadline) {
                // Quiet because the GATEWAY failed (its backoff, not this
                // address's): the gateway is to blame for this one too.
                if pace.failures > 0 && pace.free_at.filter(|t| *t > now) == quiet_until {
                    blame_gateway(host);
                }
                return Err(Vxi11Error::TimedOut);
            }
            let left = remaining(deadline);
            if left.is_zero() {
                return Err(Vxi11Error::TimedOut);
            }
            let nap = quiet_until.map(|t| t - now).unwrap_or(left).min(left).min(Duration::from_millis(100));
            map = cvar.wait_timeout(map, nap).unwrap().0;
        }
    }

    /// The GATEWAY failed on this turn (no connection, no link, links closed):
    /// the host gets the backoff, not the gap.
    pub fn failed(&mut self) {
        self.failed = Some(Blame::Gateway);
    }

    /// This turn's ADDRESS failed (its link was made, then it went quiet):
    /// that address gets the backoff; the gateway only the gap. A turn taken
    /// without a device blames the gateway.
    pub fn address_failed(&mut self) {
        self.failed = Some(if self.address.is_some() { Blame::Address } else { Blame::Gateway });
    }
}

impl Drop for HostTurn {
    fn drop(&mut self) {
        let (lock, cvar) = turns();
        let mut map = lock.lock().unwrap();
        let now = Instant::now();
        let host_failed = self.failed == Some(Blame::Gateway);
        let pace = map.entry(self.key.clone()).or_default();
        pace.held = false;
        pace.failures = if host_failed { pace.failures.saturating_add(1) } else { 0 };
        let quiet = self.strap.quiet(pace.failures);
        if pace.failures > 0 && pace.failures <= 8 {
            println!("      🪢 [VISA] {}: failed {} in a row — left alone {} ms", self.key, pace.failures, quiet.as_millis());
        }
        pace.free_at = Some(now + quiet);
        if let Some(address) = &self.address {
            let own = map.entry(address.clone()).or_default();
            if self.failed == Some(Blame::Address) {
                own.failures = own.failures.saturating_add(1);
                let quiet = self.strap.quiet(own.failures);
                own.free_at = Some(now + quiet);
                if own.failures <= 8 {
                    println!("      🪢 [VISA] {address}: failed {} in a row — this address left alone {} ms; the gateway's other addresses go on",
                             own.failures, quiet.as_millis());
                }
            } else if self.failed.is_none() {
                own.failures = 0;
                own.free_at = None;
            }
        }
        cvar.notify_all();
    }
}

// ── whose failure was it: the gateway's ──────────────────────────────────
//
// ONE GATEWAY TICKET, NOT ONE PER UNIT (ROAD-3732). An exchange that failed
// because of its GATEWAY — no connection, no link, the connection closed, or
// refused inside the gateway's backoff after such a failure — says so here,
// per thread (a write worker runs its exchange on its own thread), so the
// worker files the failure against the gateway instead of calling the unit
// "not answering". The same classification the backoff uses (`HostTurn::failed`).

thread_local! {
    static GATEWAY_FAILED: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

fn blame_gateway(host: &str) {
    GATEWAY_FAILED.with(|g| *g.borrow_mut() = Some(host.to_ascii_lowercase()));
}

/// The gateway THIS THREAD's last exchange failed on (it, not the unit behind
/// it, was to blame), or None — taken: a second call says None. Read it right
/// after the exchange, before anything else runs one on this thread.
pub fn take_gateway_failure() -> Option<String> {
    GATEWAY_FAILED.with(|g| g.borrow_mut().take())
}

/// Why an exchange did not produce an answer.
#[derive(Debug)]
pub enum Vxi11Error {
    /// The socket failed (refused, reset, unreachable).
    Io(io::Error),
    /// The caller's deadline passed before the reply arrived.
    TimedOut,
    /// The process is stopping; the link was (or is being) destroyed.
    Stopped,
    /// The peer closed the connection mid-conversation.
    Closed,
    /// The reply was not an accepted RPC reply we could read.
    Rpc(String),
    /// The device answered with a VXI-11 error code.
    Device { op: &'static str, code: i32 },
}

impl std::fmt::Display for Vxi11Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Vxi11Error::Io(e) => write!(f, "{e}"),
            Vxi11Error::TimedOut => write!(f, "timed out"),
            // OUR stop, never the gateway's: every exchange in flight when the
            // plugin restarts ends with this (2026-11-12 01:44:09 UTC, 30 at once
            // on 44.44.44.222, read as the gateway dropping its links).
            Vxi11Error::Stopped => write!(f, "abandoned — the VISA plugin is stopping (link closed by us)"),
            Vxi11Error::Closed => write!(f, "gateway closed the connection"),
            Vxi11Error::Rpc(why) => write!(f, "rpc: {why}"),
            Vxi11Error::Device { op, code } => write!(f, "{op} error {code}"),
        }
    }
}

impl std::error::Error for Vxi11Error {}

impl Vxi11Error {
    /// Is this the failure a stuck gateway lock looks like — the one the
    /// probe answers by asking the gateway to expire its locks? pyvisa's
    /// words were "error creating link: 3" and VI_ERROR_IO.
    pub fn suggests_stuck_lock(&self) -> bool {
        match self {
            Vxi11Error::Device { op: "create_link", code } => *code == error_code::DEVICE_NOT_ACCESSIBLE,
            Vxi11Error::Device { code, .. } => *code == error_code::IO_ERROR || *code == error_code::DEVICE_LOCKED,
            Vxi11Error::Io(e) => matches!(
                e.kind(),
                io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted | io::ErrorKind::BrokenPipe
            ),
            Vxi11Error::Closed => true,
            _ => false,
        }
    }

    /// Did time run out (ours, or the gateway's io_timeout)?
    pub fn is_timeout(&self) -> bool {
        matches!(self, Vxi11Error::TimedOut | Vxi11Error::Device { code: error_code::IO_TIMEOUT, .. })
    }
}

fn from_io(e: io::Error) -> Vxi11Error {
    match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => Vxi11Error::TimedOut,
        io::ErrorKind::UnexpectedEof => Vxi11Error::Closed,
        _ => Vxi11Error::Io(e),
    }
}

// ── XDR ────────────────────────────────────────────────────────────────────

/// XDR encoding (RFC 4506): big-endian 32-bit words, opaque data padded to
/// a multiple of four.
#[derive(Default)]
pub struct XdrWriter(Vec<u8>);

impl XdrWriter {
    pub fn new() -> Self {
        XdrWriter(Vec::new())
    }
    pub fn u32(mut self, v: u32) -> Self {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
    pub fn i32(mut self, v: i32) -> Self {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
    pub fn bool(self, v: bool) -> Self {
        self.u32(v as u32)
    }
    /// Variable-length opaque (and `string`): length, bytes, zero padding.
    pub fn opaque(mut self, bytes: &[u8]) -> Self {
        self.0.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        self.0.extend_from_slice(bytes);
        self.0.resize(self.0.len() + pad(bytes.len()), 0);
        self
    }
    pub fn bytes(self) -> Vec<u8> {
        self.0
    }
}

/// Bytes of zero padding after `len` bytes of opaque data.
fn pad(len: usize) -> usize {
    (4 - len % 4) % 4
}

/// XDR decoding over one reply; every read is bounds-checked.
pub struct XdrReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> XdrReader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        XdrReader { buf, pos: 0 }
    }
    pub fn u32(&mut self) -> Result<u32, Vxi11Error> {
        let end = self.pos + 4;
        let word = self.buf.get(self.pos..end).ok_or_else(|| Vxi11Error::Rpc("reply too short".into()))?;
        self.pos = end;
        Ok(u32::from_be_bytes([word[0], word[1], word[2], word[3]]))
    }
    pub fn i32(&mut self) -> Result<i32, Vxi11Error> {
        self.u32().map(|v| v as i32)
    }
    pub fn opaque(&mut self) -> Result<&'a [u8], Vxi11Error> {
        let len = self.u32()? as usize;
        let end = self.pos.checked_add(len).ok_or_else(|| Vxi11Error::Rpc("opaque length overflows".into()))?;
        let data = self.buf.get(self.pos..end).ok_or_else(|| Vxi11Error::Rpc("opaque runs past the reply".into()))?;
        self.pos = (end + pad(len)).min(self.buf.len());
        Ok(data)
    }
    pub fn rest(&self) -> &'a [u8] {
        &self.buf[self.pos.min(self.buf.len())..]
    }
}

// ── ONC-RPC messages ───────────────────────────────────────────────────────

/// One RPC CALL message (no record mark): header, null credentials, args.
pub fn call_message(xid: u32, prog: u32, vers: u32, proc_: u32, args: &[u8]) -> Vec<u8> {
    let mut body = XdrWriter::new()
        .u32(xid)
        .u32(MSG_CALL)
        .u32(RPC_VERSION)
        .u32(prog)
        .u32(vers)
        .u32(proc_)
        .u32(AUTH_NONE)
        .u32(0)
        .u32(AUTH_NONE)
        .u32(0)
        .bytes();
    body.extend_from_slice(args);
    body
}

/// A whole message as ONE record-marked fragment, ready for a TCP stream.
pub fn record(message: &[u8]) -> Vec<u8> {
    let mut out = (LAST_FRAGMENT | message.len() as u32).to_be_bytes().to_vec();
    out.extend_from_slice(message);
    out
}

/// The xid a reply answers — read before anything else, so a late reply to
/// an earlier call can be recognised and skipped.
pub fn reply_xid(reply: &[u8]) -> Option<u32> {
    XdrReader::new(reply).u32().ok()
}

/// The results of an accepted, successful RPC reply.
pub fn reply_results(reply: &[u8]) -> Result<&[u8], Vxi11Error> {
    let mut r = XdrReader::new(reply);
    let _xid = r.u32()?;
    if r.u32()? != MSG_REPLY {
        return Err(Vxi11Error::Rpc("not a reply".into()));
    }
    let stat = r.u32()?;
    if stat != MSG_ACCEPTED {
        return Err(Vxi11Error::Rpc(format!("call denied (reply_stat {stat})")));
    }
    let _verifier_flavor = r.u32()?;
    let _verifier = r.opaque()?;
    let accept = r.u32()?;
    if accept != ACCEPT_SUCCESS {
        return Err(Vxi11Error::Rpc(format!("call not accepted (accept_stat {accept})")));
    }
    Ok(r.rest())
}

/// A per-process xid seed for UDP calls, whose replies share no connection.
fn next_udp_xid() -> u32 {
    static XID: AtomicU32 = AtomicU32::new(0);
    let seed = XID.load(Ordering::Relaxed);
    if seed == 0 {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(1);
        let _ = XID.compare_exchange(0, nanos | 1, Ordering::Relaxed, Ordering::Relaxed);
    }
    XID.fetch_add(1, Ordering::Relaxed)
}

// ── portmapper ─────────────────────────────────────────────────────────────

/// Ask `host`'s portmapper (UDP) which TCP port DEVICE_CORE listens on.
///
/// `None` when nothing answered in `timeout`, the answer was not ours, or the
/// program is not registered (port 0) — the caller then uses the configured
/// fallback port, as the Python client did. UDP on purpose: this is the one
/// datagram the old client sent, and a TCP connect to 111 is what wedged the
/// gateways (see `spawn_visa_heartbeat` in `apk-visa`).
pub fn portmapper_getport(host: &str, pm_port: u16, timeout: Duration) -> Option<u16> {
    if timeout.is_zero() {
        return None;
    }
    let target = resolve(host, pm_port)?;
    let socket = UdpSocket::bind(if target.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).ok()?;
    socket.set_read_timeout(Some(timeout)).ok()?;
    socket.set_write_timeout(Some(timeout)).ok()?;
    let xid = next_udp_xid();
    let args = XdrWriter::new().u32(DEVICE_CORE).u32(DEVICE_CORE_VERSION).u32(IPPROTO_TCP).u32(0).bytes();
    socket.send_to(&call_message(xid, PMAP_PROG, PMAP_VERS, PMAPPROC_GETPORT, &args), target).ok()?;
    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 512];
    loop {
        let left = deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())?;
        socket.set_read_timeout(Some(left)).ok()?;
        let (len, from) = socket.recv_from(&mut buf).ok()?;
        let reply = &buf[..len];
        // A stray datagram, or the answer to someone else's question.
        if from.ip() != target.ip() || reply_xid(reply) != Some(xid) {
            continue;
        }
        let port = XdrReader::new(reply_results(reply).ok()?).u32().ok()?;
        return u16::try_from(port).ok().filter(|p| *p != 0);
    }
}

fn resolve(host: &str, port: u16) -> Option<SocketAddr> {
    (host, port).to_socket_addrs().ok()?.next()
}

// ── the link ───────────────────────────────────────────────────────────────

/// One TCP connection to DEVICE_CORE, with its own xid sequence and the
/// deadline every call on it is held to.
pub struct Channel {
    stream: TcpStream,
    xid: u32,
    deadline: Instant,
    stop_poll: Duration,
    max_record: usize,
    /// DEVICE_CORE, or DEVICE_ASYNC on an abort channel.
    prog: u32,
}

/// What `create_link` gave back.
#[derive(Debug, Clone, Copy)]
pub struct Link {
    pub id: i32,
    /// The largest `device_write` payload the device accepts in one call.
    pub max_recv_size: u32,
    /// The gateway's DEVICE_ASYNC (abort) port for this link; 0 when it named none.
    pub abort_port: u16,
}

impl Channel {
    /// Connect to `host`'s DEVICE_CORE: portmapper first, fallback port when
    /// it does not say, the connect itself bounded by `connect_timeout` and
    /// the deadline.
    pub fn open(host: &str, deadline: Instant, s: &Settings) -> Result<Channel, Vxi11Error> {
        let asked = Instant::now();
        let said = portmapper_getport(host, s.portmapper_port, s.portmapper_timeout.min(remaining(deadline)));
        let port = said.unwrap_or(s.vxi11_fallback_port);
        trace::step("portmapper", || json!({"host": host, "udp_port": s.portmapper_port, "answered": said.is_some(),
            "device_core_port": port, "fallback": said.is_none(), "ms": trace::ms_since(asked)}));
        Channel::connect(host, port, deadline, s)
    }

    /// Connect to a known DEVICE_CORE port.
    pub fn connect(host: &str, port: u16, deadline: Instant, s: &Settings) -> Result<Channel, Vxi11Error> {
        let addr = resolve(host, port)
            .ok_or_else(|| Vxi11Error::Io(io::Error::new(io::ErrorKind::NotFound, format!("{host}: no address"))))?;
        let wait = s.connect_timeout.min(remaining(deadline));
        if wait.is_zero() {
            return Err(Vxi11Error::TimedOut);
        }
        let asked = Instant::now();
        let stream = TcpStream::connect_timeout(&addr, wait).map_err(from_io);
        trace::step("connect", || json!({"addr": addr.to_string(), "transport": "vxi11", "wait_ms": wait.as_millis() as u64,
            "ms": trace::ms_since(asked), "ok": stream.is_ok(),
            "error": stream.as_ref().err().map(|e| e.to_string())}));
        let stream = stream?;
        let _ = stream.set_nodelay(true);
        Ok(Channel {
            stream,
            xid: 100,
            deadline,
            stop_poll: s.stop_poll,
            max_record: s.read_request_bytes as usize + REPLY_OVERHEAD,
            prog: DEVICE_CORE,
        })
    }

    /// One call and ITS reply. `wait` bounds this call; the channel's deadline
    /// bounds it too, unless `past_deadline` (the teardown, which must be
    /// attempted even when the exchange ran out of time — it gets `wait`).
    /// `honour_stop` is false for the teardown for the same reason.
    fn call(
        &mut self,
        proc_: u32,
        args: &[u8],
        wait: Duration,
        past_deadline: bool,
        honour_stop: bool,
    ) -> Result<Vec<u8>, Vxi11Error> {
        let until = if past_deadline { Instant::now() + wait } else { (Instant::now() + wait).min(self.deadline) };
        if honour_stop && stopping() {
            return Err(Vxi11Error::Stopped);
        }
        self.xid = self.xid.wrapping_add(1);
        let want = self.xid;
        let left = remaining(until);
        if left.is_zero() {
            return Err(Vxi11Error::TimedOut);
        }
        self.stream.set_write_timeout(Some(left)).map_err(from_io)?;
        self.stream
            .write_all(&record(&call_message(want, self.prog, if self.prog == DEVICE_ASYNC { DEVICE_ASYNC_VERSION } else { DEVICE_CORE_VERSION }, proc_, args)))
            .map_err(from_io)?;
        loop {
            let reply = self.read_record(until, honour_stop)?;
            if reply_xid(&reply) == Some(want) {
                return reply_results(&reply).map(<[u8]>::to_vec);
            }
            // A LATE REPLY to an earlier call on this link — the one that timed
            // out on our side. Read, and skipped; it is not this call's answer.
        }
    }

    /// One whole record (all its fragments), each read bounded by `until`
    /// and sliced by `stop_poll` so a stop is noticed.
    fn read_record(&mut self, until: Instant, honour_stop: bool) -> Result<Vec<u8>, Vxi11Error> {
        let mut message = Vec::new();
        loop {
            let mut header = [0u8; 4];
            self.read_exact(&mut header, until, honour_stop)?;
            let mark = u32::from_be_bytes(header);
            let len = (mark & FRAGMENT_LENGTH) as usize;
            if message.len() + len > self.max_record {
                return Err(Vxi11Error::Rpc(format!("a {len}-byte fragment is past any reply we asked for")));
            }
            let start = message.len();
            message.resize(start + len, 0);
            self.read_exact(&mut message[start..], until, honour_stop)?;
            if mark & LAST_FRAGMENT != 0 {
                return Ok(message);
            }
        }
    }

    fn read_exact(&mut self, buf: &mut [u8], until: Instant, honour_stop: bool) -> Result<(), Vxi11Error> {
        let mut filled = 0;
        while filled < buf.len() {
            if honour_stop && stopping() {
                return Err(Vxi11Error::Stopped);
            }
            let left = remaining(until);
            if left.is_zero() {
                return Err(Vxi11Error::TimedOut);
            }
            self.stream.set_read_timeout(Some(left.min(self.stop_poll))).map_err(from_io)?;
            match self.stream.read(&mut buf[filled..]) {
                Ok(0) => return Err(Vxi11Error::Closed),
                Ok(n) => filled += n,
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => continue,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(from_io(e)),
            }
        }
        Ok(())
    }

    /// create_link to `device` (`inst0`, `gpib7,5`, `hislip0` …).
    pub fn create_link(&mut self, device: &str, lock_timeout: Duration, wait: Duration) -> Result<Link, Vxi11Error> {
        let args = XdrWriter::new()
            .i32(0) // clientId
            .bool(false) // lockDevice
            .u32(millis(lock_timeout))
            .opaque(device.as_bytes())
            .bytes();
        let asked = Instant::now();
        let outcome = (|| {
            let reply = self.call(CREATE_LINK, &args, wait, false, true)?;
            let mut r = XdrReader::new(&reply);
            let code = r.i32()?;
            let id = r.i32()?;
            let abort_port = r.u32()?;
            let max_recv_size = r.u32()?;
            if code != 0 {
                return Err(Vxi11Error::Device { op: "create_link", code });
            }
            Ok(Link { id, max_recv_size, abort_port: u16::try_from(abort_port).unwrap_or(0) })
        })();
        trace::step("create_link", || json!({"device": device, "lock_timeout_ms": millis(lock_timeout),
            "ms": trace::ms_since(asked), "ok": outcome.is_ok(),
            "link_id": outcome.as_ref().ok().map(|l| l.id), "max_recv_size": outcome.as_ref().ok().map(|l| l.max_recv_size),
            "error": outcome.as_ref().err().map(|e| e.to_string()), "meaning": outcome.as_ref().err().and_then(meaning)}));
        outcome
    }

    /// device_write the whole of `data`, in chunks the device accepts, END on
    /// the last.
    pub fn device_write(&mut self, link: Link, data: &[u8], io_timeout: Duration, wait: Duration) -> Result<(), Vxi11Error> {
        let chunk = if link.max_recv_size == 0 { data.len().max(1) } else { link.max_recv_size as usize };
        let mut pieces = data.chunks(chunk).peekable();
        if pieces.peek().is_none() {
            return Ok(());
        }
        while let Some(piece) = pieces.next() {
            let flags = if pieces.peek().is_none() { FLAG_END } else { 0 };
            let args = XdrWriter::new()
                .i32(link.id)
                .u32(millis(io_timeout))
                .u32(millis(io_timeout)) // lock_timeout
                .u32(flags)
                .opaque(piece)
                .bytes();
            let asked = Instant::now();
            let code = self.call(DEVICE_WRITE, &args, wait, false, true).and_then(|reply| XdrReader::new(&reply).i32());
            trace::step("device_write", || json!({"link_id": link.id, "bytes": piece.len(), "wire": trace::show(piece),
                "end": flags == FLAG_END, "terminator": if piece.ends_with(b"\n") { "\\n" } else { "" },
                "io_timeout_ms": millis(io_timeout), "ms": trace::ms_since(asked),
                "code": code.as_ref().ok(), "error": code.as_ref().err().map(|e| e.to_string())
                    .or_else(|| code.as_ref().ok().filter(|c| **c != 0).map(|c| format!("write error {c}"))),
                "meaning": match &code { Ok(0) => None, Ok(c) => code_meaning(*c), Err(e) => meaning(e) }}));
            let code = code?;
            if code != 0 {
                return Err(Vxi11Error::Device { op: "write", code });
            }
        }
        Ok(())
    }

    /// device_read until the device says END (or the termination character).
    pub fn device_read(&mut self, link: Link, request: u32, io_timeout: Duration, wait: Duration) -> Result<Vec<u8>, Vxi11Error> {
        let mut out = Vec::new();
        loop {
            let args = XdrWriter::new()
                .i32(link.id)
                .u32(request)
                .u32(millis(io_timeout))
                .u32(millis(io_timeout)) // lock_timeout
                .u32(0) // flags
                .u32(TERM_CHAR_LF)
                .bytes();
            let asked = Instant::now();
            let got = self.call(DEVICE_READ, &args, wait, false, true);
            let parsed = got.as_ref().map_err(|e| e.to_string()).and_then(|reply| {
                let mut r = XdrReader::new(reply);
                let code = r.i32().map_err(|e| e.to_string())?;
                let reason = r.u32().unwrap_or(0);
                let data = r.opaque().map(<[u8]>::to_vec).unwrap_or_default();
                Ok((code, reason, data))
            });
            trace::step("device_read", || match &parsed {
                Ok((code, reason, data)) => json!({"link_id": link.id, "request_bytes": request, "io_timeout_ms": millis(io_timeout),
                    "ms": trace::ms_since(asked), "code": code, "reason": reason_words(*reason), "bytes": data.len(),
                    "raw": trace::show(data), "error": (*code != 0).then(|| format!("read error {code}")),
                    "meaning": (*code != 0).then(|| code_meaning(*code)).flatten()}),
                Err(why) => json!({"link_id": link.id, "request_bytes": request, "io_timeout_ms": millis(io_timeout),
                    "ms": trace::ms_since(asked), "error": why,
                    "meaning": got.as_ref().err().and_then(meaning)}),
            });
            let reply = got?;
            let mut r = XdrReader::new(&reply);
            let code = r.i32()?;
            if code != 0 {
                return Err(Vxi11Error::Device { op: "read", code });
            }
            let reason = r.u32()?;
            out.extend_from_slice(r.opaque()?);
            if reason & (REASON_END | REASON_CHR) != 0 {
                // TRAFFIC, counted for the loopback telemetry (ROAD-3478):
                // one whole reply the instrument sent back.
                apk_plugin_runner::loopback::packet_received();
                return Ok(out);
            }
            // STILL ARRIVING IS NOT LATE. A screen dump or a long trace comes
            // in many reads, and the channel's deadline used to be one fixed
            // instant for the whole exchange, so a transfer still flowing was
            // cut off mid-block. Every chunk that lands buys the next one a
            // full `wait`: the timeout is now "the instrument went quiet",
            // never "the answer was big".
            self.deadline = self.deadline.max(Instant::now() + wait);
        }
    }

    /// device_clear: "forget what you were saying". Attempted past the
    /// deadline and past a stop, like the teardown it precedes.
    pub fn device_clear(&mut self, link: Link, io_timeout: Duration, wait: Duration) -> Result<(), Vxi11Error> {
        let args = XdrWriter::new()
            .i32(link.id)
            .u32(0) // flags
            .u32(millis(io_timeout)) // lock_timeout
            .u32(millis(io_timeout))
            .bytes();
        let asked = Instant::now();
        let outcome = self.call(DEVICE_CLEAR, &args, wait, true, false).and_then(|reply| match XdrReader::new(&reply).i32()? {
            0 => Ok(()),
            code => Err(Vxi11Error::Device { op: "clear", code }),
        });
        trace::step("device_clear", || json!({"link_id": link.id, "ms": trace::ms_since(asked), "ok": outcome.is_ok(),
            "error": outcome.as_ref().err().map(|e| e.to_string())}));
        outcome
    }

    /// device_abort on the link's ABORT CHANNEL — a second connection to the
    /// port create_link named — for the call this channel is still waiting on
    /// (VXI-11 B.5.1). The gateway ends that call with error 23 (abort), so
    /// the clear and destroy_link behind it are answered at once instead of
    /// queueing behind an exchange the gateway is still stuck in. Attempted
    /// past the deadline and past a stop, like the teardown it precedes.
    pub fn device_abort(&mut self, link: Link, wait: Duration, s: &Settings) -> Result<(), Vxi11Error> {
        let asked = Instant::now();
        let outcome = (|| {
            if link.abort_port == 0 {
                return Err(Vxi11Error::Rpc("the gateway named no abort port".into()));
            }
            let host = self.stream.peer_addr().map_err(from_io)?.ip().to_string();
            let mut abort = Channel::connect(&host, link.abort_port, Instant::now() + wait, s)?;
            abort.prog = DEVICE_ASYNC;
            let reply = abort.call(DEVICE_ABORT, &XdrWriter::new().i32(link.id).bytes(), wait, true, false)?;
            match XdrReader::new(&reply).i32()? {
                0 => Ok(()),
                code => Err(Vxi11Error::Device { op: "abort", code }),
            }
        })();
        trace::step("device_abort", || json!({"link_id": link.id, "abort_port": link.abort_port, "ms": trace::ms_since(asked),
            "ok": outcome.is_ok(), "error": outcome.as_ref().err().map(|e| e.to_string()),
            "meaning": "our socket gave up while the gateway was still on this call: it is told to abandon it, so this address's hang ends here"}));
        outcome
    }

    /// destroy_link. Always attempted — past the deadline and past a stop —
    /// with its own `wait`: this is the call that keeps a link from being
    /// held open on the gateway for its whole keepalive.
    pub fn destroy_link(&mut self, link: Link, wait: Duration) -> Result<(), Vxi11Error> {
        let args = XdrWriter::new().i32(link.id).bytes();
        let asked = Instant::now();
        let outcome = self.call(DESTROY_LINK, &args, wait, true, false).and_then(|reply| match XdrReader::new(&reply).i32()? {
            0 => Ok(()),
            code => Err(Vxi11Error::Device { op: "destroy_link", code }),
        });
        trace::step("destroy_link", || json!({"link_id": link.id, "ms": trace::ms_since(asked), "ok": outcome.is_ok(),
            "error": outcome.as_ref().err().map(|e| e.to_string())}));
        outcome
    }
}

/// What one exchange should do.
pub struct Exchange<'a> {
    pub host: &'a str,
    /// The VXI-11 device name the link is created to — the one the resource
    /// names, never a blanket `inst0` on a named resource's behalf (a LAN
    /// instrument asked `inst0` for `gpib7,1` answered as itself, and a
    /// 33220A was published as a GPIB device at an address it never had).
    pub device: &'a str,
    pub command: &'a str,
    pub want_reply: bool,
    /// The io_timeout asked of the device. The socket waits `gateway_margin`
    /// longer.
    pub io_timeout: Duration,
    pub deadline: Instant,
    /// Send device_clear before the teardown when the exchange failed.
    pub clear_on_failure: bool,
}

/// Connect, create a link, write `command` + `\n`, read the reply if one is
/// wanted, and DESTROY THE LINK on every path out. Returns the reply text,
/// trimmed (`""` for a write).
pub fn exchange(x: &Exchange<'_>, s: &Settings) -> Result<String, Vxi11Error> {
    exchange_bytes(x, s).map(|raw| decode_reply(&raw))
}

/// [`exchange`], with the reply's bytes exactly as the instrument sent them —
/// the only way a binary block (a screen image, a binary trace) survives,
/// because [`decode_reply`] drops every byte that is not UTF-8.
pub fn exchange_bytes(x: &Exchange<'_>, s: &Settings) -> Result<Vec<u8>, Vxi11Error> {
    GATEWAY_FAILED.with(|g| *g.borrow_mut() = None);
    let Some(_counted) = InFlight::enter() else { return Err(Vxi11Error::Stopped) };
    let asked = Instant::now();
    let turn = HostTurn::take_for(x.host, Some(x.device), x.deadline, Strap::of(s));   // one exchange per gateway, strapped; backoff per address: see `HostTurn`
    trace::step("host_turn", || json!({"host": x.host, "waited_ms": trace::ms_since(asked), "ok": turn.is_ok(),
        "gap_ms": s.host_min_gap.as_millis() as u64, "error": turn.as_ref().err().map(|e| e.to_string()),
        "meaning": turn.as_ref().err().map(|_| "another exchange held this gateway (or its quiet time after a failure) past the deadline")}));
    let mut turn = turn?;
    let mut linked = false;
    let result = exchange_on_turn(x, s, &mut linked);
    match &result {
        Err(Vxi11Error::Stopped | Vxi11Error::Device { .. }) | Ok(_) => {}
        // The link was made, then THIS ADDRESS went quiet: only it backs off.
        Err(Vxi11Error::TimedOut | Vxi11Error::Io(_)) if linked => turn.address_failed(),
        // No connection, no link, or the gateway closed us: the gateway backs off.
        Err(_) => {
            turn.failed();
            blame_gateway(x.host);
        }
    }
    result
}

fn exchange_on_turn(x: &Exchange<'_>, s: &Settings, linked: &mut bool) -> Result<Vec<u8>, Vxi11Error> {
    let mut channel = Channel::open(x.host, x.deadline, s)?;
    let wait = x.io_timeout + s.gateway_margin;
    let link = channel.create_link(x.device, x.io_timeout.min(s.link_lock_timeout_cap), wait)?;
    *linked = true;
    let owing = owed_key(&channel, x.device);

    // AN ANSWER OWED FROM BEFORE is cleared before this question is written:
    // a query that answered after its read gave up (and after the clear that
    // followed) left that answer in the instrument's output queue, and this
    // read would take it as its own (ROAD-3610).
    if x.clear_on_failure && owes(&owing) {
        trace::step("clear_owed", || json!({"why": "a query before this one gave up before its answer: the instrument is cleared first, so this read takes this answer"}));
        match channel.device_clear(link, x.io_timeout.min(s.destroy_timeout), s.destroy_timeout) {
            Ok(()) => forgive(&owing),
            Err(why) => apk_plugin_runner::elog!(warn, "      ⚠️ [VISA] {}/{}: clear before writing failed ({why}) — a late answer may still be queued", x.host, x.device),
        }
    }

    let outcome = (|| {
        let mut data = x.command.as_bytes().to_vec();
        data.push(b'\n');
        channel.device_write(link, &data, x.io_timeout, wait)?;
        if !x.want_reply {
            return Ok(Vec::new());
        }
        channel.device_read(link, s.read_request_bytes, x.io_timeout, wait)
    })();

    // OUR SOCKET GAVE UP, THE GATEWAY HAS NOT: it is still inside that write
    // or read (a device holding the handshake), and everything sent on this
    // channel would queue behind it. Abort it on the abort channel first.
    let aborted = matches!(outcome, Err(Vxi11Error::TimedOut)) && channel.device_abort(link, s.destroy_timeout, s).is_ok();
    if matches!(outcome, Err(Vxi11Error::TimedOut)) && !aborted {
        apk_plugin_runner::elog!(warn, "      ⚠️ [VISA] {}/{}: abort not heard — the link is dropped with its connection", x.host, x.device);
    }
    if outcome.is_err() && x.clear_on_failure {
        // A failed exchange leaves the instrument mid-sentence. Device clear
        // is how GPIB says "forget what you were saying", and it is what keeps
        // ONE bad query from taking the next several down with it.
        // (Not when the socket gave up and the abort was not heard: the clear
        // would only queue behind the stuck call for its whole wait — the
        // destroy_link below goes, and the dropped connection ends the link.)
        let stuck = matches!(outcome, Err(Vxi11Error::TimedOut)) && !aborted;
        if !stuck {
            let _ = channel.device_clear(link, x.io_timeout.min(s.destroy_timeout), s.destroy_timeout);
        }
        // The clear forgets what was queued NOW. A query still being worked on
        // (a self-test, a slow measurement) answers after it, so a failed
        // query leaves the instrument owing an answer until the next exchange
        // on it has cleared again.
        if x.want_reply {
            owe(&owing);
            trace::step("owed", || json!({"why": "the query failed: the next exchange on this address clears first (its late answer may still land)"}));
        }
    }
    let _ = channel.destroy_link(link, s.destroy_timeout);
    outcome
}

// ── what a trace says about a code ────────────────────────────────────────

/// The words for a device_read's `reason` bits (VXI-11 B.6.25).
fn reason_words(reason: u32) -> Vec<&'static str> {
    let mut out = Vec::new();
    if reason & REASON_END != 0 { out.push("END"); }
    if reason & REASON_CHR != 0 { out.push("termchar"); }
    if reason & !(REASON_END | REASON_CHR) != 0 { out.push("request count reached"); }
    out
}

/// What a VXI-11 device error code means (VXI-11 rev 1.0, B.5.2) — said in the
/// trace beside the number, so `write error 15` reads as "I/O timeout".
pub fn code_meaning(code: i32) -> Option<&'static str> {
    Some(match code {
        1 => "syntax error",
        3 => "device not accessible",
        4 => "invalid link identifier",
        5 => "parameter error",
        6 => "channel not established",
        8 => "operation not supported",
        9 => "out of resources",
        11 => "device locked by another link",
        12 => "no lock held by this link",
        15 => "I/O timeout — the gateway gave up waiting on the instrument (nothing on the GPIB bus took it, or nothing answered)",
        17 => "I/O error — the gateway could not talk to the instrument (address not listening, bus fault)",
        21 => "invalid address",
        23 => "abort",
        29 => "channel already established",
        _ => return None,
    })
}

fn meaning(e: &Vxi11Error) -> Option<&'static str> {
    match e {
        Vxi11Error::Device { code, .. } => code_meaning(*code),
        Vxi11Error::TimedOut => Some("our own deadline passed before the gateway answered"),
        Vxi11Error::Closed => Some("the gateway closed the connection mid-call"),
        Vxi11Error::Io(_) => Some("the socket failed (refused, reset or unreachable)"),
        _ => None,
    }
}

// ── answers owed: a failed query's answer may still land ──────────────────

fn owed() -> &'static Mutex<std::collections::HashSet<String>> {
    static OWED: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    OWED.get_or_init(Default::default)
}

/// The instrument a channel's link reaches: its DEVICE_CORE address and the
/// device on it (a gateway's GPIB addresses each have their own queue).
fn owed_key(channel: &Channel, device: &str) -> String {
    let at = channel.stream.peer_addr().map(|a| a.to_string()).unwrap_or_default();
    format!("{at}/{}", device.to_ascii_lowercase())
}

/// A query on this instrument gave up before its answer: the next exchange clears first.
pub fn owe(key: &str) {
    owed().lock().unwrap().insert(key.to_string());
}

/// Does this instrument still owe a late answer?
pub fn owes(key: &str) -> bool {
    owed().lock().unwrap().contains(key)
}

/// The owed answer is gone (the instrument was cleared, or its answer read).
pub fn forgive(key: &str) {
    owed().lock().unwrap().remove(key);
}

/// Reply bytes as text: invalid UTF-8 DROPPED (as the Python client's
/// `errors='ignore'` did), surrounding whitespace and the terminator trimmed.
pub fn decode_reply(raw: &[u8]) -> String {
    String::from_utf8_lossy(raw).replace('\u{FFFD}', "").trim().to_string()
}

pub fn remaining(until: Instant) -> Duration {
    until.saturating_duration_since(Instant::now())
}

fn millis(d: Duration) -> u32 {
    u32::try_from(d.as_millis()).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests;
