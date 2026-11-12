// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The VXI-11 client against itself and against a tiny in-test gateway.
//!
//! The fake gateway is the point: every rule in the module header is a
//! failure that happened on a real E5810, and each gets a test that stages it
//! — the late reply, the read that never comes back, the refused link.

use super::*;
use std::net::{TcpListener, UdpSocket};
use std::sync::{Arc, Mutex};

use crate::test_hosts::own_loopback;

fn settings(extra: &str) -> Settings {
    Settings::from_layers(crate::settings::CONFIG_INI, &format!("[visa]\nhost_min_gap_ms = 0\nhost_backoff_ms = 0\nhost_backoff_max_ms = 0\n{extra}")).unwrap()
}

// ── XDR ────────────────────────────────────────────────────────────────────

#[test]
fn xdr_words_are_big_endian_and_opaque_is_padded_to_four() {
    let bytes = XdrWriter::new().u32(0x0102_0304).i32(-2).bool(true).opaque(b"gpib7,5").bytes();
    assert_eq!(&bytes[0..4], &[1, 2, 3, 4]);
    assert_eq!(&bytes[4..8], &(-2i32).to_be_bytes());
    assert_eq!(&bytes[8..12], &[0, 0, 0, 1]);
    assert_eq!(&bytes[12..16], &[0, 0, 0, 7]);
    assert_eq!(&bytes[16..23], b"gpib7,5");
    assert_eq!(&bytes[23..24], &[0], "7 bytes pad to 8");
    assert_eq!(bytes.len(), 24);

    let mut r = XdrReader::new(&bytes);
    assert_eq!(r.u32().unwrap(), 0x0102_0304);
    assert_eq!(r.i32().unwrap(), -2);
    assert_eq!(r.u32().unwrap(), 1);
    assert_eq!(r.opaque().unwrap(), b"gpib7,5");
    assert!(r.rest().is_empty());
    // Exact multiples of four carry no padding.
    assert_eq!(XdrWriter::new().opaque(b"inst").bytes().len(), 8);
    assert_eq!(XdrWriter::new().opaque(b"").bytes().len(), 4);
}

#[test]
fn a_short_or_lying_reply_is_an_error_not_a_panic() {
    assert!(XdrReader::new(&[0, 0]).u32().is_err());
    // Claims 100 bytes of opaque, carries 2.
    let lying = XdrWriter::new().u32(100).bytes();
    let mut with_tail = lying.clone();
    with_tail.extend_from_slice(&[1, 2]);
    assert!(XdrReader::new(&with_tail).opaque().is_err());
    assert!(reply_results(&[0, 0, 0, 1]).is_err());
}

#[test]
fn a_call_carries_program_version_procedure_and_null_auth() {
    let msg = call_message(42, DEVICE_CORE, DEVICE_CORE_VERSION, CREATE_LINK, &[9, 9, 9, 9]);
    let mut r = XdrReader::new(&msg);
    let words: Vec<u32> = (0..10).map(|_| r.u32().unwrap()).collect();
    assert_eq!(words, vec![42, MSG_CALL, RPC_VERSION, 395_183, 1, 10, 0, 0, 0, 0]);
    assert_eq!(r.rest(), &[9, 9, 9, 9]);
    let framed = record(&msg);
    assert_eq!(u32::from_be_bytes(framed[0..4].try_into().unwrap()), LAST_FRAGMENT | msg.len() as u32);
}

/// An accepted reply: xid, REPLY, MSG_ACCEPTED, a verifier, SUCCESS, results.
fn reply(xid: u32, results: &[u8]) -> Vec<u8> {
    let mut m = XdrWriter::new().u32(xid).u32(MSG_REPLY).u32(MSG_ACCEPTED).u32(AUTH_NONE).opaque(b"verf").u32(ACCEPT_SUCCESS).bytes();
    m.extend_from_slice(results);
    m
}

#[test]
fn reply_results_skip_the_verifier_and_refuse_a_denial() {
    let r = reply(7, &[0, 0, 0, 5]);
    assert_eq!(reply_xid(&r), Some(7));
    assert_eq!(reply_results(&r).unwrap(), &[0, 0, 0, 5]);
    let denied = XdrWriter::new().u32(7).u32(MSG_REPLY).u32(1).u32(0).bytes();
    assert!(matches!(reply_results(&denied), Err(Vxi11Error::Rpc(_))));
    let garbage_args = XdrWriter::new().u32(7).u32(MSG_REPLY).u32(MSG_ACCEPTED).u32(0).opaque(b"").u32(4).bytes();
    assert!(matches!(reply_results(&garbage_args), Err(Vxi11Error::Rpc(_))));
}

