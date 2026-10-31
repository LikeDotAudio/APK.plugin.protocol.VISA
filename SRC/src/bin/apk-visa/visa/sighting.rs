// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The device document as a presence sighting — shared by the scan, the serial
//! pass and the heartbeat, so all three report the same device id, and the
//! one place a presence claim and its link are made together.

/// The instrument as a presence sighting, built from its device document.
///
/// ONE builder for the scan and the heartbeat, so both report the SAME device
/// id to the presence tracker: the heartbeat's re-verification is what keeps
/// the tracker's clock (config.ini `presence_inactive_after_s`, the trust window) from
/// running out between scans.
///
/// IDENTITY IS THE SERIAL WHEN THE SERIAL IS REAL, and the VISA resource
/// otherwise — four HP 34401A DMMs on this bench all report serial "0".
pub(crate) fn visa_sighting(
    resource: &str,
    doc: &serde_json::Map<String, serde_json::Value>,
    online: bool,
) -> apkaudio_contracts::device_publish::Sighting {
    let field = |k: &str| apkaudio_bench::device_doc::text(doc, k).trim().to_string();
    let model = {
        let m = field("model");
        if m.is_empty() { "Unknown".to_string() } else { m }
    };
    let mut sighting = apkaudio_contracts::device_publish::Sighting::new("visa", resource)
        .class(&field("device_type"))
        .made_by(&field("manufacturer"), &model)
        .firmware(&field("firmware"))
        .raw_idn(&field("raw_idn"))
        .notes(&field("notes"))
        .status(if online {
            apkaudio_contracts::device_record::DeviceRecordStatus::Identified
        } else {
            apkaudio_contracts::device_record::DeviceRecordStatus::Unresponsive
        })
        // The serial pass's port and USB serial ride the record, so the
        // engine reads a serial instrument off Discovery/visa/+/record
        // instead of this agent's private document (ROAD-3437 step 3).
        .extra(apkaudio_contracts::device_record::DeviceRecordExtra {
            visa: Some(apkaudio_contracts::device_record::DeviceRecordExtraVisa {
                resource: resource.to_string(),
                port: Some(field("port")).filter(|s| !s.is_empty()),
                usb_serial: Some(field("usb_serial")).filter(|s| !s.is_empty()),
            }),
            ..Default::default()
        });
    // The instrument's own serial, else the operator's declared asset tag
    // (`apkaudio_visa::asset_tags`), else none — and the contract files it by
    // resource, which for a serial port is the port.
    if let Some(serial) = apkaudio_bench::device_doc::usable_serial(&field("serial"))
        .or_else(|| apkaudio_bench::device_doc::usable_serial(&field("asset_tag")))
    {
        sighting = sighting.serial(&serial);
    }
    sighting
}

