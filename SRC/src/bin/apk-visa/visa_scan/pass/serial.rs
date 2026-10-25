// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Serial, negotiated rather than guessed at: the hunter's rows published.
//! Mute ports publish too.

use std::collections::HashMap;

use crate::visa::scan_log;

/// Run the serial hunter when the sweep listed any ASRL resource, and publish
/// one row per port it reports.
pub(super) async fn publish_serial(
    mqtt_client: &rumqttc::Client,
    scan_topic_to_resource: &mut HashMap<String, String>,
    serial: &[String],
) {
    if !serial.is_empty() {
        let found = tokio::task::spawn_blocking(
            apkaudio_visa::serial_hunter::hunt).await.unwrap_or_default();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs()).unwrap_or(0);
        for row in apkaudio_visa::serial_publish::rows_for(found, now) {
            scan_topic_to_resource.insert(row.topic_prefix.clone(), row.resource.clone());
            let mut doc = apkaudio_bench::device_doc::from_pairs(row.fields.iter().map(|(k, v)| (*k, v.clone())));
            if apkaudio_bench::device_doc::text(&doc, "connected") == "1" {
                doc.insert(apkaudio_bench::device_doc::VERIFIED_AT.to_string(), serde_json::Value::from(now));
                // A port that answered is present, and says where — the same
                // claim-and-link the network scan makes (see `claim_presence`).
                if let Some(presence) = crate::visa::claim_presence(&row.resource, &doc) {
                    doc.insert("presence_topic".to_string(), serde_json::Value::String(presence));
                }
            }
            crate::visa::send_state(mqtt_client, row.topic_prefix.clone(), true,
                apkaudio_bench::device_doc::put(&row.topic_prefix, doc).into_bytes());
            for key in ["Write", "Read"].iter().take(if row.commandable { 2 } else { 0 }) {
                crate::visa::send_state(mqtt_client, format!("{}/{}", row.topic_prefix, key), true, Vec::<u8>::new());
            }
            scan_log(mqtt_client, row.level, row.message);
        }
    }
}
