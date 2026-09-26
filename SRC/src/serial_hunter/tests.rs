// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Everything here is hardware-free on purpose.
//!
//! The parts of serial discovery that can be got wrong silently are the parts
//! that do not touch a port: what counts as an identity, what order the ladder
//! walks, and which key a cached rung is filed under. A test that needed a DMM
//! plugged in would not run on CI and would not have caught any of those.

use super::*;

#[test]
fn scpi_identity_splits_into_four_fields() {
    let idn = Idn::parse("HEWLETT-PACKARD,34401A,0,11-5-3");
    assert_eq!(idn.manufacturer, "HEWLETT-PACKARD");
    assert_eq!(idn.model, "34401A");
    assert_eq!(idn.serial, "0");
    assert_eq!(idn.firmware, "11-5-3");
}

#[test]
fn identity_tolerates_whitespace_and_trailing_nulls() {
    let idn = Idn::parse("  AGILENT TECHNOLOGIES , 54641D , MY42000785 , A.02.20 \0\0");
    assert_eq!(idn.manufacturer, "AGILENT TECHNOLOGIES");
    assert_eq!(idn.model, "54641D");
    assert_eq!(idn.firmware, "A.02.20");
}

#[test]
fn non_scpi_identity_survives_whole_rather_than_becoming_unknown() {
    // A legacy meter answers one unsplittable line. Dropping it on the floor is
    // how a real instrument ends up filed as "Unknown" with nothing to match on.
    let idn = Idn::parse("FLUKE 8842A REV 3.2");
    assert_eq!(idn.model, "FLUKE 8842A REV 3.2");
    assert_eq!(idn.raw, "FLUKE 8842A REV 3.2");
}

#[test]
fn cached_rung_is_walked_first_and_never_twice() {
    let preferred = LineSettings {
        baud: 2400,
        bits: 7,
        parity: 'E',
        stop_bits: 1,
        flow: Flow::XonXoff,
    };
    let rungs = ladder(Some(preferred), LineState::default());
    assert_eq!(rungs[0], preferred, "cached rung must lead");
    assert_eq!(
        rungs.iter().filter(|r| **r == preferred).count(),
        1,
        "cached rung must not also appear in the body of the ladder"
    );
    // RtsCts is absent because CTS is low in a default LineState — see ladder().
    assert_eq!(rungs.len(), BAUDS.len() * FRAMINGS.len() * (FLOWS.len() - 1));
}

#[test]
fn uncached_ladder_leads_with_the_common_default() {
    let rungs = ladder(None, LineState::default());
    assert_eq!(rungs[0].baud, 9600);
    assert_eq!(rungs[0].bits, 8);
    assert_eq!(rungs[0].parity, 'N');
    assert_eq!(rungs[0].flow, Flow::None);
}

#[test]
fn every_baud_is_tried_at_every_framing_before_the_next_baud() {
    // Joint probability, not nesting convenience: a wrong baud is likelier than
    // a wrong parity, so all of 9600 must be exhausted before 19200 is touched.
    let rungs = ladder(None, LineState::default());
    let first_19200 = rungs.iter().position(|r| r.baud == 19200).unwrap();
    let last_9600 = rungs.iter().rposition(|r| r.baud == 9600).unwrap();
    assert!(last_9600 < first_19200);
}

#[test]
fn usb_serial_outranks_vid_pid_as_a_cache_key() {
    let with_serial = UsbIdentity {
        vid: "067b".into(),
        pid: "23a3".into(),
        serial: "BGA5b2A8J14".into(),
        ..Default::default()
    };
    assert_eq!(with_serial.cache_key().unwrap(), "usb:BGA5b2A8J14");

    let without = UsbIdentity {
        vid: "067b".into(),
        pid: "23a3".into(),
        ..Default::default()
    };
    assert_eq!(without.cache_key().unwrap(), "vidpid:067b:23a3");

    assert_eq!(UsbIdentity::default().cache_key(), None);
}

#[test]
fn an_adapter_describes_itself_even_with_half_the_fields_missing() {
    let bare = UsbIdentity {
        vid: "067b".into(),
        pid: "23a3".into(),
        ..Default::default()
    };
    assert_eq!(bare.describe(), "USB serial adapter (067b:23a3)");

    let full = UsbIdentity {
        vid: "067b".into(),
        pid: "23a3".into(),
        product: "USB-Serial Controller".into(),
        manufacturer: "Prolific Technology Inc.".into(),
        ..Default::default()
    };
    assert!(full.describe().starts_with("Prolific Technology Inc. USB-Serial Controller"));
}

#[test]
fn a_mute_port_is_a_published_status_not_an_absence() {
    // The whole point of the engine: silence has to reach the bus as a row.
    assert_eq!(Status::Mute.as_str(), "unidentified");
    assert_eq!(Status::Identified.as_str(), "identified");
    assert_eq!(Status::Denied.as_str(), "port-busy");
}

