// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Instruments a scan can never find, published from their sheets and put in
//! a known state.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::visa::scan_log;

use super::declared_presence::{declared_fields, declared_presence, DeclaredPresence};

/// ── instruments a scan can never find ───────────────────────────────
///
/// The HP 3235 matrix takes commands and answers none of them, so
/// `*IDN?` returns nothing and every probe above concludes it is not
/// there. It is, and it is switching audio. A device like that is
/// DECLARED in its own capability sheet instead
/// (`Instruments/<Family>/<Model>/<Model>.gui`, `declared.resource`) and
/// joined to this scan's results here.
///
/// Injected at the END on purpose: it takes whatever `Dev<n>` index is
/// left after the real probes, so a talking instrument of the same model
/// never has its topic taken by a declared one.
pub(super) async fn publish_declared(
    mqtt_client: &rumqttc::Client,
    root: &Path,
    gateway_listings: &mut HashMap<String, Option<Vec<String>>>,
    scan_topic_to_resource: &mut HashMap<String, String>,
    listen_only: &Arc<Mutex<HashSet<String>>>,
) {
    let declared = apkaudio_bench::declared::declared_devices(root);
    // What the sheets say beyond what `Declared` carries: always on, and the
    // commands for the top of the hour (`crate::visa::declare`).
    let extras = sheet_extras(root);
    let always_on = |model: &str| extras.get(model).is_some_and(|e| e.always_on);
    // Their gateways, asked now (cached from above when already asked) — not
    // for an always-on box: nothing about it is asked.
    let declared_hosts: Vec<String> = declared.iter()
        .filter(|d| !always_on(&d.model))
        .filter_map(|d| apkaudio_visa::scanner::gpib_behind_gateway(&d.resource).map(|(h, _)| h))
        .filter(|h| !gateway_listings.contains_key(h))
        .collect();
    if !declared_hosts.is_empty() {
        let fresh = tokio::task::spawn_blocking(move || {
            apkaudio_visa::scanner::gateway_listings(&declared_hosts)
        }).await.unwrap_or_default();
        gateway_listings.extend(fresh);
    }
    let (mut on_set, mut quiet_set, mut chimes) = (HashSet::new(), HashSet::new(), Vec::new());
    for d in declared {
        let dev_id = apkaudio_bench::dev_id::dev_id(&d.resource, "");
        let topic_prefix = apkaudio_visa::bus_topics::device_prefix(&d.dtype, &d.model, &dev_id);
        scan_topic_to_resource.insert(topic_prefix.clone(), d.resource.clone());
        if d.listen_only {
            listen_only.lock().unwrap().insert(d.resource.clone());
        }

        // Published like any other device so it appears on the Discovered
        // tab and `devices_from_collected` builds its panel — but `status`
        // says `declared`, not `identified`. Nothing asked this instrument
        // who it is, and the row must not imply otherwise.
        let now = apkaudio_bench::device_doc::now_secs();
        // The sheet says WHERE it is; only its gateway, asked now, can say
        // whether it is there. See `declared_presence`.
        let presence = if always_on(&d.model) {
            DeclaredPresence::AlwaysOn
        } else {
            declared_presence(&d.resource, gateway_listings)
        };
        if presence == DeclaredPresence::AlwaysOn {
            on_set.insert(d.resource.clone());
        }
        if d.listen_only {
            quiet_set.insert(d.resource.clone());
        }
        if let Some(e) = extras.get(&d.model).filter(|e| !e.on_the_hour.is_empty()) {
            chimes.push(crate::visa::Chime {
                prefix: topic_prefix.clone(),
                resource: d.resource.clone(),
                model: d.model.clone(),
                scpi: e.on_the_hour.clone(),
                gap: e.gap,
            });
        }
        let mut pairs: Vec<(&str, String)> = [
            ("model", d.model.as_str()),
            ("manufacturer", d.manufacturer.as_str()),
            ("device_type", d.dtype.as_str()),
            ("resource", d.resource.as_str()),
            ("notes", d.notes.as_str()),
            ("serial", ""),
            ("firmware", ""),
            ("raw_idn", ""),
        ].map(|(k, v)| (k, v.to_string())).to_vec();
        pairs.extend(declared_fields(presence, now));
        // It answers nothing, so it has no serial: the operator's asset tag,
        // declared by its resource, is what it is filed under.
        if let Some(tag) = apkaudio_visa::asset_tags::asset_tag(
            apkaudio_visa::asset_tags::declared(), &d.model, "",
            &apkaudio_visa::asset_tags::Locators::of_resource(&d.resource))
        {
            pairs.push(("asset_tag", tag));
        }
        let mut doc = apkaudio_bench::device_doc::from_pairs(pairs);
        // Present by its gateway's word, so present on the tracker too, and
        // linked — a declared row with neither was a device the join could
        // never register. See `claim_presence`.
        if presence.is_present() {
            if let Some(link) = crate::visa::claim_presence(&d.resource, &doc) {
                doc.insert("presence_topic".to_string(), serde_json::Value::String(link));
            }
        }
        crate::visa::send_state(mqtt_client, topic_prefix.clone(), true,
            apkaudio_bench::device_doc::put(&topic_prefix, doc).into_bytes());
        crate::visa::send_state(mqtt_client, format!("{topic_prefix}/Write"), true, Vec::<u8>::new());
        crate::visa::send_state(mqtt_client, format!("{topic_prefix}/Read"), true, Vec::<u8>::new());
        scan_log(mqtt_client, if presence.is_present() { "ok" } else { "warn" }, format!(
            "declared {} {} at {}{} — {}", d.manufacturer, d.model, d.resource,
            if d.listen_only { " (listen-only — never probed)" } else { "" },
            presence.describe()));
        if !presence.is_present() {
            // Nothing to put in a known state: nobody is there to hear it.
            continue;
        }

        // Put it in a known state, now, from here.
        //
        // The 3235 has no clear-all — `CLR` clears the state and `RESET`
        // restarts the unit, and neither is defined as leaving every
        // crosspoint open — so the sheet names `Open_All`, which is
        // `OPEN 000-999`: every relay in the frame, nothing connected to
        // anything.
        //
        // Sent by the orchestrator rather than seeded by the panel. A GUI
        // control that fires on mount is exactly the hazard MqttProvider
        // refuses for triggers: it would run every time somebody opened the
        // tab, and would not run at all if nobody did. "Once connected" is
        // a fact about the instrument, and this is the moment it becomes
        // true.
        for scpi in &d.on_connect {
            crate::visa::send_state(mqtt_client, format!("{topic_prefix}/Write"), false, scpi.as_bytes());
            scan_log(mqtt_client, "info",
                format!("{} on connect -> {}", d.model, scpi));
        }
    }
    crate::visa::declare(on_set, quiet_set, chimes);
}

