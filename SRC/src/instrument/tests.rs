// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Unit tests for [`crate::instrument`].

use super::*;
use crate::test_hosts::own_loopback;

#[test]
fn resources_name_their_transport() {
    assert_eq!(
        parse_resource("TCPIP::44.44.44.155::INSTR"),
        Resource::Vxi11 { host: "44.44.44.155".into(), device: "inst0".into(), explicit_device: false }
    );
    assert_eq!(
        parse_resource("tcpip0::44.44.44.222::gpib7,5::instr"),
        Resource::Vxi11 { host: "44.44.44.222".into(), device: "gpib7,5".into(), explicit_device: true }
    );
    assert_eq!(
        parse_resource("TCPIP::44.44.44.161::5555::SOCKET"),
        Resource::Socket { host: "44.44.44.161".into(), port: 5555 }
    );
    assert_eq!(
        parse_resource("ASRL/dev/ttyUSB0::INSTR"),
        Resource::Serial { path: "/dev/ttyUSB0".into() }
    );
    // A numeric device stays on the old pyvisa path.
    assert!(matches!(
        parse_resource("TCPIP::10.0.0.1::7::INSTR"),
        Resource::Vxi11 { explicit_device: false, .. }
    ));
}

#[test]
fn what_this_image_cannot_speak_says_so() {
    for r in ["GPIB0::10::INSTR"] {
        let Resource::Unsupported { reason } = parse_resource(r) else { panic!("{r} parsed") };
        assert!(reason.contains("this image does not carry"), "{reason}");
    }
    for r in ["", "TCPIP::::INSTR", "TCPIPX::1.2.3.4::INSTR", "TCPIP::1.2.3.4::0::SOCKET",
              "TCPIP::1.2.3.4::web::SOCKET", "TCPIP::1.2.3.4", "ASRL::INSTR"] {
        assert!(matches!(parse_resource(r), Resource::Unsupported { .. }), "{r}");
    }
}

#[test]
fn an_idn_reply_splits_into_the_probe_record() {
    let r = idn_record(" Agilent Technologies,33210A,MY48000299,1.03-1.01-2.00-52-00\n");
    assert_eq!(r["manufacturer"], "Agilent Technologies");
    assert_eq!(r["model"], "33210A");
    assert_eq!(r["serial"], "MY48000299");
    assert_eq!(r["firmware"], "1.03-1.01-2.00-52-00");
    assert_eq!(r["raw_idn"], "Agilent Technologies,33210A,MY48000299,1.03-1.01-2.00-52-00");
    // Short answers fill what is missing exactly as the Python probe did.
    let r = idn_record("HEWLETT-PACKARD,34401A");
    assert_eq!((r["serial"].as_str(), r["firmware"].as_str()), (Some(""), Some("")));
    let r = idn_record("HP3235A");
    assert_eq!(r["manufacturer"], "HP3235A");
    assert_eq!(r["model"], "Unknown");
}

#[test]
fn an_error_queue_reply_is_never_an_identity() {
    for reply in ["+0,\"No error\"", "-113,\"Undefined header\"", "-410,\"Query INTERRUPTED\"", "+16"] {
        assert!(crate::pyvisa_wrapper::error_code(reply).is_some(), "{reply}");
    }
    assert!(crate::pyvisa_wrapper::error_code("HEWLETT-PACKARD,34401A,0,11-5-3").is_none());
    assert!(crate::pyvisa_wrapper::is_error_queue_reply("+0,\"No error\""));
    assert!(!crate::pyvisa_wrapper::is_error_queue_reply("196000000"));
}

#[test]
fn an_unsupported_resource_is_an_error_record_not_silence() {
    let s = crate::settings::Settings::from_ini(crate::settings::CONFIG_INI).unwrap();
    let r = probe_idn("USB0::0x1AB1::0x04CE::NOPE::INSTR", &s);
    assert!(r["error"].as_str().unwrap().contains("no such USB instrument"));
    assert!(write("GPIB0::10::INSTR", "*RST", &s).unwrap_err().contains("linux-gpib"));
}

