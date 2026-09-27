// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The device document as a presence sighting — shared by the scan and the
//! heartbeat, so both report the same device id.

/// The instrument as a presence sighting, built from its device document.
///
/// ONE builder for the scan and the heartbeat, so both report the SAME device
/// id to the presence tracker: the heartbeat's re-verification is what keeps
/// the tracker's clock (`PRESENCE_INACTIVE_AFTER`, the trust window) from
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
        .extra(apkaudio_contracts::device_record::DeviceRecordExtra {
            midi: None,
            visa: Some(apkaudio_contracts::device_record::DeviceRecordExtraVisa {
                resource: resource.to_string(),
            }),
        });
    if let Some(serial) = apkaudio_bench::device_doc::usable_serial(&field("serial")) {
        sighting = sighting.serial(&serial);
    }
    sighting
}
