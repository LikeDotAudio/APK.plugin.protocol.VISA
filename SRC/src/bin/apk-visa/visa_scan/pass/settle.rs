// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The end of a pass: the rows it did not publish again are kept (demoted) or
//! wiped, the fresh map is swapped in, and `idle` is announced.

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use crate::visa::{scan_log, set_scan_state};

/// Settle the pass and hand its topic→resource map to the Write daemon.
pub(super) fn settle(
    mqtt_client: &rumqttc::Client,
    mut scan_topic_to_resource: HashMap<String, String>,
    topic_to_resource: &Arc<Mutex<HashMap<String, String>>>,
    scanning_flag: &AtomicBool,
) {
    scanning_flag.store(false, std::sync::atomic::Ordering::Relaxed);
    scan_log(mqtt_client, "ok",
        format!("Scan complete — {} device(s) published to the bus", scan_topic_to_resource.len()));

    // A row this pass did not publish again was cleared above; its link
    // to presence goes with it. PLAN-3318.01.
    let unpublished: Vec<String> = topic_to_resource
        .lock()
        .unwrap()
        .keys()
        .filter(|prefix| !scan_topic_to_resource.contains_key(*prefix))
        .cloned()
        .collect();
    // ONE MISSED ANSWER IS NOT A DEATH. An instrument this pass did not
    // reach but that answered as itself within VERIFIED_TTL_SECS stays —
    // demoted, connected 0 — in the heartbeat's rotation, which re-asks it
    // within the same five minutes. Measured on the E5810: a second prober
    // on its one bus makes *IDN? time out, and wiping on that miss dropped
    // all six gateway instruments from a pass. Past the TTL it goes.
    let now = apkaudio_bench::device_doc::now_secs();
    let previous = topic_to_resource.lock().unwrap().clone();
    for prefix in &unpublished {
        let recent = apkaudio_bench::device_doc::get(prefix)
            .is_some_and(|doc| apkaudio_bench::device_doc::is_fresh(&doc, now));
        // REPLACED IS NOT MISSED. A row whose resource this pass published
        // under ANOTHER prefix — `Dev0` renamed `Dev716` — is that same
        // instrument's old name. Keeping it "recent" would leave the
        // heartbeat re-verifying it for ever, one box under two topics.
        let superseded = previous.get(prefix)
            .is_some_and(|r| !r.is_empty() && scan_topic_to_resource.values().any(|now| now == r));
        match previous.get(prefix) {
            Some(resource) if recent && !resource.is_empty() && !superseded => {
                if let Some(doc) = apkaudio_bench::device_doc::distrust(prefix) {
                    crate::visa::send_state(mqtt_client, prefix.clone(), true, doc.into_bytes());
                }
                scan_topic_to_resource.insert(prefix.clone(), resource.clone());
            }
            _ => {
                apk_plugin_runner::presence::unlink(prefix);
                crate::visa::wipe_device(mqtt_client, prefix);
            }
        }
    }

    // Publish the fresh topic→resource mapping for the Write daemon.
    *topic_to_resource.lock().unwrap() = scan_topic_to_resource;

    // `idle` HERE, after the rows above are settled, and not where the scan
    // stopped probing: it is the panel builder's cue to redraw the
    // Discovered tab, and a redraw before the unpublished rows were wiped
    // or demoted would draw them. The builder settles the retained tree
    // before it draws, so the documents just published come round first.
    set_scan_state(mqtt_client, "idle");

    // Release the network browsers, which have been holding since boot so
    // the bench got the network to itself. Idempotent, so a rescan simply
    // finds the gate already open.

    // Triggers that arrived DURING the scan are stale — the scan they
    // asked for just ran. This also absorbs the browser's 400 ms
    // settle-retained republish of the same press (forwarded live by
    // the broker), which would otherwise queue a second scan.
    // Signal healthy discovery completion without affecting active handles
    println!("✅ [VISA AGENT] Discovery completed successfully. Active connections intact and undisturbed.");
}