#[test]
fn a_device_error_says_what_it_means() {
    let stuck = Vxi11Error::Device { op: "create_link", code: error_code::DEVICE_NOT_ACCESSIBLE };
    assert!(stuck.suggests_stuck_lock());
    assert_eq!(stuck.to_string(), "create_link error 3");
    assert!(Vxi11Error::Device { op: "read", code: error_code::IO_ERROR }.suggests_stuck_lock());
    assert!(!Vxi11Error::Device { op: "read", code: error_code::IO_TIMEOUT }.suggests_stuck_lock());
    assert!(Vxi11Error::Device { op: "read", code: error_code::IO_TIMEOUT }.is_timeout());
    assert!(!Vxi11Error::TimedOut.suggests_stuck_lock());
}

// ── the fake gateway ───────────────────────────────────────────────────────

/// What the fake does with one call: the frames to send back, in order.
type Script = dyn Fn(u32, u32, &[u8]) -> Vec<Vec<u8>> + Send + Sync;

/// One connection's worth of VXI-11 on `host` (a loopback address). Every procedure called is
/// logged, in order, so a test can see the teardown happened.
fn fake_gateway(host: &str, script: Box<Script>) -> (u16, Arc<Mutex<Vec<u32>>>) {
    let listener = TcpListener::bind((host, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    std::thread::spawn(move || {
        let Ok((mut conn, _)) = listener.accept() else { return };
        loop {
            let mut mark = [0u8; 4];
            if conn.read_exact(&mut mark).is_err() {
                return;
            }
            let len = (u32::from_be_bytes(mark) & FRAGMENT_LENGTH) as usize;
            let mut body = vec![0u8; len];
            if conn.read_exact(&mut body).is_err() {
                return;
            }
            let word = |i: usize| u32::from_be_bytes(body[i * 4..i * 4 + 4].try_into().unwrap());
            let (xid, proc_) = (word(0), word(5));
            seen.lock().unwrap().push(proc_);
            for frame in script(xid, proc_, &body[40..]) {
                if conn.write_all(&frame).is_err() {
                    return;
                }
            }
        }
    });
    (port, log)
}

fn ok_link() -> Vec<u8> {
    XdrWriter::new().i32(0).i32(77).u32(0).u32(1024).bytes()
}

fn ok_error() -> Vec<u8> {
    XdrWriter::new().i32(0).bytes()
}

fn ok_write(n: u32) -> Vec<u8> {
    XdrWriter::new().i32(0).u32(n).bytes()
}

fn read_reply(reason: u32, data: &[u8]) -> Vec<u8> {
    XdrWriter::new().i32(0).u32(reason).opaque(data).bytes()
}

/// A portmapper on `host` (loopback UDP) that says DEVICE_CORE is on `tcp_port`.
fn fake_portmapper(host: &str, tcp_port: u16) -> u16 {
    let socket = UdpSocket::bind((host, 0)).unwrap();
    let port = socket.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut buf = [0u8; 512];
        while let Ok((len, from)) = socket.recv_from(&mut buf) {
            let word = |i: usize| u32::from_be_bytes(buf[i * 4..i * 4 + 4].try_into().unwrap());
            if len < 56 || word(3) != PMAP_PROG || word(5) != PMAPPROC_GETPORT || word(10) != DEVICE_CORE {
                continue;
            }
            let _ = socket.send_to(&reply(word(0), &XdrWriter::new().u32(tcp_port as u32).bytes()), from);
        }
    });
    port
}

/// One `*IDN?` to `gpib7,5` on `host`; `s` says which port (portmapper or
/// fallback) the fake gateway is on.
fn exchange_to(host: &str, s: &Settings, want_reply: bool, clear: bool) -> Result<String, Vxi11Error> {
    let deadline = Instant::now() + s.probe_deadline;
    exchange(
        &Exchange {
            host,
            device: "gpib7,5",
            command: "*IDN?",
            want_reply,
            io_timeout: s.probe_io_timeout,
            deadline,
            clear_on_failure: clear,
        },
        s,
    )
}

#[test]
fn the_portmapper_names_the_core_port() {
    let host = own_loopback();
    let pm = fake_portmapper(&host, 4321);
    assert_eq!(portmapper_getport(&host, pm, Duration::from_millis(500)), Some(4321));
    // Nobody home: no answer, and the caller falls back.
    let silent = UdpSocket::bind((host.as_str(), 0)).unwrap();
    let silent_port = silent.local_addr().unwrap().port();
    assert_eq!(portmapper_getport(&host, silent_port, Duration::from_millis(100)), None);
}

