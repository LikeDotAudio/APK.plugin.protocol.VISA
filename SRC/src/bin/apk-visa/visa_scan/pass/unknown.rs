// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Found on the bus, silent to `*IDN?`: gateway-listed addresses published as
//! Unknown rather than dropped.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::visa::scan_log;

use super::declared_presence::{declared_presence, DeclaredPresence};

/// ── FOUND ON THE BUS, SILENT TO `*IDN?` ─────────────────────────────
///
/// A gateway's Find listed the address and nothing answered who it is:
/// a frame's slot (`gpib7,30,1` — a module of an HP 66000A), a unit
/// busy on its one bus, a listen-only box nobody has declared. It was
/// logged and dropped, so a device the gateway could SEE was on no
/// list. It is published now as Unknown, `status: listed` — KINDA, not
/// Online: connected 0, no `verified_at`, so it goes the pass its listing
/// goes (owner, 2026-11-05: a pulled 66000A module still read Online) —
/// and asked `*IDN?` again next pass like everything else. A person can
/// declare what it is (INSTRUMENTS/_komand/declared.json).
/// Declared instruments and anything that identified on another pass
/// already hold their resource and are left alone.
pub(super) fn publish_unknown(
    mqtt_client: &rumqttc::Client,
    mut silent: Vec<String>,
    scan_topic_to_resource: &mut HashMap<String, String>,
    topic_to_resource: &Arc<Mutex<HashMap<String, String>>>,
    gateway_listings: &HashMap<String, Option<Vec<String>>>,
) {
    silent.sort();
    silent.dedup();
    let bus_address = |r: &str| apkaudio_visa::scanner::gpib_behind_gateway(r);
    // Identified rows from the last pass still inside VERIFIED_TTL_SECS:
    // a busy instrument keeps its own (demoted) row below, never an
    // Unknown twin beside it.
    let held: Vec<(String, String)> = {
        let now = apkaudio_bench::device_doc::now_secs();
        topic_to_resource.lock().unwrap().iter()
            .filter(|(prefix, _)| !prefix.contains("/Device/Unknown/Unknown/"))
            .filter(|(prefix, _)| apkaudio_bench::device_doc::get(prefix)
                .is_some_and(|doc| apkaudio_bench::device_doc::is_fresh(&doc, now)))
            .filter_map(|(_, r)| bus_address(r))
            .collect()
    };
    for resource in silent {
        let Some(at) = bus_address(&resource) else { continue };
        if scan_topic_to_resource.values().any(|r| bus_address(r).as_ref() == Some(&at))
            || held.contains(&at)
        {
            continue;
        }
        if declared_presence(&resource, gateway_listings) != DeclaredPresence::Listed {
            continue;
        }
        let bus = apkaudio_visa::scanner::gpib_behind_gateway(&resource)
            .map(|(_, d)| d)
            .unwrap_or_default();
        let dev_id = apkaudio_bench::dev_id::dev_id(&resource, "");
        let topic_prefix = apkaudio_visa::bus_topics::device_prefix("Unknown", "Unknown", &dev_id);
        scan_topic_to_resource.insert(topic_prefix.clone(), resource.clone());
        let mut pairs: Vec<(&str, String)> = [
            ("model", "Unknown"),
            ("manufacturer", "Unknown"),
            ("device_type", "Unknown"),
            ("resource", resource.as_str()),
            ("notes", "Listed on its gateway's GPIB bus; has not answered *IDN?"),
            ("serial", ""),
            ("firmware", ""),
            ("raw_idn", ""),
        ].map(|(k, v)| (k, v.to_string())).to_vec();
        // KINDA: listed, not answering — never Online (see `unverified_fields`).
        pairs.extend(super::declared_presence::unverified_fields(
            "listed", true, "listed on its gateway's bus find; has not answered *IDN?"));
        let doc = apkaudio_bench::device_doc::from_pairs(pairs);
        crate::visa::send_state(mqtt_client, topic_prefix.clone(), true,
            apkaudio_bench::device_doc::put(&topic_prefix, doc).into_bytes());
        crate::visa::send_state(mqtt_client, format!("{topic_prefix}/Write"), true, Vec::<u8>::new());
        crate::visa::send_state(mqtt_client, format!("{topic_prefix}/Read"), true, Vec::<u8>::new());
        scan_log(mqtt_client, "warn", format!(
            "unknown device at {bus} ({resource}) — listed on the bus, no *IDN? answer"));
    }
}
