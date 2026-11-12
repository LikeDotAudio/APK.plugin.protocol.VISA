// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The VXI-11 client's framing: ONC-RPC (RFC 5531) call and reply messages,
//! record marking, and XDR (RFC 4506) encoding — the bytes, no sockets.
//! Split out of `vxi11.rs` (ROAD-3758); every name is re-exported there.

use std::sync::atomic::{AtomicU32, Ordering};

use super::Vxi11Error;

// ── wire constants: ONC-RPC (RFC 5531) ─────────────────────────────────────
pub(super) const RPC_VERSION: u32 = 2;
pub(super) const MSG_CALL: u32 = 0;
pub(super) const MSG_REPLY: u32 = 1;
pub(super) const MSG_ACCEPTED: u32 = 0;
pub(super) const ACCEPT_SUCCESS: u32 = 0;
pub(super) const AUTH_NONE: u32 = 0;
/// Record marking (RFC 5531 §11): the top bit of a fragment header says
/// "last fragment"; the other 31 are its length.
pub(super) const LAST_FRAGMENT: u32 = 0x8000_0000;
pub(super) const FRAGMENT_LENGTH: u32 = 0x7FFF_FFFF;
/// An RPC reply's header ahead of the results: xid, direction, reply_stat,
/// verifier flavor + length, accept_stat — plus the verifier body, which RFC
/// 5531 caps at 400 bytes. The most a reply may exceed its payload by.
pub(super) const REPLY_OVERHEAD: usize = 6 * 4 + 400;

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
pub(super) fn pad(len: usize) -> usize {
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
pub(super) fn next_udp_xid() -> u32 {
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