#[test]
fn a_query_creates_writes_reads_and_destroys_the_link() {
    let host = own_loopback();
    let (port, log) = fake_gateway(&host, Box::new(|xid, proc_, args| {
        let r = match proc_ {
            CREATE_LINK => {
                // The device named by the resource, not a blanket inst0.
                assert_eq!(XdrReader::new(&args[12..]).opaque().unwrap(), b"gpib7,5");
                ok_link()
            }
            DEVICE_WRITE => {
                let mut a = XdrReader::new(args);
                assert_eq!(a.i32().unwrap(), 77);
                let (_io, _lock, flags) = (a.u32().unwrap(), a.u32().unwrap(), a.u32().unwrap());
                assert_eq!(flags & FLAG_END, FLAG_END);
                assert_eq!(a.opaque().unwrap(), b"*IDN?\n");
                ok_write(6)
            }
            // Two reads: the reply arrives in two pieces, END on the second.
            DEVICE_READ if xid % 2 == 1 => read_reply(0, b"HEWLETT-PACKARD,34401A,"),
            DEVICE_READ => read_reply(REASON_END, b"0,11-5-2\n"),
            DESTROY_LINK => ok_error(),
            other => panic!("unexpected procedure {other}"),
        };
        vec![record(&reply(xid, &r))]
    }));
    let pm = fake_portmapper(&host, port);
    let s = settings(&format!("portmapper_port = {pm}\n"));
    assert_eq!(exchange_to(&host, &s, true, false).unwrap(), "HEWLETT-PACKARD,34401A,0,11-5-2");
    assert_eq!(*log.lock().unwrap(), vec![CREATE_LINK, DEVICE_WRITE, DEVICE_READ, DEVICE_READ, DESTROY_LINK]);
}

/// THE E5810 BUG, STAGED. The read's answer is preceded by a late reply to
/// the write — same connection, an older xid. It must be skipped, not taken.
#[test]
fn a_late_reply_to_an_earlier_call_is_skipped() {
    let host = own_loopback();
    let (port, _log) = fake_gateway(&host, Box::new(|xid, proc_, _| match proc_ {
        CREATE_LINK => vec![record(&reply(xid, &ok_link()))],
        DEVICE_WRITE => vec![record(&reply(xid, &ok_write(6)))],
        DEVICE_READ => vec![
            record(&reply(xid - 1, &read_reply(REASON_END, b"STALE,WRONG\n"))),
            record(&reply(xid, &read_reply(REASON_END, b"RIGHT,ONE\n"))),
        ],
        _ => vec![record(&reply(xid, &ok_error()))],
    }));
    let s = settings(&format!("vxi11_fallback_port = {port}\nportmapper_timeout_ms = 0\n"));
    assert_eq!(exchange_to(&host, &s, true, false).unwrap(), "RIGHT,ONE");
}

/// A reply split across several record fragments is one reply.
#[test]
fn a_fragmented_reply_is_reassembled() {
    let host = own_loopback();
    let (port, _log) = fake_gateway(&host, Box::new(|xid, proc_, _| {
        let body = match proc_ {
            CREATE_LINK => ok_link(),
            DEVICE_WRITE => ok_write(6),
            DEVICE_READ => read_reply(REASON_END, b"SPLIT,ACROSS,FRAGMENTS\n"),
            _ => ok_error(),
        };
        let whole = reply(xid, &body);
        let (a, b) = whole.split_at(10);
        let mut first = (a.len() as u32).to_be_bytes().to_vec();
        first.extend_from_slice(a);
        let mut last = (LAST_FRAGMENT | b.len() as u32).to_be_bytes().to_vec();
        last.extend_from_slice(b);
        vec![first, last]
    }));
    let s = settings(&format!("vxi11_fallback_port = {port}\nportmapper_timeout_ms = 0\n"));
    assert_eq!(exchange_to(&host, &s, true, false).unwrap(), "SPLIT,ACROSS,FRAGMENTS");
}

/// A read that never comes back: the exchange ends at its deadline — and the
/// link is STILL destroyed, which is the whole reason this client exists.
#[test]
fn a_read_that_never_answers_times_out_and_still_destroys_the_link() {
    let host = own_loopback();
    let (port, log) = fake_gateway(&host, Box::new(|xid, proc_, _| match proc_ {
        CREATE_LINK => vec![record(&reply(xid, &ok_link()))],
        DEVICE_WRITE => vec![record(&reply(xid, &ok_write(6)))],
        DEVICE_READ => vec![],
        _ => vec![record(&reply(xid, &ok_error()))],
    }));
    let s = settings(&format!(
        "vxi11_fallback_port = {port}\nportmapper_timeout_ms = 0\nprobe_deadline_ms = 400\n\
         probe_io_timeout_ms = 100\ngateway_margin_ms = 100\ndestroy_timeout_ms = 500\n"
    ));
    let started = Instant::now();
    let err = exchange_to(&host, &s, true, false).unwrap_err();
    assert!(err.is_timeout(), "{err}");
    assert!(started.elapsed() < s.probe_deadline + s.destroy_timeout, "outlived its deadline: {:?}", started.elapsed());
    assert_eq!(log.lock().unwrap().last(), Some(&DESTROY_LINK));
}

