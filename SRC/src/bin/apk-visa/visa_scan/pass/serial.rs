// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Serial, negotiated rather than guessed at: the hunter's rows published.
//! Mute ports publish too.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::visa::scan_log;

/// The unit this plugin already holds a port for, when the hunter found that port busy.
///
/// BUSY BECAUSE IT IS OURS. The Write daemon keeps an identified meter's port
/// open; the hunter, asking the same port again, cannot open it and files it as
/// an anonymous `Serial_Port/ttyUSBn` — and the meter's own prefix, missing from
/// the pass, was wiped at settle once its last verification passed the TTL. On
/// the bench (2026-11-04) two 34401As were evicted that way every few minutes and
/// every command to them bounced "no connected resource". A busy port whose
/// resource the live map already gives a unit keeps that unit; no ghost row.
fn held_by_us(row_status: Option<&str>, resource: &str, held: &HashMap<String, String>) -> Option<String> {
    if row_status != Some("port-busy") {
        return None;
    }
    held.iter().find(|(_, r)| r.as_str() == resource).map(|(prefix, _)| prefix.clone())
}

/// Run the serial hunter when the sweep listed any ASRL resource, and publish
/// one row per port it reports.
pub(super) async fn publish_serial(
    mqtt_client: &rumqttc::Client,
    scan_topic_to_resource: &mut HashMap<String, String>,
    topic_to_resource: &Arc<Mutex<HashMap<String, String>>>,
    serial: &[String],
) {
    let held = topic_to_resource.lock().unwrap().clone();
    if !serial.is_empty() {
        let found = tokio::task::spawn_blocking(
            apkaudio_visa::serial_hunter::hunt).await.unwrap_or_default();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs()).unwrap_or(0);
        for row in apkaudio_visa::serial_publish::rows_for(found, now) {
            let status = row.fields.iter().find(|(k, _)| *k == "status").map(|(_, v)| v.as_str());
            if let Some(prefix) = held_by_us(status, &row.resource, &held) {
                scan_topic_to_resource.insert(prefix.clone(), row.resource.clone());
                scan_log(mqtt_client, "ok", format!("{} — port held by this plugin for {prefix}; kept", row.resource));
                continue;
            }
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


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_busy_port_this_plugin_holds_keeps_its_unit_and_nothing_else_does() {
        let mut held = HashMap::new();
        held.insert("APK.audio/System/Protocols/visa/Device/DMM/34401A/DevttyUSB2".to_string(),
                    "ASRL/dev/ttyUSB2::INSTR".to_string());
        assert_eq!(held_by_us(Some("port-busy"), "ASRL/dev/ttyUSB2::INSTR", &held).as_deref(),
                   Some("APK.audio/System/Protocols/visa/Device/DMM/34401A/DevttyUSB2"));
        assert_eq!(held_by_us(Some("port-busy"), "ASRL/dev/ttyUSB9::INSTR", &held), None,
                   "busy, but not ours: another process — reported as before");
        assert_eq!(held_by_us(Some("mute"), "ASRL/dev/ttyUSB2::INSTR", &held), None,
                   "only a busy port: a mute one is a real finding");
    }
}
