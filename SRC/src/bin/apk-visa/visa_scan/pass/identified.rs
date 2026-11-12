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
    // A raw-socket unit whose model declares a LAN control port is cleared
    // there when a query gives up (ROAD-3673).
    apkaudio_visa::instrument::learn_model(dev, &model);
    merged.insert("device_type".to_string(), serde_json::Value::String(device_type.clone()));
    merged.insert("notes".to_string(), serde_json::Value::String(notes));
    (merged, model, device_type)
}

/// The instrument's serial, trimmed, and whether it is meaningful enough to
/// key identity on — LIB.BENCH's one rule (`device_doc::usable_serial`: all
/// zeros, empty, none, n/a, na, unknown are placeholders), not a private copy.
///
/// This bench has four HP 34401A DMMs that all report serial "0"; keying on
/// (model, serial) alone would silently merge four real instruments into one.
/// Hold an answer against the declaration for its place, if any.
///
/// Agreeing: the document carries the declaration, `declaration_state: seen`.
/// Contradicting: `declaration_state: mismatch`, `problem: declaration_mismatch`
/// and the detail — returned for the log. The instrument's own answer is what
/// the rest of the document says either way.
pub(super) fn check_declaration(
    merged: &mut Doc,
    resource: &str,
    model: &str,
    decls: &apkaudio_visa::declarations::Declarations,
) -> Option<String> {
    let decl = decls.at(&apkaudio_visa::asset_tags::Locators::of_resource(resource))?;
    decl.model.as_ref()?;
    merged.insert("declaration".to_string(), decl.to_json());
    let mismatch = decl.mismatch(model);
    merged.insert("declaration_state".to_string(),
                  serde_json::Value::from(if mismatch.is_some() { "mismatch" } else { "seen" }));
    if let Some(detail) = &mismatch {
        merged.insert("problem".to_string(), serde_json::Value::from(apkaudio_visa::declarations::MISMATCH_CODE));
        merged.insert("problem_detail".to_string(), serde_json::Value::from(detail.clone()));
    }
    mismatch
}

pub(super) fn usable_serial(merged: &Doc) -> (String, bool) {
    let serial = merged.get("serial").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let serial_is_usable = apkaudio_bench::device_doc::usable_serial(&serial).is_some();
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

/// THE CONSUMER'S CONTRACT (audit 2026-10-30 #4). The orchestrator's panel
/// builder (`NODE.BareMetal … ORCHESTRATOR.hunter.VISA/src/instruments/
/// collected.rs` `devices_from_collected`) takes a VISA device as: a retained
/// document under `System/Protocols/visa/Device/{type}/{model}/{dev}`, whose
/// `{type}` segment picks the console template, whose `connected` reads "1"
/// and whose `verified_at` is fresh (`device_doc::is_fresh`), with `model`,
/// `resource` and `serial`, and whose `{prefix}/Write` is the write daemon's
/// leaf. A fake sighting is run through the same pure steps the scan publishes
/// with, and every one of those is asserted.
#[cfg(test)]
mod consumer_contract {
    use super::*;
    use apkaudio_bench::device_doc;

    fn matches(filter: &str, topic: &str) -> bool {
        let (f, t): (Vec<&str>, Vec<&str>) = (filter.split('/').collect(), topic.split('/').collect());
        f.len() == t.len() && f.iter().zip(&t).all(|(a, b)| *a == "+" || a == b)
    }

    #[test]
    fn a_fake_sighting_publishes_what_the_panel_builder_reads() {
        let answer = serde_json::json!({
            "manufacturer": "HEWLETT-PACKARD", "model": "34401A", "serial": "3146A12345",
            "firmware": "11-5-2", "raw_idn": "HEWLETT-PACKARD,34401A,3146A12345,11-5-2",
        });
        let resource = "TCPIP::10.0.0.9::gpib0,22::INSTR";
        let (mut doc, model, device_type) = identify(resource, &answer);
        let (serial, usable) = usable_serial(&doc);
        assert!(usable, "a real serial keys identity");
        assert!(stamp_presence(&mut doc), "an answer is presence");
        let dev_id = apkaudio_bench::dev_id::dev_id(resource, &serial);
        let prefix = apkaudio_visa::bus_topics::device_prefix(&device_type, &model, &dev_id);

        // The topic shape.
        let root = format!("{}/", apkaudio_visa::bus_topics::device_root());
        assert!(prefix.starts_with(&root), "{prefix}");
        let tail: Vec<&str> = prefix[root.len()..].split('/').collect();
        assert_eq!(tail.len(), 3, "Device/{{type}}/{{model}}/{{dev}}: {prefix}");
        assert_eq!(tail[0], apkaudio_contracts::topics::sanitize_segment(&device_type), "the category segment is the type");
        assert!(matches(&apkaudio_visa::bus_topics::write_wildcard(), &format!("{prefix}/Write")));

        // The document, as the retained payload a reader parses back.
        let payload = device_doc::DocStore::new().put(&prefix, doc);
        let read = device_doc::parse(payload.as_bytes()).expect("the retained payload is a JSON object");
        assert_eq!(device_doc::text(&read, "connected"), "1");
        assert!(device_doc::is_fresh(&read, device_doc::now_secs()), "verified_at is fresh");
        assert!(device_doc::claims_presence(&read));
        assert_eq!(device_doc::text(&read, "model"), "34401A");
        assert_eq!(device_doc::text(&read, "resource"), resource);
        assert_eq!(device_doc::usable_serial(&device_doc::text(&read, "serial")).as_deref(), Some("3146A12345"));
        assert_eq!(device_doc::text(&read, "status"), "identified");
    }

    #[test]
    fn an_answer_is_held_against_its_declaration_and_believed() {
        let decls = apkaudio_visa::declarations::Declarations::parse(r#"{"declarations":{
            "TCPIP::44.44.44.222::gpib7,10::INSTR":{"model":"3235","declared_by":"O","declared_at":"2026-11-05"}}}"#,
            "t").unwrap();
        let r = "TCPIP0::44.44.44.222::gpib7,10::INSTR";
        let answer = serde_json::json!({"manufacturer":"HEWLETT-PACKARD","model":"34401A","serial":"0","raw_idn":"HP,34401A,0,1"});
        let (mut doc, model, _) = identify(r, &answer);
        let said = check_declaration(&mut doc, r, &model, &decls).expect("a 34401A is not a 3235");
        assert!(said.contains("believed"));
        assert_eq!(doc["problem"], "declaration_mismatch");
        assert_eq!(doc["declaration_state"], "mismatch");
        assert_eq!(doc["model"], "34401A", "the instrument's own answer stands");

        let agree = serde_json::json!({"manufacturer":"HP","model":"3235","raw_idn":"HP,3235"});
        let (mut doc, model, _) = identify(r, &agree);
        assert!(check_declaration(&mut doc, r, &model, &decls).is_none());
        assert_eq!(doc["declaration_state"], "seen");
        assert!(doc.get("problem").is_none());

        let (mut doc, model, _) = identify("TCPIP::44.44.44.222::gpib7,11::INSTR", &agree);
        assert!(check_declaration(&mut doc, "TCPIP::44.44.44.222::gpib7,11::INSTR", &model, &decls).is_none());
        assert!(doc.get("declaration").is_none(), "undeclared is untouched");
    }

    #[test]
    fn a_placeholder_serial_is_not_an_identity() {
        for raw in ["0", "000", "", "none", "N/A", "unknown"] {
            let doc: Doc = serde_json::from_value(serde_json::json!({ "serial": raw })).unwrap();
            assert!(!usable_serial(&doc).1, "{raw:?}");
        }
    }
}