/// pyvisa's habit, kept on its path: a failed exchange clears the device
/// before the teardown.
#[test]
fn a_failed_exchange_clears_the_device_when_asked_to() {
    let host = own_loopback();
    let (port, log) = fake_gateway(&host, Box::new(|xid, proc_, _| {
        let r = match proc_ {
            CREATE_LINK => ok_link(),
            DEVICE_WRITE => ok_write(6),
            DEVICE_READ => XdrWriter::new().i32(error_code::IO_ERROR).u32(0).opaque(b"").bytes(),
            _ => ok_error(),
        };
        vec![record(&reply(xid, &r))]
    }));
    let s = settings(&format!("vxi11_fallback_port = {port}\nportmapper_timeout_ms = 0\n"));
    let err = exchange_to(&host, &s, true, true).unwrap_err();
    assert_eq!(err.to_string(), "read error 17");
    assert_eq!(*log.lock().unwrap(), vec![CREATE_LINK, DEVICE_WRITE, DEVICE_READ, DEVICE_CLEAR, DESTROY_LINK]);
}

/// A refused link has nothing to destroy, and says why in pyvisa's terms.
#[test]
fn a_refused_link_is_reported_and_nothing_is_destroyed() {
    let host = own_loopback();
    let (port, log) = fake_gateway(&host, Box::new(|xid, _, _| {
        vec![record(&reply(xid, &XdrWriter::new().i32(error_code::DEVICE_NOT_ACCESSIBLE).i32(0).u32(0).u32(0).bytes()))]
    }));
    let s = settings(&format!("vxi11_fallback_port = {port}\nportmapper_timeout_ms = 0\n"));
    let err = exchange_to(&host, &s, true, true).unwrap_err();
    assert!(err.suggests_stuck_lock());
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(*log.lock().unwrap(), vec![CREATE_LINK]);
}

/// A write without `?` reads nothing back.
#[test]
fn a_set_is_written_and_not_read() {
    let host = own_loopback();
    let (port, log) = fake_gateway(&host, Box::new(|xid, proc_, _| {
        let r = match proc_ {
            CREATE_LINK => ok_link(),
            DEVICE_WRITE => ok_write(6),
            _ => ok_error(),
        };
        vec![record(&reply(xid, &r))]
    }));
    let s = settings(&format!("vxi11_fallback_port = {port}\nportmapper_timeout_ms = 0\n"));
    assert_eq!(exchange_to(&host, &s, false, false).unwrap(), "");
    assert_eq!(*log.lock().unwrap(), vec![CREATE_LINK, DEVICE_WRITE, DESTROY_LINK]);
}

#[test]
fn invalid_utf8_is_dropped_and_the_terminator_trimmed() {
    assert_eq!(decode_reply(b"  AB\xffC\r\n"), "ABC");
}

#[test]
fn one_exchange_per_gateway_a_second_asker_waits_its_turn_never_past_its_deadline() {
    let first = HostTurn::take("turn-test.gateway", Instant::now() + Duration::from_secs(1)).expect("free");
    // another gateway is not held up
    let other = HostTurn::take("turn-test.other", Instant::now() + Duration::from_millis(50));
    assert!(other.is_ok());
    // the same gateway (any case) waits — and gives up at its deadline, as a timeout
    let t0 = Instant::now();
    let waited = HostTurn::take("TURN-TEST.gateway", Instant::now() + Duration::from_millis(150));
    assert!(matches!(waited, Err(Vxi11Error::TimedOut)));
    assert!(t0.elapsed() >= Duration::from_millis(140));
    // freed, it goes at once
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        drop(first);
    });
    let next = HostTurn::take("turn-test.gateway", Instant::now() + Duration::from_secs(2));
    assert!(next.is_ok());
    releaser.join().unwrap();
}

#[test]
fn the_strap_spaces_exchanges_on_one_host_and_backs_off_after_failures() {
    let strap = Strap { gap: Duration::from_millis(120), backoff: Duration::from_millis(300), backoff_max: Duration::from_millis(500) };
    let far = || Instant::now() + Duration::from_secs(3);
    drop(HostTurn::take_strapped("strap-test.gateway", far(), strap).expect("free"));
    let t0 = Instant::now();
    let mut second = HostTurn::take_strapped("strap-test.gateway", far(), strap).expect("after the gap");
    assert!(t0.elapsed() >= Duration::from_millis(100), "the gap is kept: {:?}", t0.elapsed());
    // a failure: the next asker waits the backoff, and one whose deadline falls inside it gives up at once
    second.failed();
    drop(second);
    let t1 = Instant::now();
    let short = HostTurn::take_strapped("strap-test.gateway", Instant::now() + Duration::from_millis(100), strap);
    assert!(matches!(short, Err(Vxi11Error::TimedOut)));
    assert!(t1.elapsed() < Duration::from_millis(50), "no point waiting past the deadline");
    let third = HostTurn::take_strapped("strap-test.gateway", far(), strap).expect("after the backoff");
    assert!(t1.elapsed() >= Duration::from_millis(280), "backoff kept: {:?}", t1.elapsed());
    drop(third); // a success resets it to the gap
}

