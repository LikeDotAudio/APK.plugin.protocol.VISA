// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Constant payloads the VISA agent hands to something outside itself.
//!
//! Complete Python programs — text shipped to `python3 -c`, not Rust the
//! compiler reasons about. Came with the agent from the orchestrator's
//! `visa_constants.rs` (PLAN-3316.01 step 6.6); the image that runs `apk-visa`
//! is `plugins-python`, which is what gives them a `python3` with pyvisa.
//!
//! Nothing here may interpolate a caller value: both scripts take their inputs
//! through argv precisely so no resource or command string can rewrite them.

/// Executes one SCPI write or query against one instrument.
///
/// Takes `sys.argv[1]` = VISA resource, `sys.argv[2]` = SCPI command. Nothing is
/// interpolated into this source — it is a constant, so no caller-supplied value
/// can alter the program. Invoked as `python3 -c SCRIPT <resource> <command>`,
/// which yields `sys.argv == ['-c', resource, command]`.
///
/// Phase 4 replaces this with native Rust VXI-11; until then argv is what keeps
/// the subshell safe.
/// ONE VXI-11 CLIENT for both scripts, prepended at the call site
/// (`format!("{VXI11_CLIENT_PY}{script}")`).
///
/// ⚠️ WHY NOT pyvisa-py: measured against the E5810, after a read times out
///    the gateway's late reply lands as pyvisa-py sends DESTROY_LINK; it does
///    not match replies to requests ("wrong xid in reply 2 instead of 4"), the
///    close fails, and the link stays OPEN on the gateway for its 7200s LAN
///    keepalive — the status page listed them, and a handful jammed the bus.
///    This client matches every reply to its request (late ones are skipped),
///    asks the GATEWAY to give up (io_timeout) before its own socket does, and
///    destroys the link on every path out — a SIGTERM included, since the
///    scripts turn SIGTERM into SystemExit and `finally` runs.
pub const VXI11_CLIENT_PY: &str = r#"
def vxi11_exchange(ip, device, command, io_ms, want_reply, total_s):
    import socket, struct, time
    until = time.monotonic() + max(1.0, total_s)
    def left():
        return max(0.3, until - time.monotonic())
    xid = [100]
    def call(sock, proc, args):
        xid[0] += 1
        want = xid[0]
        body = struct.pack('>LLLLLLLLLL', want, 0, 2, 395183, 1, proc, 0, 0, 0, 0) + args
        sock.sendall(struct.pack('>L', 0x80000000 | len(body)) + body)
        while True:
            reply = b''
            while True:
                hdr = b''
                while len(hdr) < 4:
                    chunk = sock.recv(4 - len(hdr))
                    if not chunk: raise ConnectionError('gateway closed the connection')
                    hdr += chunk
                n = struct.unpack('>L', hdr)[0]
                frag = b''
                while len(frag) < (n & 0x7FFFFFFF):
                    chunk = sock.recv((n & 0x7FFFFFFF) - len(frag))
                    if not chunk: raise ConnectionError('gateway closed the connection')
                    frag += chunk
                reply += frag
                if n & 0x80000000: break
            if struct.unpack('>L', reply[:4])[0] == want:
                vlen = struct.unpack('>L', reply[16:20])[0]
                return reply[20 + ((vlen + 3) // 4) * 4:]
            # a late reply to an earlier request: skip it
    port = 1024
    try:
        u = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); u.settimeout(0.6)
        u.sendto(struct.pack('>LLLLLLLLLLLLLL', 7, 0, 2, 100000, 2, 3, 0, 0, 0, 0, 395183, 1, 6, 0), (ip, 111))
        data, _ = u.recvfrom(64); u.close()
        port = struct.unpack('>L', data[-4:])[0] or 1024
    except Exception:
        pass
    sock = socket.create_connection((ip, port), timeout=min(left(), 2.0))
    # Longer than io_ms: the GATEWAY gives up first and says so, on a socket
    # that is still open for the DESTROY_LINK after it.
    sock.settimeout(min(left(), io_ms / 1000.0 + 2.0))
    link = None
    try:
        name = device.encode()
        r = call(sock, 10, struct.pack('>lLLL', 0, 0, min(io_ms, 2000), len(name)) + name + b'\0' * ((4 - len(name) % 4) % 4))
        err, lid = struct.unpack('>ll', r[4:12])
        if struct.unpack('>L', r[:4])[0] != 0 or err != 0:
            raise IOError('create_link error %d' % err)
        link = lid
        data = command.encode() + b'\n'
        r = call(sock, 11, struct.pack('>lLLLL', link, io_ms, io_ms, 8, len(data)) + data + b'\0' * ((4 - len(data) % 4) % 4))
        if struct.unpack('>l', r[4:8])[0] != 0:
            raise IOError('write error %d' % struct.unpack('>l', r[4:8])[0])
        if not want_reply:
            return ''
        out = b''
        while True:
            r = call(sock, 12, struct.pack('>lLLLLl', link, 65536, io_ms, io_ms, 0, 10))
            err = struct.unpack('>l', r[4:8])[0]
            if err != 0:
                raise IOError('read error %d' % err)
            reason = struct.unpack('>l', r[8:12])[0]
            n = struct.unpack('>L', r[12:16])[0]
            out += r[16:16 + n]
            if reason & 0x06:   # END or termination character
                break
        return out.decode('utf-8', errors='ignore').strip()
    finally:
        if link is not None:
            try:
                sock.settimeout(2.0)
                call(sock, 23, struct.pack('>l', link))
            except Exception:
                pass
        sock.close()
"#;

pub const VISA_WRITE_SCRIPT: &str = r#"
import pyvisa
import sys

resource = sys.argv[1]
command = sys.argv[2]

# HOW LONG A REPLY IS ALLOWED TO TAKE IS A PROPERTY OF THE QUESTION.
#
# One flat 2000 ms covered both `*IDN?` and a thousand-point ASCII waveform.
# The 54641D answers `:WAVeform:DATA?` with roughly 18 KB over a GPIB-to-LAN
# gateway, which takes several seconds — so the read timed out MID-TRANSFER,
# every time, while the scope went on pushing the rest of the trace into a
# link nobody was reading. The next command opened a second link onto that
# and got VI_ERROR_IO, and closing it timed out: "the instrument seems to
# have stopped responding". It had not. It was still answering the question
# before last.
#
# Split by what the number means: open_timeout is REACHABILITY and stays
# short, so an absent instrument still fails fast and does not stall the
# queue behind it. The read timeout is TRANSFER, and only applies once the
# instrument has already answered the door.
BULK = (':DATA?', 'WAV', 'CURV', 'TRAC', 'FETC')
timeout_ms = 30000 if any(k in command.upper() for k in BULK) else 5000

import re as _re
import signal as _signal
def _terminate(*_):
    raise SystemExit(0)
_signal.signal(_signal.SIGTERM, _terminate)

# VXI-11 through our own client (VXI11_CLIENT_PY): pyvisa-py's close fails on
# a late reply and leaves the link OPEN on the gateway — see that constant.
_vxi = _re.match(r'TCPIP[0-9]*::([^:]+)::([^:]+)::INSTR$', resource, _re.I)
if _vxi and not _vxi.group(2).upper().isdigit():
    try:
        reply = vxi11_exchange(_vxi.group(1), _vxi.group(2), command, timeout_ms,
                               '?' in command, timeout_ms / 1000.0 + 5.0)
        if '?' in command:
            print(reply)
    except SystemExit:
        print("ERROR: terminated (link closed)")
    except BaseException as e:
        print("ERROR:", str(e) or type(e).__name__)
    sys.exit(0)

try:
    rm = pyvisa.ResourceManager('@py')
except Exception:
    rm = pyvisa.ResourceManager()

inst = None
try:
    inst = rm.open_resource(resource, open_timeout=2000)
    inst.timeout = timeout_ms
    inst.read_termination = '\n'
    inst.write_termination = '\n'
    if '?' in command:
        print(inst.query(command).strip())
    else:
        inst.write(command)
except Exception as e:
    print("ERROR:", str(e))
    # A failed exchange leaves the instrument mid-sentence. Device clear is
    # how GPIB says "forget what you were saying", and sending it here is
    # what keeps ONE bad query from taking the next several down with it —
    # the failure in the log was three commands wide, and only the first was
    # actually too slow.
    if inst is not None:
        try:
            inst.clear()
        except Exception:
            pass
finally:
    # Closed on EVERY path. It used to be the line after the query, so the
    # one case that most needed it — the timeout — was the one case that
    # skipped it, abandoning the link for the garbage collector to close
    # later, out of order, against an instrument still talking.
    if inst is not None:
        try:
            inst.close()
        except Exception:
            pass
"#;

/// Probes one VISA resource for its `*IDN?` identity and prints a JSON record.
///
/// Takes `sys.argv[1]` = VISA resource. Same argv discipline as
/// [`VISA_WRITE_SCRIPT`]: the resource string comes from the local enumerator
/// rather than the network, but it is passed as data regardless — a resource
/// name is not a place to rely on the trustworthiness of its source.
pub const VISA_PROBE_SCRIPT: &str = r#"
import pyvisa
import json
import signal
import sys
import time

resource = sys.argv[1]
# The deadline this probe keeps for itself (run_visa_probe passes it). Every
# timeout below fits inside it, so an unanswered probe ends by CLOSING its own
# session — never by being killed with a link still open on the gateway.
deadline = time.monotonic() + (float(sys.argv[2]) if len(sys.argv) > 2 else 4.0)
def remaining():
    return max(0.2, deadline - time.monotonic())
# SIGTERM is how the parent asks an overrunning probe to stop: raising lets
# every `finally` below run (DESTROY_LINK, inst.close) before the exit.
def _terminate(*_):
    raise SystemExit(0)
signal.signal(signal.SIGTERM, _terminate)

try:
    rm = pyvisa.ResourceManager('@py')
except:
    try:
        rm = pyvisa.ResourceManager()
    except Exception as e:
        print(json.dumps({"error": str(e)}))
        sys.exit(1)

import re as _re
_vxi = _re.match(r'TCPIP[0-9]*::([^:]+)::([^:]+)::INSTR$', resource, _re.I)
if _vxi and not _vxi.group(2).upper().isdigit():
    try:
        idn = vxi11_exchange(_vxi.group(1), _vxi.group(2), '*IDN?', 1000, True, remaining())
        if not idn:
            raise IOError('empty *IDN? reply')
        parts = [p.strip() for p in idn.split(',')]
        print(json.dumps({
            "manufacturer": parts[0] if len(parts) > 0 else 'Unknown',
            "model": parts[1] if len(parts) > 1 else 'Unknown',
            "serial": parts[2] if len(parts) > 2 else '',
            "firmware": parts[3] if len(parts) > 3 else '',
            "raw_idn": idn
        }))
    except SystemExit:
        print(json.dumps({"error": "terminated (link closed)"}))
    except BaseException as e:
        print(json.dumps({"error": str(e) or type(e).__name__}))
    sys.exit(0)

inst = None
try:
    inst = rm.open_resource(resource, open_timeout=1000)
    inst.timeout = 1000
    inst.read_termination = '\n'
    inst.write_termination = '\n'
    idn = inst.query('*IDN?')

    parts = [p.strip() for p in idn.split(',')]
    print(json.dumps({
        "manufacturer": parts[0] if len(parts) > 0 else 'Unknown',
        "model": parts[1] if len(parts) > 1 else 'Unknown',
        "serial": parts[2] if len(parts) > 2 else '',
        "firmware": parts[3] if len(parts) > 3 else '',
        "raw_idn": idn.strip()
    }))
except Exception as e:
    err_str = str(e)
    # The raw fallback is for a transport pyvisa-py could not speak — not for
    # an address that simply did not answer: a second link to an absent
    # device only holds the bus for a second timeout.
    timed_out = 'VI_ERROR_TMO' in err_str or 'timed out' in err_str.lower()
    if 'TCPIP' in resource and 'INSTR' in resource and not timed_out and remaining() > 1.5:
        try:
            import re, socket, struct
            m = re.search(r'TCPIP[0-9]*::([0-9.]+)::', resource)
            if m:
                target_ip = m.group(1)
                sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
                sock.settimeout(0.6)
                req = struct.pack('>LLLLLLLLLLLLLL',
                    0x12345678, 0, 2, 100000, 2, 3, 0, 0, 0, 0,
                    395183, 1, 6, 0
                )
                vxi_port = None
                try:
                    sock.sendto(req, (target_ip, 111))
                    data, _ = sock.recvfrom(512)
                    p = struct.unpack('>L', data[-4:])[0]
                    if p > 0: vxi_port = p
                except Exception:
                    pass
                finally:
                    sock.close()

                if not vxi_port:
                    vxi_port = 1024

                tcp = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
                # Longer than the 1000ms io_timeout asked of the gateway below:
                # the GATEWAY must be the one that gives up, so its answer (and
                # the DESTROY_LINK after it) arrives on an open socket.
                tcp.settimeout(min(remaining(), 3.0))
                tcp.connect((target_ip, vxi_port))

                def rpc_call(body):
                    hdr = struct.pack('>L', 0x80000000 | len(body))
                    tcp.sendall(hdr + body)
                    hdr_r = tcp.recv(4)
                    if len(hdr_r) < 4: return None
                    rlen = struct.unpack('>L', hdr_r)[0] & 0x7FFFFFFF
                    res = b''
                    while len(res) < rlen:
                        chunk = tcp.recv(rlen - len(res))
                        if not chunk: break
                        res += chunk
                    return res

                # The link is created to the device the RESOURCE names, never
                # a blanket `inst0`. Asking `inst0` on behalf of
                # `TCPIP::<lan instrument>::gpib7,1::INSTR` got the LAN
                # instrument's own answer, and a 33220A was published as a
                # GPIB device at an address it never had. On a real gateway
                # `inst0` is refused, so this also never lied for them.
                dm = re.match(r'TCPIP[0-9]*::[^:]+::([^:]+)::INSTR$', resource, re.I)
                device_name = (dm.group(1) if dm else 'inst0').encode()
                padded = device_name + b'\0' * ((4 - len(device_name) % 4) % 4)
                cl = struct.pack('>LLLLLLLLLL', 1, 0, 2, 395183, 1, 10, 0, 0, 0, 0)
                cl += struct.pack('>LLLL', 0, 0, 2000, len(device_name)) + padded
                r_cl = rpc_call(cl)
                r_dr = None
                if r_cl and len(r_cl) >= 32:
                    vlen = struct.unpack('>L', r_cl[16:20])[0]
                    base = 20 + ((vlen + 3) // 4) * 4
                    link_id = struct.unpack('>l', r_cl[base+8:base+12])[0]
                    # EVERY PATH OUT DESTROYS THE LINK. A read that timed out
                    # used to raise straight past DESTROY_LINK and leave the
                    # link open on the E5810 for its whole LAN keepalive.
                    try:
                        dw = struct.pack('>LLLLLLLLLL', 2, 0, 2, 395183, 1, 11, 0, 0, 0, 0)
                        dw += struct.pack('>lLLLL', link_id, 1000, 1000, 8, 6) + b'*IDN?\n\0\0'
                        rpc_call(dw)
                        dr = struct.pack('>LLLLLLLLLL', 3, 0, 2, 395183, 1, 12, 0, 0, 0, 0)
                        dr += struct.pack('>lLLLLl', link_id, 1024, 1000, 1000, 0, 10)
                        r_dr = rpc_call(dr)
                    finally:
                        try:
                            dl = struct.pack('>LLLLLLLLLLl', 4, 0, 2, 395183, 1, 23, 0, 0, 0, 0, link_id)
                            rpc_call(dl)
                        except Exception:
                            pass
                tcp.close()

                if r_dr and len(r_dr) >= 32:
                    vlen2 = struct.unpack('>L', r_dr[16:20])[0]
                    base2 = 20 + ((vlen2 + 3) // 4) * 4
                    dlen = struct.unpack('>L', r_dr[base2+12:base2+16])[0]
                    raw_str = r_dr[base2+16:base2+16+dlen].decode('utf-8', errors='ignore').strip()
                    if raw_str:
                        parts = [p.strip() for p in raw_str.split(',')]
                        print(json.dumps({
                            "manufacturer": parts[0] if len(parts) > 0 else 'Unknown',
                            "model": parts[1] if len(parts) > 1 else 'Unknown',
                            "serial": parts[2] if len(parts) > 2 else '',
                            "firmware": parts[3] if len(parts) > 3 else '',
                            "raw_idn": raw_str
                        }))
                        sys.exit(0)
        except Exception:
            pass

    if 'error creating link: 3' in err_str or 'VI_ERROR_IO' in err_str:
        try:
            import re, socket
            m = re.search(r'TCPIP[0-9]*::([0-9.]+)::', resource)
            if m:
                s = socket.socket()
                s.settimeout(1.0)
                s.connect((m.group(1), 80))
                s.sendall(b'GET /html/instrumentspage.html?whichbutton=toexpire HTTP/1.1\r\nHost: ' + m.group(1).encode() + b'\r\nConnection: close\r\n\r\n')
                s.recv(512)
                s.close()
        except Exception:
            pass
    print(json.dumps({"error": err_str}))
    if inst is not None:
        try:
            inst.clear()
        except Exception:
            pass
finally:
    if inst is not None:
        try:
            inst.close()
        except Exception:
            pass
"#;

