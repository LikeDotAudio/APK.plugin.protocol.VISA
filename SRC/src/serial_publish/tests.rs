// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! No broker, no serial port. Everything asserted here is a naming or payload
//! decision, and those are the ones that silently break a GUI.

use super::*;
use crate::serial_hunter::{Idn, LineState, LineSettings, Flow, UsbIdentity};

fn finding(status: Status, idn: Option<Idn>) -> SerialFinding {
    SerialFinding {
        resource: "ASRL/dev/ttyUSB0::INSTR".into(),
        path: "/dev/ttyUSB0".into(),
        usb: Some(UsbIdentity {
            vid: "067b".into(),
            pid: "23a3".into(),
            serial: "BGA5b2A8J14".into(),
            product: "USB-Serial Controller".into(),
            manufacturer: "Prolific Technology Inc.".into(),
        }),
        line: LineState::default(),
        settings: None,
        idn,
        status,
        evidence: "60 rung(s) tried".into(),
        rungs_tried: 60,
    }
}

fn field<'a>(row: &'a SerialRow, key: &str) -> Option<&'a str> {
    row.fields.iter().find(|(k, _)| *k == key).map(|(_, v)| v.as_str())
}

#[test]
fn a_mute_port_still_produces_a_row() {
    // The entire reason this module exists. Silence must reach the bus.
    let mut counts = HashMap::new();
    let rows = rows_for(vec![finding(Status::Mute, None)], &mut counts, 1788045036);
    assert_eq!(rows.len(), 1);
    assert_eq!(field(&rows[0], "status"), Some("unidentified"));
    assert_eq!(field(&rows[0], "evidence"), Some("60 rung(s) tried"));
}

#[test]
fn a_mute_port_is_a_port_not_an_unknown_instrument() {
    // "Unknown Instrument" means something answered and was not recognised.
    // Filing a silent port there sends the operator after the wrong problem.
    let mut counts = HashMap::new();
    let rows = rows_for(vec![finding(Status::Mute, None)], &mut counts, 0);
    assert_eq!(field(&rows[0], "device_type"), Some("Serial Port"));
    assert!(rows[0].topic_prefix.contains("/Serial_Port/ttyUSB0/Dev0"));
}

#[test]
fn a_mute_port_names_its_adapter_even_though_nothing_answered() {
    let mut counts = HashMap::new();
    let rows = rows_for(vec![finding(Status::Mute, None)], &mut counts, 0);
    assert_eq!(field(&rows[0], "usb_serial"), Some("BGA5b2A8J14"));
    assert!(field(&rows[0], "adapter").unwrap().contains("Prolific"));
}

#[test]
fn a_mute_port_gets_no_command_pair() {
    let mut counts = HashMap::new();
    let rows = rows_for(vec![finding(Status::Mute, None)], &mut counts, 0);
    assert!(!rows[0].commandable);
    assert_eq!(field(&rows[0], "connected"), Some("0"));
    assert_eq!(field(&rows[0], "reachable"), Some("0"));
    assert_eq!(rows[0].level, "warn");
}

#[test]
fn an_identified_instrument_is_filed_by_model_and_is_commandable() {
    let idn = Idn::parse("HEWLETT-PACKARD,34401A,MY531,11-5-3");
    let mut f = finding(Status::Identified, Some(idn));
    f.settings = Some(LineSettings {
        baud: 9600, bits: 8, parity: 'N', stop_bits: 1, flow: Flow::None,
    });

    let mut counts = HashMap::new();
    let rows = rows_for(vec![f], &mut counts, 0);
    assert!(rows[0].commandable);
    assert_eq!(field(&rows[0], "status"), Some("identified"));
    assert_eq!(field(&rows[0], "manufacturer"), Some("HEWLETT-PACKARD"));
    assert_eq!(field(&rows[0], "line_settings"), Some("9600 8N1 none"));
    assert!(rows[0].topic_prefix.contains("/34401A/Dev0"));
    assert_eq!(rows[0].level, "ok");
}

#[test]
fn device_indices_advance_through_the_shared_counter() {
    // Serial rows have to interleave with what the sweep already numbered, or
    // two instruments claim one topic and the second overwrites the first.
    let mut counts = HashMap::new();
    counts.insert(("Serial Port".to_string(), "ttyUSB0".to_string()), 2);
    let rows = rows_for(vec![finding(Status::Mute, None)], &mut counts, 0);
    assert!(rows[0].topic_prefix.ends_with("/Dev2"));
    assert_eq!(counts[&("Serial Port".to_string(), "ttyUSB0".to_string())], 3);
}

#[test]
fn every_published_key_is_wiped_between_scans() {
    // A key published but absent from DEVICE_TOPIC_KEYS survives the per-scan
    // clear as a ghost, which is the exact defect the cleanup exists to stop.
    // Kept in step by hand because the constant lives in the orchestrator.
    const WIPED: [&str; 21] = [
        "manufacturer", "model", "serial", "firmware", "raw_idn", "resource",
        "status", "device_type", "notes", "last_online", "online_since",
        "connected", "Write", "Read", "reachable", "port", "adapter",
        "usb_serial", "line_state", "line_settings", "evidence",
    ];
    let idn = Idn::parse("HEWLETT-PACKARD,34401A,MY531,11-5-3");
    let mut f = finding(Status::Identified, Some(idn));
    f.settings = Some(LineSettings {
        baud: 9600, bits: 8, parity: 'N', stop_bits: 1, flow: Flow::None,
    });
    let mut counts = HashMap::new();
    for row in rows_for(vec![f, finding(Status::Mute, None)], &mut counts, 0) {
        for (key, _) in &row.fields {
            assert!(WIPED.contains(key), "{key} is published but never wiped");
        }
    }
}