#[test]
fn the_backoff_doubles_up_to_its_ceiling() {
    let strap = Strap { gap: Duration::from_millis(250), backoff: Duration::from_secs(2), backoff_max: Duration::from_secs(60) };
    assert_eq!(strap.quiet(0), Duration::from_millis(250));
    assert_eq!(strap.quiet(1), Duration::from_secs(2));
    assert_eq!(strap.quiet(2), Duration::from_secs(4));
    assert_eq!(strap.quiet(5), Duration::from_secs(32));
    assert_eq!(strap.quiet(6), Duration::from_secs(60));
    assert_eq!(strap.quiet(40), Duration::from_secs(60));
}

/// An instrument with an OUTPUT QUEUE that outlives its links, on loopback:
/// every connection shares it, a query's answer lands in it `slow` after the
/// write when the query is `SLOW?` (at once otherwise), a read waits its
/// io_timeout for an answer and says error 15 when none came, and
/// device_clear empties the queue as it stands. Every procedure is logged.
fn fake_instrument(host: &str, slow: Duration) -> (u16, Arc<Mutex<Vec<u32>>>) {
    use std::collections::VecDeque;
    let listener = TcpListener::bind((host, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let log = Arc::new(Mutex::new(Vec::new()));
    let queue: Arc<Mutex<VecDeque<Vec<u8>>>> = Arc::new(Mutex::new(VecDeque::new()));
    let seen = log.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { return };
            let (seen, queue) = (seen.clone(), queue.clone());
            std::thread::spawn(move || loop {
                let mut mark = [0u8; 4];
                if conn.read_exact(&mut mark).is_err() {
                    return;
                }
                let mut body = vec![0u8; (u32::from_be_bytes(mark) & FRAGMENT_LENGTH) as usize];
                if conn.read_exact(&mut body).is_err() {
                    return;
                }
                let word = |i: usize| u32::from_be_bytes(body[i * 4..i * 4 + 4].try_into().unwrap());
                let (xid, proc_) = (word(0), word(5));
                seen.lock().unwrap().push(proc_);
                let mut args = XdrReader::new(&body[40..]);
                let r = match proc_ {
                    CREATE_LINK => ok_link(),
                    DEVICE_WRITE => {
                        let _ = (args.i32(), args.u32(), args.u32(), args.u32());
                        let data = args.opaque().unwrap().to_vec();
                        let answer = if data == b"SLOW?\n" { b"SLOW-ANSWER\n".to_vec() } else { b"FAKE,33210A,MY0,1\n".to_vec() };
                        if data == b"SLOW?\n" {
                            let queue = queue.clone();
                            std::thread::spawn(move || {
                                std::thread::sleep(slow);
                                queue.lock().unwrap().push_back(answer);
                            });
                        } else {
                            queue.lock().unwrap().push_back(answer);
                        }
                        ok_write(data.len() as u32)
                    }
                    DEVICE_READ => {
                        let _ = (args.i32(), args.u32());
                        let io = Duration::from_millis(args.u32().unwrap() as u64);
                        let until = Instant::now() + io;
                        loop {
                            if let Some(a) = queue.lock().unwrap().pop_front() {
                                break read_reply(REASON_END, &a);
                            }
                            if Instant::now() >= until {
                                break XdrWriter::new().i32(error_code::IO_TIMEOUT).u32(0).opaque(b"").bytes();
                            }
                            std::thread::sleep(Duration::from_millis(5));
                        }
                    }
                    DEVICE_CLEAR => {
                        queue.lock().unwrap().clear();
                        ok_error()
                    }
                    _ => ok_error(),
                };
                if conn.write_all(&record(&reply(xid, &r))).is_err() {
                    return;
                }
            });
        }
    });
    (port, log)
}