#[test]
fn line_state_summary_is_stable_for_the_retained_payload() {
    let live = LineState { dsr: true, cts: false, cd: true, ri: false };
    assert_eq!(live.summary(), "DSR=1 CTS=0 CD=1 RI=0");
    assert!(live.any_asserted());
    assert!(!LineState::default().any_asserted());
}

#[test]
fn settings_label_round_trips_the_fields_an_operator_needs() {
    let s = LineSettings { baud: 9600, bits: 8, parity: 'N', stop_bits: 1, flow: Flow::None };
    assert_eq!(s.label(), "9600 8N1 none");
}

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

#[test]
fn every_dialect_query_is_read_only() {
    // The module contract: a serial port may be a console or a UPS. Nothing in
    // the ladder may change instrument state, so no reset, no write, no store.
    const FORBIDDEN: [&str; 6] = ["*RST", "*CLS", "SYST:PRES", ":SOUR", "OUTP", "*SAV"];
    for (query, _, _) in DIALECTS.iter() {
        let upper = query.to_uppercase();
        for bad in FORBIDDEN.iter() {
            assert!(!upper.contains(bad), "dialect {query} mutates instrument state");
        }
    }
}

#[test]
fn hardware_flow_control_is_dropped_when_cts_is_low() {
    // Not an optimisation: write_all on an RTS/CTS port with CTS low blocks
    // forever, so including this rung does not fail the scan, it hangs it.
    let dead = ladder(None, LineState::default());
    assert!(dead.iter().all(|r| r.flow != Flow::RtsCts));

    let live = ladder(None, LineState { cts: true, ..Default::default() });
    assert!(live.iter().any(|r| r.flow == Flow::RtsCts));
}

#[test]
fn rung_timeout_grows_as_the_line_slows() {
    // At 300 baud the query alone occupies most of a fifth of a second; a fixed
    // budget sized for 9600 would time out before the instrument had heard it.
    assert!(rung_timeout(300, 8) > rung_timeout(115200, 8));
    assert!(rung_timeout(115200, 8) >= std::time::Duration::from_millis(140));
    assert!(rung_timeout(300, 8) <= std::time::Duration::from_millis(900));
}

#[test]
fn line_noise_is_not_an_identity() {
    // The wrong-baud signature: bytes arrive, none of them are characters.
    assert!(legible(&[0xFF, 0xFE, 0x00, 0x80, 0x81]).is_none());
    assert!(legible(b"").is_none());
    assert!(legible(b"\r\n").is_none());
    assert!(legible(b"HEWLETT-PACKARD,34401A,0,11-5-3\r\n").is_some());
}

#[test]
fn the_fallback_is_the_bench_default_and_is_reachable_by_the_ladder() {
    assert_eq!(FALLBACK_SETTINGS.label(), "9600 8N1 none");
    // If the fallback were not on the ladder, a port the connect path can open
    // would be one discovery could never have found.
    assert!(ladder(None, LineState::default()).contains(&FALLBACK_SETTINGS));
}

#[test]
fn device_node_maps_dev_into_the_bound_host_directory_only_when_asked() {
    assert_eq!(node_under("/dev/ttyUSB0", None), "/dev/ttyUSB0");
    assert_eq!(node_under("/dev/ttyUSB0", Some("  ")), "/dev/ttyUSB0");
    assert_eq!(node_under("/dev/ttyUSB0", Some("/host-dev/")), "/host-dev/ttyUSB0");
    // Anything not under /dev is somebody's explicit path; leave it alone.
    assert_eq!(node_under("/tmp/pty7", Some("/host-dev")), "/tmp/pty7");
}

#[test]
fn declared_settings_parse_the_shape_the_label_prints() {
    let s = parse_settings("9600 7E2").unwrap();
    assert_eq!((s.baud, s.bits, s.parity, s.stop_bits, s.flow), (9600, 7, 'E', 2, Flow::None));
    assert_eq!(parse_settings(&s.label()), Some(s));
    assert_eq!(parse_settings("19200 8n1 rtscts").unwrap().flow, Flow::RtsCts);
    for bad in ["", "9600", "fast 8N1", "9600 9N1", "9600 8X1", "9600 8N1 maybe", "9600 8N1 none extra"] {
        assert_eq!(parse_settings(bad), None, "{bad:?}");
    }
}

#[test]
fn the_most_specific_declaration_wins() {
    let spec = "*=9600 7E2, ttyUSB1=19200 8N1, EQAKb2A8J14=4800 7O1";
    assert_eq!(pinned_from(spec, "ttyUSB0", "EGCQb2A8J14").unwrap().baud, 9600);
    assert_eq!(pinned_from(spec, "ttyUSB1", "").unwrap().baud, 19200);
    // The adapter serial follows the meter to whatever port it lands on.
    assert_eq!(pinned_from(spec, "ttyUSB1", "EQAKb2A8J14").unwrap().baud, 4800);
    assert_eq!(pinned_from("ttyUSB1=9600 7E2", "ttyUSB0", ""), None);
    assert_eq!(pinned_from("/dev/ttyUSB0=9600 7E2", "ttyUSB0", "").unwrap().baud, 9600);
}