/// What a declared sheet says beyond `apkaudio_bench::declared::Declared`.
#[derive(Debug, Default, PartialEq)]
pub(super) struct SheetExtras {
    pub(super) always_on: bool,
    /// SCPI for hh:00:00, resolved from the model's KOMAND table.
    pub(super) on_the_hour: Vec<String>,
    pub(super) gap: std::time::Duration,
}

/// Every declared sheet's `always_on`, `on_the_hour` and `on_the_hour_gap_ms`,
/// by model key. `on_the_hour` names COMMANDS, as `on_connect` does: a name
/// the KOMAND table does not hold is skipped, never sent as text.
pub(super) fn sheet_extras(root: &Path) -> HashMap<String, SheetExtras> {
    apkaudio_bench::declared::sheets(root)
        .into_iter()
        .filter_map(|(model, _, sheet)| {
            let d = sheet.get("declared")?;
            let on_the_hour = d.get("on_the_hour").and_then(|v| v.as_array())
                .map(|names| names.iter().filter_map(|n| n.as_str())
                    .filter_map(|name| {
                        let scpi = apkaudio_bench::declared::komand_scpi(root, &model, name);
                        if scpi.is_none() {
                            println!("[visa] {model} names '{name}' on the hour, and its KOMAND table has no such command — skipped");
                        }
                        scpi
                    }).collect())
                .unwrap_or_default();
            let extras = SheetExtras {
                always_on: d.get("always_on") == Some(&serde_json::Value::Bool(true)),
                on_the_hour,
                gap: std::time::Duration::from_millis(
                    d.get("on_the_hour_gap_ms").and_then(|v| v.as_u64()).unwrap_or(0)),
            };
            Some((model, extras))
        })
        .collect()
}

#[cfg(test)]
mod sheet_extras_tests {
    use super::sheet_extras;

    #[test]
    fn a_sheet_says_always_on_and_what_to_send_on_the_hour() {
        let root = std::env::temp_dir().join(format!("apk-visa-extras-{}", std::process::id()));
        let model = root.join("INSTRUMENT.Router/HP_3235");
        std::fs::create_dir_all(&model).unwrap();
        std::fs::write(model.join("3235.gui"), r#"{"type":"Router","declared":{
            "resource":"TCPIP::h::gpib7,10::INSTR","always_on":true,
            "on_the_hour":["Close_All","Open_All","Nope"],"on_the_hour_gap_ms":300}}"#).unwrap();
        std::fs::write(model.join("3235.komand"), r#"{"do":{
            "Close_All":{"scpi":"CLOSE 000-999"},"Open_All":{"scpi":"OPEN 000-999"}}}"#).unwrap();
        let extras = sheet_extras(&root);
        let e = extras.get("3235").expect("the 3235's sheet");
        assert!(e.always_on);
        assert_eq!(e.on_the_hour, vec!["CLOSE 000-999", "OPEN 000-999"],
                   "names resolve through KOMAND, in order; an unknown one is skipped, never sent");
        assert_eq!(e.gap, std::time::Duration::from_millis(300));
        let _ = std::fs::remove_dir_all(&root);
    }
}