/// ROAD-3610, STAGED. A query answers after its read gave up (error 15) and
/// after the clear that followed it, so its answer sits in the instrument's
/// output queue. The next question on that instrument must not read it: a
/// failed query leaves the instrument OWING an answer, and the next exchange
/// clears it before it writes. (The 33210A, 2026-11-06: *IDN? → +0, then 1,
/// then the identity.)
#[test]
fn an_answer_that_lands_after_its_read_gave_up_is_never_the_next_questions() {
    let host = own_loopback();
    let (port, log) = fake_instrument(&host, Duration::from_millis(300));
    let s = settings(&format!(
        "vxi11_fallback_port = {port}\nportmapper_timeout_ms = 0\ngateway_margin_ms = 200\ndestroy_timeout_ms = 500\n"
    ));
    let ask = |command: &str| {
        exchange(
            &Exchange {
                host: &host,
                device: "inst0",
                command,
                want_reply: true,
                io_timeout: Duration::from_millis(100),
                deadline: Instant::now() + Duration::from_secs(2),
                clear_on_failure: true,
            },
            &s,
        )
    };
    let slow = ask("SLOW?").unwrap_err();
    assert!(slow.is_timeout(), "{slow}");
    std::thread::sleep(Duration::from_millis(400)); // the late answer is in the queue now
    assert_eq!(ask("*IDN?").unwrap(), "FAKE,33210A,MY0,1", "the late answer was taken as this one's");
    // Owed once, cleared once: the exchange after is plain again.
    let before = log.lock().unwrap().len();
    assert_eq!(ask("*IDN?").unwrap(), "FAKE,33210A,MY0,1");
    assert_eq!(log.lock().unwrap()[before..], [CREATE_LINK, DEVICE_WRITE, DEVICE_READ, DESTROY_LINK]);
}

