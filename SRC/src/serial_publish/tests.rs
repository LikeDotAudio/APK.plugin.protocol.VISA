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
            port_path: "1-6.2".into(),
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
    let rows = rows_for(vec![finding(Status::Mute, None)], 1788045036);
    assert_eq!(rows.len(), 1);
    assert_eq!(field(&rows[0], "status"), Some("unidentified"));
    assert_eq!(field(&rows[0], "evidence"), Some("60 rung(s) tried"));
}

#[test]
fn a_mute_port_is_a_port_not_an_unknown_instrument() {
    // "Unknown Instrument" means something answered and was not recognised.
    // Filing a silent port there sends the operator after the wrong problem.
    let rows = rows_for(vec![finding(Status::Mute, None)], 0);
    assert_eq!(field(&rows[0], "device_type"), Some("Serial Port"));
    assert!(rows[0].topic_prefix.contains("/Serial_Port/ttyUSB0/DevttyUSB0"));
}

#[test]
fn a_mute_port_names_its_adapter_even_though_nothing_answered() {
    let rows = rows_for(vec![finding(Status::Mute, None)], 0);
    assert_eq!(field(&rows[0], "usb_serial"), Some("BGA5b2A8J14"));
    assert!(field(&rows[0], "adapter").unwrap().contains("Prolific"));
}

#[test]
fn a_mute_port_gets_no_command_pair() {
    let rows = rows_for(vec![finding(Status::Mute, None)], 0);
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

    let rows = rows_for(vec![f], 0);
    assert!(rows[0].commandable);
    assert_eq!(field(&rows[0], "status"), Some("identified"));
    assert_eq!(field(&rows[0], "manufacturer"), Some("HEWLETT-PACKARD"));
    assert_eq!(field(&rows[0], "line_settings"), Some("9600 8N1 none"));
    assert!(rows[0].topic_prefix.contains("/34401A/DevttyUSB0"));
    assert_eq!(rows[0].level, "ok");
}

#[test]
fn a_port_is_named_for_its_device_node_not_for_the_order_it_was_heard() {
    // Four identical meters used to be Dev0..Dev3 in whatever order a pass
    // reached them, and swapped. The port is the name now.
    let rows = rows_for(vec![finding(Status::Mute, None)], 0);
    assert!(rows[0].topic_prefix.ends_with("/DevttyUSB0"));
}

#[test]
fn a_row_is_one_document_and_a_mute_port_claims_no_presence() {
    // The row goes on the bus as ONE document (crate::device_doc), so wiping
    // the node is the whole wipe. What still matters is that the empty
    // `last_online` / `online_since` of a port that never answered are ABSENT
    // from that document rather than present-and-blank.
    let rows = rows_for(vec![finding(Status::Mute, None)], 0);
    let row = &rows[0];
    let payload = crate::device_doc::put(
        &row.topic_prefix,
        crate::device_doc::from_pairs(row.fields.iter().map(|(k, v)| (*k, v.clone()))),
    );
    let doc = crate::device_doc::parse(payload.as_bytes()).unwrap();
    assert!(doc.contains_key("port"));
    assert!(!doc.contains_key("last_online"));
    assert!(!doc.contains_key("online_since"));
}

#[test]
fn a_serial_less_meter_carries_its_declared_asset_tag() {
    use crate::asset_tags::AssetTags;
    let idn = Idn {
        manufacturer: "HEWLETT-PACKARD".into(),
        model: "34401A".into(),
        serial: "0".into(),
        firmware: "11-5-2".into(),
        raw: "HEWLETT-PACKARD,34401A,0,11-5-2".into(),
    };
    let tag = |spec: &str| {
        let rows = rows_for_with(vec![finding(Status::Identified, Some(idn.clone()))], 0, &AssetTags::parse(spec));
        field(&rows[0], "asset_tag").map(str::to_string)
    };
    assert_eq!(tag("BGA5b2A8J14=DMM-1").as_deref(), Some("DMM-1"), "by adapter serial");
    assert_eq!(tag("1-6.2=DMM-1").as_deref(), Some("DMM-1"), "by USB port path");
    assert_eq!(tag("ttyUSB0=DMM-1").as_deref(), Some("DMM-1"), "by tty");
    assert_eq!(tag("ASRL/dev/ttyUSB0::INSTR=DMM-1").as_deref(), Some("DMM-1"), "by resource");
    assert_eq!(tag(""), None, "undeclared keeps the port fallback");
    assert_eq!(tag("ttyUSB1=DMM-1"), None, "another port's declaration");
    let rows = rows_for_with(vec![finding(Status::Identified, Some(idn))], 0, &AssetTags::parse("ttyUSB0=DMM-1"));
    assert_eq!(field(&rows[0], "serial"), Some("0"), "the instrument's own serial is kept as it said");
}