/// A raw SCPI instrument on loopback: the command arrives newline
/// terminated, and the reply is read to its first newline.
#[test]
fn a_socket_query_is_one_line_each_way() {
    let host = own_loopback();
    let listener = std::net::TcpListener::bind((host.as_str(), 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        let mut got = Vec::new();
        let mut b = [0u8; 1];
        while !got.ends_with(b"\n") {
            conn.read_exact(&mut b).unwrap();
            got.push(b[0]);
        }
        conn.write_all(b"RIGOL TECHNOLOGIES,DS1054Z,DS1ZA000,00.04.04\nleftover").unwrap();
        got
    });
    let s = crate::settings::Settings::from_ini(crate::settings::CONFIG_INI).unwrap();
    let reply = probe_idn(&format!("TCPIP::{host}::{port}::SOCKET"), &s);
    assert_eq!(server.join().unwrap(), b"*IDN?\n");
    assert_eq!(reply["model"], "DS1054Z");
    assert_eq!(reply["raw_idn"], "RIGOL TECHNOLOGIES,DS1054Z,DS1ZA000,00.04.04");
}

/// After a refused query the queue is drained to its `+0` and nothing past
/// it; an instrument that answers nothing is an `Err`, not an empty queue.
#[test]
fn a_refusal_is_read_back_from_the_error_queue() {
    let host = own_loopback();
    let listener = std::net::TcpListener::bind((host.as_str(), 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let mut asked = Vec::new();
        for answer in ["-113,\"Undefined header\"", "-221,\"Settings conflict\"", "+0,\"No error\""] {
            let (mut conn, _) = listener.accept().unwrap();
            let mut got = Vec::new();
            let mut b = [0u8; 1];
            while !got.ends_with(b"\n") {
                conn.read_exact(&mut b).unwrap();
                got.push(b[0]);
            }
            asked.push(String::from_utf8(got).unwrap());
            conn.write_all(format!("{answer}\n").as_bytes()).unwrap();
        }
        asked
    });
    let s = crate::settings::Settings::from_ini(crate::settings::CONFIG_INI).unwrap();
    let q = read_error_queue(&format!("TCPIP::{host}::{port}::SOCKET"), &s).unwrap();
    assert_eq!(q, vec!["-113,\"Undefined header\"", "-221,\"Settings conflict\""]);
    assert!(server.join().unwrap().iter().all(|c| c == &format!("{}\n", s.error_query)));

    // Nothing listening: the error query fails too, and says so.
    let dead = std::net::TcpListener::bind((host.as_str(), 0)).unwrap();
    let port = dead.local_addr().unwrap().port();
    drop(dead);
    assert!(read_error_queue(&format!("TCPIP::{host}::{port}::SOCKET"), &s).is_err());
}

/// A raw-socket instrument whose OUTPUT QUEUE outlives its connections:
/// `SLOW?` answers `slow` after it is asked (anything else at once), and an
/// answer goes to the connection open when it lands — or, none being open,
/// waits for the next one and is sent the moment it connects.
fn slow_socket_instrument(host: &str, slow: Duration) -> u16 {
    slow_socket_instrument_on(host, slow).0
}

/// The same instrument with a Keysight-style LAN CONTROL CONNECTION: `DCL\n`
/// there empties its output queue (a slow answer still on its way is
/// dropped too) and says `DCL\n` back. Returns (data port, control port,
/// how many DCLs it has had).
fn slow_socket_instrument_with_control(host: &str, slow: Duration) -> (u16, u16, std::sync::Arc<std::sync::atomic::AtomicU32>) {
    use std::sync::atomic::{AtomicU32, Ordering};
    let (port, state) = slow_socket_instrument_on(host, slow);
    let control = std::net::TcpListener::bind((host, 0)).unwrap();
    let control_port = control.local_addr().unwrap().port();
    let dcls = std::sync::Arc::new(AtomicU32::new(0));
    let counted = dcls.clone();
    std::thread::spawn(move || {
        for conn in control.incoming() {
            let Ok(mut conn) = conn else { return };
            let mut line = Vec::new();
            let mut b = [0u8; 1];
            while let Ok(1) = conn.read(&mut b) {
                line.push(b[0]);
                if line == b"DCL\n" {
                    let mut st = state.lock().unwrap();
                    st.0.clear();
                    st.2 += 1;
                    counted.fetch_add(1, Ordering::SeqCst);
                    let _ = conn.write_all(b"DCL\n");
                    line.clear();
                }
            }
        }
    });
    (port, control_port, dcls)
}

type FakeState = std::sync::Arc<std::sync::Mutex<(std::collections::VecDeque<Vec<u8>>, u32, u32)>>;

