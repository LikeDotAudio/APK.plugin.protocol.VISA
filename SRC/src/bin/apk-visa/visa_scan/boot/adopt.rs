// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Boot adoption: what is ALREADY retained on the broker seeds the cleanup
//! map, and is republished as stale until it answers again.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::visa::harvest_retained_documents;

/// Seed the cleanup map from what is ALREADY retained on the broker.
///
/// Retained topics outlive this process; the in-memory map does not. After
/// a restart the agent had no record of what it had published, so device
/// topics from previous runs were never cleared — they simply accumulated.
/// The visible symptom was one instrument appearing as several rows in the
/// Discovered tab, each a fossil of an earlier scan, and no rescan could
/// remove them because nothing knew they existed.
///
/// Harvesting them at boot makes the existing cleanup work across
/// restarts, which is what it always intended to do.
pub(in crate::visa_scan) fn adopt_retained(
    mqtt_client: &rumqttc::Client,
    host: &str,
    port: u16,
    topic_to_resource: &Arc<Mutex<HashMap<String, String>>>,
) {
    // Run on a plain OS thread, NOT this one.
    //
    // This task is a `tokio::spawn`, so it runs on a runtime worker.
    // `harvest_retained_device_prefixes` iterates a blocking rumqttc
    // `Connection`, and that iterator calls `Runtime::block_on`
    // internally (rumqttc client.rs:433) — starting a runtime from
    // inside one, which tokio panics on. The panic killed this whole
    // task before it ever scanned, so no VISA device topics were ever
    // published and every instrument silently vanished from the
    // Discovered tab. A plain thread carries no runtime context, so
    // rumqttc's own runtime is free to block there.
    //
    // The other `connection.iter()` calls in this file were already on
    // `std::thread::spawn` for the same reason; this one was the outlier.
    let harvested_docs = {
        let host = host.to_string();
        std::thread::spawn(move || harvest_retained_documents(&host, port))
            .join()
            .unwrap_or_default()
    };
    // WHAT THE BUS REMEMBERS IS NOT WHAT IS TRUE NOW. Boot is a clean
    // slate of trust, before the first scan: every retained document
    // is adopted into this process's store (so the heartbeat and the
    // scan can amend it) and republished at once as stale — connected
    // 0, reachable 0, its `verified_at` left as it was so its age stays
    // readable. It is present again only after answering `*IDN?` as
    // itself. Under `--no-scan` this is what stops yesterday's bench
    // reading green; its resources stay as hints for the heartbeat.
    //
    // A prefix known only from the old per-field leaves has no document
    // to demote and is wiped outright; every other one has its legacy
    // leaves wiped, which the top-of-pass wipe used to do.
    let mut demoted = 0usize;
    let mut harvested: HashMap<String, String> = Default::default();
    for (prefix, (resource, doc)) in harvested_docs {
        match doc {
            Some(doc) => {
                crate::visa::wipe_legacy_leaves(mqtt_client, &prefix);
                if let Some(payload) = apkaudio_bench::device_doc::adopt(&prefix, doc) {
                    crate::visa::send_state(mqtt_client, prefix.clone(), true, payload.into_bytes());
                    demoted += 1;
                }
            }
            None => crate::visa::wipe_device(mqtt_client, &prefix),
        }
        harvested.insert(prefix, resource);
    }
    if demoted > 0 {
        println!("   ⏳ [VISA AGENT] {demoted} retained device(s) republished as stale until they answer again");
    }
    if !harvested.is_empty() {
        let with_address = harvested.values().filter(|r| !r.is_empty()).count();
        println!("   🧹 [VISA AGENT] adopted {} retained device prefix(es) from a previous run ({} with a known address)",
                 harvested.len(), with_address);
        let mut map = topic_to_resource.lock().unwrap();
        for (prefix, resource) in harvested {
            // The address is kept, not discarded. The cleanup only needs
            // the keys, but the first scan of this run uses the values as
            // its warm start — see the WARM START note in `pass::warm`.
            let entry = map.entry(prefix).or_insert_with(String::new);
            if entry.is_empty() {
                *entry = resource;
            }
        }
    }
}