/// Claim presence for an instrument that just answered as itself, and return
/// the link — the Discovery topic — its document must carry.
///
/// THE CLAIM AND THE LINK ARE ONE ACT. The tracker files the device under
/// `sighting.device_id()`, and the join (`discovered.py`, `discovered.rs`)
/// finds that presence only through the document's `presence_topic`. The scan
/// used to do both, but the heartbeat and the serial pass claimed presence
/// WITHOUT writing the link — so the four serial 34401As (serial "0", so
/// filed by resource: `visa:ASRL-dev-ttyUSB0::INSTR`…) had presence that no
/// document named, and a document adopted from an earlier run kept whatever
/// link it was born with. Every caller that claims presence takes the link
/// from here, so the two cannot name different ids.
pub(crate) fn claim_presence(
    resource: &str,
    doc: &serde_json::Map<String, serde_json::Value>,
) -> Option<String> {
    let sighting = visa_sighting(resource, doc, true);
    apk_plugin_runner::presence::seen(&sighting, None);
    sighting.topic().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(pairs: &[(&str, &str)]) -> serde_json::Map<String, serde_json::Value> {
        apkaudio_bench::device_doc::from_pairs(pairs.iter().map(|(k, v)| (*k, v.to_string())))
    }

    /// The link a document carries is the id presence is filed under — for a
    /// real serial and for the serial-less fallback alike.
    #[test]
    fn the_link_names_the_presence_the_claim_files() {
        let lcr = doc(&[("manufacturer", "HEWLETT-PACKARD"), ("model", "4263A"),
                        ("serial", "3145J01840"), ("device_type", "LCR")]);
        let resource = "TCPIP::44.44.44.222::gpib7,11::INSTR";
        let filed = visa_sighting(resource, &lcr, true).topic().unwrap();
        assert_eq!(claim_presence(resource, &lcr).as_deref(), Some(filed.as_str()));
        assert_eq!(filed, "APK.audio/Discovery/visa/visa:3145J01840", "a real serial is the identity");

        // The four serial 34401As report serial "0": filed by resource, and
        // the document now says so instead of carrying no link at all.
        let dmm = doc(&[("manufacturer", "HEWLETT-PACKARD"), ("model", "34401A"),
                        ("serial", "0"), ("device_type", "DMM")]);
        assert_eq!(claim_presence("ASRL/dev/ttyUSB0::INSTR", &dmm).as_deref(),
                   Some("APK.audio/Discovery/visa/visa:ASRL-dev-ttyUSB0::INSTR"));

        // A declared listen-only instrument (the 3235) has no serial at all:
        // it is filed, and linked, by its declared resource.
        let r3235 = doc(&[("manufacturer", "HP / Agilent / Keysight"), ("model", "3235"),
                          ("device_type", "Router"), ("status", "declared")]);
        let resource = "TCPIP::44.44.44.222::gpib7,10::INSTR";
        assert_eq!(claim_presence(resource, &r3235),
                   visa_sighting(resource, &r3235, true).topic().ok());
    }

    /// A serial-port document's port and USB serial reach `extra.visa`; a
    /// LAN document carries neither.
    #[test]
    fn a_serial_port_doc_carries_port_and_usb_serial_in_extra_visa() {
        let dmm = doc(&[("manufacturer", "HEWLETT-PACKARD"), ("model", "34401A"),
                        ("serial", "0"), ("firmware", "11-5-3"), ("device_type", "DMM"),
                        ("raw_idn", "HEWLETT-PACKARD,34401A,0,11-5-3"),
                        ("port", "/dev/ttyUSB0"), ("usb_serial", "EGCQb2A8J14")]);
        let record = visa_sighting("ASRL/dev/ttyUSB0::INSTR", &dmm, true).record(1).unwrap();
        let visa = record.extra.as_ref().and_then(|e| e.visa.as_ref()).expect("extra.visa");
        assert_eq!(visa.resource, "ASRL/dev/ttyUSB0::INSTR");
        assert_eq!(visa.port.as_deref(), Some("/dev/ttyUSB0"));
        assert_eq!(visa.usb_serial.as_deref(), Some("EGCQb2A8J14"));

        let lan = doc(&[("model", "33210A"), ("serial", "MY48000299")]);
        let record = visa_sighting("TCPIP::44.44.44.152::INSTR", &lan, true).record(1).unwrap();
        let visa = record.extra.as_ref().and_then(|e| e.visa.as_ref()).expect("extra.visa");
        assert_eq!((visa.port.as_deref(), visa.usb_serial.as_deref()), (None, None));
    }

    /// Declared: filed under the tag. Undeclared: the port, as before. A real
    /// serial outranks a tag that somehow reached the document.
    #[test]
    fn a_declared_asset_tag_is_the_serial_an_instrument_lacks() {
        let port = "ASRL/dev/ttyUSB0::INSTR";
        let undeclared = doc(&[("model", "34401A"), ("serial", "0")]);
        assert_eq!(visa_sighting(port, &undeclared, true).topic().unwrap(),
                   "APK.audio/Discovery/visa/visa:ASRL-dev-ttyUSB0::INSTR");
        let declared = doc(&[("model", "34401A"), ("serial", "0"), ("asset_tag", "BENCH-DMM-1")]);
        assert_eq!(visa_sighting(port, &declared, true).topic().unwrap(),
                   "APK.audio/Discovery/visa/visa:BENCH-DMM-1");
        assert_eq!(claim_presence(port, &declared).as_deref(),
                   Some("APK.audio/Discovery/visa/visa:BENCH-DMM-1"), "the link follows");
        let real = doc(&[("model", "33210A"), ("serial", "MY48000299"), ("asset_tag", "X-1")]);
        assert_eq!(visa_sighting(port, &real, true).device_id(), "visa:MY48000299");
        // The declared 3235.
        let matrix = doc(&[("model", "3235"), ("asset_tag", "BENCH-MATRIX-1")]);
        assert_eq!(visa_sighting("TCPIP::44.44.44.222::gpib7,10::INSTR", &matrix, true).device_id(),
                   "visa:BENCH-MATRIX-1");
    }
}