fn slow_socket_instrument_on(host: &str, slow: Duration) -> (u16, FakeState) {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};
    // `host` is the test's own loopback address (ROAD-3779): its own host's
    // turn, so these slow exchanges never hold up the other tests' (the turn
    // is per host).
    let listener = std::net::TcpListener::bind((host, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    // (answers waiting, the open connection's number or 0, DCLs so far)
    let state: FakeState = Arc::new(Mutex::new((VecDeque::new(), 0, 0)));
    let returned = state.clone();
    std::thread::spawn(move || {
        for (n, conn) in (1u32..).zip(listener.incoming()) {
            let Ok(conn) = conn else { return };
            state.lock().unwrap().1 = n;
            let (reader_state, writer_state) = (state.clone(), state.clone());
            let mut writer = conn.try_clone().unwrap();
            std::thread::spawn(move || loop {
                {
                    let mut st = writer_state.lock().unwrap();
                    if st.1 != n {
                        return;
                    }
                    if let Some(a) = st.0.pop_front() {
                        let _ = writer.write_all(&a);
                    }
                }
                std::thread::sleep(Duration::from_millis(2));
            });
            std::thread::spawn(move || {
                let mut conn = conn;
                let mut line = Vec::new();
                let mut b = [0u8; 1];
                loop {
                    match conn.read(&mut b) {
                        Ok(1) => line.push(b[0]),
                        _ => {
                            let mut st = reader_state.lock().unwrap();
                            if st.1 == n {
                                st.1 = 0;
                            }
                            return;
                        }
                    }
                    if line.ends_with(b"\n") {
                        let slow_one = line == b"SLOW?\n";
                        let answer = if slow_one { b"SLOW-ANSWER\n".to_vec() } else { b"FAKE,33210A,MY0,1\n".to_vec() };
                        let st = reader_state.clone();
                        let cleared_at_ask = st.lock().unwrap().2;
                        std::thread::spawn(move || {
                            if slow_one {
                                std::thread::sleep(slow);
                            }
                            let mut st = st.lock().unwrap();
                            if st.2 == cleared_at_ask {
                                st.0.push_back(answer);
                            }
                        });
                        line.clear();
                    }
                }
            });
        }
    });
    (port, returned)
}

fn ask_socket(host: &str, port: u16, command: &str, s: &Settings) -> Result<String, String> {
    socket_exchange(host, port, command, true, Duration::from_millis(100), Instant::now() + Duration::from_secs(3), s)
}

/// ROAD-3610, a slow answer: the read that timed out keeps reading for
/// `late_answer_grace`, so the answer is taken by the question that asked
/// for it — never left for the next connection.
#[test]
fn a_socket_query_answered_late_is_read_by_the_one_that_asked() {
    let host = own_loopback();
    let port = slow_socket_instrument(&host, Duration::from_millis(300));
    let s = Settings::from_layers(crate::settings::CONFIG_INI, "[visa]\nlate_answer_grace_ms = 600\n").unwrap();
    assert_eq!(ask_socket(&host, port, "SLOW?", &s).unwrap(), "SLOW-ANSWER");
    assert_eq!(ask_socket(&host, port, "*IDN?", &s).unwrap(), "FAKE,33210A,MY0,1");
}

/// ROAD-3610, an answer later still: past the grace too, it lands in the
/// instrument's queue and arrives on the NEXT connection — which flushes
/// it before writing, so `*IDN?` reads the identity, not `SLOW-ANSWER`.
#[test]
fn an_answer_left_in_the_queue_is_flushed_before_the_next_socket_question() {
    let host = own_loopback();
    let port = slow_socket_instrument(&host, Duration::from_millis(300));
    let s = Settings::from_layers(crate::settings::CONFIG_INI, "[visa]\nlate_answer_grace_ms = 50\n").unwrap();
    assert!(ask_socket(&host, port, "SLOW?", &s).is_err());
    std::thread::sleep(Duration::from_millis(400)); // landed, nobody connected: queued
    assert_eq!(ask_socket(&host, port, "*IDN?", &s).unwrap(), "FAKE,33210A,MY0,1", "the late answer was taken as this one's");
    assert_eq!(ask_socket(&host, port, "*IDN?", &s).unwrap(), "FAKE,33210A,MY0,1");
}

/// ROAD-3673: a unit whose model declares a LAN control port is sent DCL
/// there when a socket query gives up past its grace — its late answer is
/// cleared at the unit, so the next question neither reads nor has to
/// flush it. The DCL is in the trace.
#[test]
fn a_socket_query_that_gives_up_sends_dcl_on_the_control_port() {
    let host = own_loopback();
    use std::sync::atomic::Ordering;
    let (port, control, dcls) = slow_socket_instrument_with_control(&host, Duration::from_millis(300));
    let resource = format!("TCPIP::{host}::{port}::SOCKET");
    learn_control_port(&resource, Some(control));
    let s = Settings::from_layers(crate::settings::CONFIG_INI, "[visa]\nlate_answer_grace_ms = 50\n").unwrap();
    let t = crate::trace::start("road-3673", Box::new(|_| {}));
    assert!(write_bytes_within(&resource, "SLOW?", Duration::from_millis(100), &s).is_err());
    let steps = t.finish();
    assert_eq!(dcls.load(Ordering::SeqCst), 1, "giving up sent one DCL");
    let dcl = steps.iter().find(|s| s["step"] == "dcl").expect("the DCL is traced");
    assert_eq!(dcl["ok"], true);
    assert_eq!(dcl["said"], "DCL");
    std::thread::sleep(Duration::from_millis(400)); // the slow answer would have landed by now
    let t = crate::trace::start("road-3673-next", Box::new(|_| {}));
    let raw = write_bytes_within(&resource, "*IDN?", Duration::from_millis(500), &s).unwrap();
    let steps = t.finish();
    assert_eq!(vxi11::decode_reply(&raw), "FAKE,33210A,MY0,1");
    let flush = steps.iter().find(|s| s["step"] == "flush").unwrap();
    assert_eq!(flush["stale_bytes"], 0, "the DCL cleared it at the unit: nothing left to flush");
    learn_control_port(&resource, None);
}

/// A model without a declared control port keeps today's path: no DCL
/// is tried (no second connection), the grace and the next flush only.
#[test]
fn a_model_without_a_control_port_is_never_sent_dcl() {
    let host = own_loopback();
    use std::sync::atomic::Ordering;
    let (port, _control, dcls) = slow_socket_instrument_with_control(&host, Duration::from_millis(300));
    let resource = format!("TCPIP::{host}::{port}::SOCKET");
    learn_model(&resource, "33220A"); // knownDevices.json declares none for it
    let s = Settings::from_layers(crate::settings::CONFIG_INI, "[visa]\nlate_answer_grace_ms = 50\n").unwrap();
    assert!(write_bytes_within(&resource, "SLOW?", Duration::from_millis(100), &s).is_err());
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(write_bytes_within(&resource, "*IDN?", Duration::from_millis(500), &s).map(|r| vxi11::decode_reply(&r)).unwrap(), "FAKE,33210A,MY0,1");
    assert_eq!(dcls.load(Ordering::SeqCst), 0);
    learn_model(&format!("TCPIP::{host}::INSTR"), "33220A"); // a VXI-11 resource is never remembered
    assert_eq!(socket_control_port(&host, port), None);
}

/// 🐞 RETRY WITH DEBUG: a traced socket query says the flush, the bytes
/// written (terminator and all), each read and the late answer's grace,
/// and write_bytes_within names the link it went over.
#[test]
fn a_traced_socket_query_says_flush_write_reads_and_its_link() {
    let host = own_loopback();
    let port = slow_socket_instrument(&host, Duration::from_millis(0));
    let s = Settings::from_ini(crate::settings::CONFIG_INI).unwrap();
    let t = crate::trace::start("retry-2", Box::new(|_| {}));
    let raw = write_bytes_within(&format!("TCPIP::{host}::{port}::SOCKET"), "*IDN?", Duration::from_millis(500), &s).unwrap();
    let steps = t.finish();
    assert_eq!(vxi11::decode_reply(&raw), "FAKE,33210A,MY0,1");
    let names: Vec<&str> = steps.iter().map(|s| s["step"].as_str().unwrap()).collect();
    assert_eq!(names.first(), Some(&"exchange"));
    assert_eq!(names.last(), Some(&"exchange_end"));
    for want in ["connect", "flush", "socket_write", "socket_read"] {
        assert!(names.contains(&want), "{want} missing from {names:?}");
    }
    assert_eq!(steps[0]["transport"], "socket");
    assert_eq!(steps[0]["link"], format!("socket:{host}:{port}"));
    let wrote = steps.iter().find(|s| s["step"] == "socket_write").unwrap();
    assert_eq!(wrote["wire"], "*IDN?\\n");
    assert_eq!(steps.last().unwrap()["ok"], true);
}

#[test]
fn a_gpib_device_name_is_its_address() {
    assert_eq!(gpib_address("gpib7,30,2").unwrap(), json!({"board": 7, "primary": 30, "secondary": 2}));
    assert_eq!(gpib_address("gpib0,5").unwrap()["secondary"], Value::Null);
    assert!(gpib_address("inst0").is_none());
}
