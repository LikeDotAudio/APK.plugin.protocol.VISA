// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! One probe answer → the identified instrument's document. Pure: nothing
//! here touches the bus, the presence tracker or the store.

type Doc = serde_json::Map<String, serde_json::Value>;

/// The answer merged with what the scan knows: its resource, `identified`,
/// and the device type and notes the known-devices table gives its model.
/// Returns the document, the model and the device type.
pub(super) fn identify(dev: &str, parsed: &serde_json::Value) -> (Doc, String, String) {
    let mut merged = parsed.as_object().unwrap().clone();
    merged.insert("resource".to_string(), serde_json::Value::String(dev.to_string()));
    merged.insert("status".to_string(), serde_json::Value::String("identified".to_string()));

    let model = merged.get("model").and_then(|m| m.as_str()).unwrap_or("Unknown").to_string();
    let (device_type, notes) = apkaudio_visa::known_devices::get_device_info(&model);
    merged.insert("device_type".to_string(), serde_json::Value::String(device_type.clone()));
    merged.insert("notes".to_string(), serde_json::Value::String(notes));
    (merged, model, device_type)
}

/// The instrument's serial, trimmed, and whether it is meaningful enough to
/// key identity on.
///
/// This bench has four HP 34401A DMMs that all report serial "0"; keying on
/// (model, serial) alone would silently merge four real instruments into one.
pub(super) fn usable_serial(merged: &Doc) -> (String, bool) {
    let serial = merged.get("serial").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let serial_is_usable = !serial.is_empty()
        && serial != "0"
        && !serial.eq_ignore_ascii_case("none")
        && !serial.eq_ignore_ascii_case("n/a");
    (serial, serial_is_usable)
}

/// Stamp presence onto the document from whether the instrument answered.
/// Returns whether it did.
pub(super) fn stamp_presence(merged: &mut Doc) -> bool {
    let mut is_online = false;
    if let Some(raw_idn) = merged.get("raw_idn").and_then(|r| r.as_str()) {
        if !raw_idn.trim().is_empty() { is_online = true; }
    }

    // Only an instrument that ANSWERED gets a presence
    // claim. The scan used to stamp `last_online = now` on
    // every row it touched, including the ones that failed
    // to identify — a timestamp saying "seen now" on a
    // device that did not answer is the plausible-wrong
    // number this field kept producing. A row with no
    // answer is left with whatever presence it already had,
    // and `connected = 0` below is what colours it.
    if is_online {
        if let Ok(duration) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            merged.insert(
                "last_online".to_string(),
                serde_json::Value::String(
                    apkaudio_contracts::presence::ONLINE_NOW.to_string(),
                ),
            );
            merged.insert(
                "online_since".to_string(),
                serde_json::Value::Number(duration.as_secs().into()),
            );
        }
    }
    merged.insert("connected".to_string(), serde_json::Value::Number((if is_online { 1 } else { 0 }).into()));
    merged.insert("reachable".to_string(), serde_json::Value::Number((if is_online { 1 } else { 0 }).into()));
    // The proof, dated: this document is present only
    // while this stamp is younger than VERIFIED_TTL_SECS.
    // Every reader can apply that rule on its own.
    if is_online {
        merged.insert(
            apkaudio_bench::device_doc::VERIFIED_AT.to_string(),
            serde_json::Value::from(apkaudio_bench::device_doc::now_secs()),
        );
    }
    is_online
}