/// 🐞 RETRY WITH DEBUG (2026-11-11): a traced exchange says every step, in
/// order, with the bytes that went out and the code that came back — the
/// owner's `write error 15` row, as the gateway would answer it.
#[test]
fn a_traced_exchange_says_each_wire_step_in_order() {
    let host = own_loopback();
    let (port, _log) = fake_gateway(&host, Box::new(|xid, proc_, _| {
        let r = match proc_ {
            CREATE_LINK => ok_link(),
            DEVICE_WRITE => XdrWriter::new().i32(error_code::IO_TIMEOUT).u32(0).bytes(),
            _ => ok_error(),
        };
        vec![record(&reply(xid, &r))]
    }));
    let s = settings(&format!("vxi11_fallback_port = {port}\nportmapper_timeout_ms = 0\n"));
    let t = crate::trace::start("retry-1", Box::new(|_| {}));
    let err = exchange_to(&host, &s, false, true).unwrap_err();
    let steps = t.finish();
    assert_eq!(err.to_string(), "write error 15");
    let names: Vec<&str> = steps.iter().map(|s| s["step"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["host_turn", "portmapper", "connect", "create_link", "device_write", "device_clear", "destroy_link"]);
    let write = &steps[4];
    assert_eq!(write["code"], 15);
    assert!(write["wire"].as_str().unwrap().ends_with("\\n"), "the terminator is visible: {write}");
    assert!(write["meaning"].as_str().unwrap().contains("I/O timeout"));
    assert_eq!(steps[1]["fallback"], true);
    assert!(steps.windows(2).all(|w| w[0]["seq"].as_u64() < w[1]["seq"].as_u64()));
    // Off again: nothing is kept for the next exchange.
    let _ = exchange_to(&host, &s, false, true);
    assert!(!crate::trace::on());
}

// ── ROAD-3723: one hung address on a shared gateway ───────────────────────

#[test]
fn one_failing_address_backs_off_alone_and_the_gateways_other_addresses_go_on() {
    let strap = Strap { gap: Duration::from_millis(20), backoff: Duration::from_millis(400), backoff_max: Duration::from_millis(800) };
    let host = "isolate-test.gateway";
    let soon = || Instant::now() + Duration::from_millis(150);
    let mut hung = HostTurn::take_for(host, Some("gpib7,30"), soon(), strap).expect("free");
    hung.address_failed();
    drop(hung);
    // the scope on the same gateway goes after the gap, not the backoff
    let t0 = Instant::now();
    drop(HostTurn::take_for(host, Some("gpib7,6"), soon(), strap).expect("another address is not held up"));
    assert!(t0.elapsed() < Duration::from_millis(120), "waited {:?}", t0.elapsed());
    // the hung address itself gives up at once inside its backoff
    let t1 = Instant::now();
    assert!(matches!(HostTurn::take_for(host, Some("GPIB7,30"), soon(), strap), Err(Vxi11Error::TimedOut)));
    assert!(t1.elapsed() < Duration::from_millis(50), "no point waiting: {:?}", t1.elapsed());
    // and once its backoff is over it is asked again; a success forgives it
    drop(HostTurn::take_for(host, Some("gpib7,30"), Instant::now() + Duration::from_secs(2), strap).expect("after its backoff"));
    drop(HostTurn::take_for(host, Some("gpib7,30"), soon(), strap).expect("forgiven"));
    // a GATEWAY failure still quiets every address on it
    let mut gw = HostTurn::take_for(host, Some("gpib7,16"), soon(), strap).expect("free");
    gw.failed();
    drop(gw);
    assert!(matches!(HostTurn::take_for(host, Some("gpib7,23"), soon(), strap), Err(Vxi11Error::TimedOut)));
}

/// A gateway with many connections and an ABORT CHANNEL, on `host`: a link
/// to `gpib7,30` writes, then its read never comes back until a device_abort
/// arrives on the abort port (then it answers error 23, as an E5810 does);
/// every other address answers `*IDN?` at once. Logs (connection, procedure).
fn fake_shared_gateway(host: &str) -> (u16, Arc<Mutex<Vec<(usize, u32)>>>) {
    use std::sync::Condvar;
    let core = TcpListener::bind((host, 0)).unwrap();
    let abort = TcpListener::bind((host, 0)).unwrap();
    let (port, abort_port) = (core.local_addr().unwrap().port(), abort.local_addr().unwrap().port());
    let log = Arc::new(Mutex::new(Vec::new()));
    let aborted = Arc::new((Mutex::new(false), Condvar::new()));
    fn read_call(conn: &mut TcpStream) -> Option<Vec<u8>> {
        let mut mark = [0u8; 4];
        conn.read_exact(&mut mark).ok()?;
        let mut body = vec![0u8; (u32::from_be_bytes(mark) & FRAGMENT_LENGTH) as usize];
        conn.read_exact(&mut body).ok()?;
        Some(body)
    }
    let word = |b: &[u8], i: usize| u32::from_be_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
    {
        let (log, aborted) = (log.clone(), aborted.clone());
        std::thread::spawn(move || {
            for mut conn in abort.incoming().flatten() {
                while let Some(body) = read_call(&mut conn) {
                    log.lock().unwrap().push((usize::MAX, word(&body, 5)));
                    assert_eq!((word(&body, 3), word(&body, 5)), (DEVICE_ASYNC, DEVICE_ABORT));
                    *aborted.0.lock().unwrap() = true;
                    aborted.1.notify_all();
                    let _ = conn.write_all(&record(&reply(word(&body, 0), &ok_error())));
                }
            }
        });
    }
    {
        let log = log.clone();
        std::thread::spawn(move || {
            for (n, conn) in core.incoming().flatten().enumerate() {
                let (log, aborted) = (log.clone(), aborted.clone());
                std::thread::spawn(move || {
                    let mut conn = conn;
                    let mut device = String::new();
                    while let Some(body) = read_call(&mut conn) {
                        let (xid, proc_) = (word(&body, 0), word(&body, 5));
                        log.lock().unwrap().push((n, proc_));
                        let args = &body[40..];
                        let r = match proc_ {
                            CREATE_LINK => {
                                let len = word(args, 3) as usize;
                                device = String::from_utf8_lossy(&args[16..16 + len]).into_owned();
                                XdrWriter::new().i32(0).i32(n as i32).u32(abort_port as u32).u32(1024).bytes()
                            }
                            DEVICE_WRITE => ok_write(6),
                            DEVICE_READ if device == "gpib7,30" => {
                                let (lock, cvar) = &*aborted;
                                let mut done = lock.lock().unwrap();
                                while !*done {
                                    let (g, t) = cvar.wait_timeout(done, Duration::from_secs(5)).unwrap();
                                    done = g;
                                    if t.timed_out() {
                                        break;
                                    }
                                }
                                *done = false;
                                XdrWriter::new().i32(23).u32(0).opaque(b"").bytes()
                            }
                            DEVICE_READ => read_reply(REASON_END, b"HEWLETT-PACKARD,54642D,0,1\n"),
                            _ => ok_error(),
                        };
                        if conn.write_all(&record(&reply(xid, &r))).is_err() {
                            return;
                        }
                    }
                });
            }
        });
    }
    (port, log)
}

/// THE 66000A AT GPIB 30, STAGED (ROAD-3723). Its read hangs past our socket's
/// wait; the client aborts it on the abort channel (so the clear and the
/// teardown are answered at once), only gpib7,30 backs off, and the scope at
/// gpib7,6 on the same gateway is asked — and answers — inside that backoff.
#[test]
fn a_hung_address_is_aborted_and_isolated_the_scope_beside_it_still_answers() {
    let host = own_loopback();
    let (port, log) = fake_shared_gateway(&host);
    let s = Settings::from_layers(crate::settings::CONFIG_INI, &format!(
        "[visa]\nhost_min_gap_ms = 0\nhost_backoff_ms = 3000\nhost_backoff_max_ms = 3000\n\
         vxi11_fallback_port = {port}\nportmapper_timeout_ms = 0\ngateway_margin_ms = 100\ndestroy_timeout_ms = 1500\n"
    )).unwrap();
    let ask = |device: &str, budget_ms: u64| {
        exchange(&Exchange {
            host: &host, device, command: "*IDN?", want_reply: true,
            io_timeout: Duration::from_millis(100), deadline: Instant::now() + Duration::from_millis(budget_ms),
            clear_on_failure: true,
        }, &s)
    };
    let t0 = Instant::now();
    let err = ask("gpib7,30", 400).unwrap_err();
    assert!(matches!(err, Vxi11Error::TimedOut), "{err}");
    // aborted, so the clear and destroy did not each wait out destroy_timeout
    assert!(t0.elapsed() < Duration::from_millis(1200), "teardown queued behind the hang: {:?}", t0.elapsed());
    let hung: Vec<u32> = log.lock().unwrap().iter().map(|(_, p)| *p).collect();
    assert_eq!(hung, vec![CREATE_LINK, DEVICE_WRITE, DEVICE_READ, DEVICE_ABORT, DEVICE_CLEAR, DESTROY_LINK]);
    // the scope beside it, inside the 3 s backoff the old host-wide strap imposed
    let t1 = Instant::now();
    assert_eq!(ask("gpib7,6", 600).expect("the scope answers"), "HEWLETT-PACKARD,54642D,0,1");
    assert!(t1.elapsed() < Duration::from_millis(300), "{:?}", t1.elapsed());
    // the hung address is left alone: refused at once, nothing sent
    let before = log.lock().unwrap().len();
    assert!(matches!(ask("gpib7,30", 600), Err(Vxi11Error::TimedOut)));
    assert_eq!(log.lock().unwrap().len(), before, "nothing was sent to the address in its backoff");
}

// ── ROAD-3732: a gateway that drops every link is the gateway's fault ─────

/// A gateway on `host` that takes every connection and closes it at once,
/// as when every link on an E5810 closes in the same second.
fn fake_gateway_closing_every_link(host: &str) -> u16 {
    let listener = TcpListener::bind((host, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        while let Ok((conn, _)) = listener.accept() {
            drop(conn);
        }
    });
    port
}

fn ask(host: &str, device: &str, s: &Settings) -> Result<String, Vxi11Error> {
    exchange(
        &Exchange { host, device, command: "*IDN?", want_reply: true, io_timeout: s.probe_io_timeout,
                    deadline: Instant::now() + s.probe_deadline, clear_on_failure: true },
        s,
    )
}

#[test]
fn every_link_closed_by_the_gateway_blames_the_gateway_for_every_unit_and_a_hung_unit_blames_only_itself() {
    let host = own_loopback();
    let port = fake_gateway_closing_every_link(&host);
    // a backoff longer than the deadline: units asked after the first are
    // refused inside the GATEWAY's backoff — still the gateway's fault
    let s = Settings::from_layers(crate::settings::CONFIG_INI, &format!(
        "[visa]\nhost_min_gap_ms = 0\nhost_backoff_ms = 2000\nhost_backoff_max_ms = 2000\n\
         vxi11_fallback_port = {port}\nportmapper_timeout_ms = 0\nprobe_deadline_ms = 400\nprobe_io_timeout_ms = 100\n")).unwrap();
    for device in ["gpib7,30", "gpib7,6", "gpib7,16", "gpib7,11"] {
        assert!(ask(&host, device, &s).is_err(), "{device} answered a gateway that closes every link");
        assert_eq!(take_gateway_failure().as_deref(), Some(host.as_str()), "{device}: not blamed on its gateway");
        assert_eq!(take_gateway_failure(), None, "taken once");
    }

    // a link made, then the unit went quiet: the unit's fault, not the
    // gateway's (another gateway: the first one is in its 2 s backoff)
    let host = own_loopback();
    let (port, _log) = fake_gateway(&host, Box::new(|xid, proc_, _| match proc_ {
        CREATE_LINK => vec![record(&reply(xid, &ok_link()))],
        DEVICE_WRITE => vec![record(&reply(xid, &ok_write(6)))],
        DEVICE_READ => vec![],
        _ => vec![record(&reply(xid, &ok_error()))],
    }));
    let s = settings(&format!(
        "vxi11_fallback_port = {port}\nportmapper_timeout_ms = 0\nprobe_deadline_ms = 400\n\
         probe_io_timeout_ms = 100\ngateway_margin_ms = 100\ndestroy_timeout_ms = 500\n"
    ));
    assert!(exchange_to(&host, &s, true, false).unwrap_err().is_timeout());
    assert_eq!(take_gateway_failure(), None, "a hung unit is not its gateway's fault");
}
