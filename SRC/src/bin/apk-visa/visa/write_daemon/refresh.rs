// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Re-hunting one serial port on request and republishing its one document.

use crate::visa::narration::scan_log;
use crate::visa::publish::send_state;

/// Re-hunt one serial port and republish its one document — see REFRESH_TOPIC.
///
/// Written to the topic the instrument already has, so a refresh never moves
/// or renumbers a row. An answer from a DIFFERENT model is not filed here: that
/// is a re-categorisation, which a full pass does properly, so one is asked for.
/// A port that does not answer loses ITS presence (`distrust`) and nothing
/// else's. A port with no declared or cached settings is left alone — see
/// `serial_hunter::hunt_port`.
pub(super) fn refresh_serial(
    client: &rumqttc::Client,
    topic_to_resource: &std::sync::Mutex<std::collections::HashMap<String, String>>,
    rescan_tx: &tokio::sync::mpsc::Sender<()>,
    resource: &str,
) {
    use apkaudio_bench::device_doc;
    let prefix = topic_to_resource.lock().unwrap().iter()
        .find(|(_, r)| r.as_str() == resource).map(|(p, _)| p.clone());
    let Some(prefix) = prefix else {
        scan_log(client, "warn", format!("refresh: {resource} is not a published instrument — ignored"));
        return;
    };
    let path = resource.trim_start_matches("ASRL").trim_end_matches("::INSTR");
    let Some(finding) = apkaudio_visa::serial_hunter::hunt_port(path) else {
        if let Some(payload) = device_doc::distrust(&prefix) {
            send_state(client, prefix.clone(), true, payload.into_bytes());
        }
        scan_log(client, "warn", format!("refresh: {path} is not a port on this machine now — {prefix} offline"));
        return;
    };
    if finding.status == apkaudio_visa::serial_hunter::Status::Skipped {
        scan_log(client, "warn", format!("refresh: {path} not asked — {}", finding.evidence));
        return;
    }
    let now = device_doc::now_secs();
    let Some(row) = apkaudio_visa::serial_publish::rows_for(vec![finding], now).pop() else { return };
    // `…/<type>/<model>/Dev<n>`: the same type and model is the same row.
    let family = |p: &str| p.rsplit_once('/').map(|(head, _)| head.to_string());
    if !row.commandable {
        if let Some(payload) = device_doc::distrust(&prefix) {
            send_state(client, prefix.clone(), true, payload.into_bytes());
        }
        scan_log(client, "warn", format!("refresh: {resource} did not answer — {prefix} offline"));
    } else if family(&row.topic_prefix) == family(&prefix) {
        let mut doc = device_doc::from_pairs(row.fields.iter().map(|(k, v)| (*k, v.clone())));
        doc.insert(device_doc::VERIFIED_AT.to_string(), serde_json::Value::from(now));
        send_state(client, prefix.clone(), true, device_doc::put(&prefix, doc).into_bytes());
        scan_log(client, "ok", format!("refresh: {}", row.message));
    } else {
        scan_log(client, "warn", format!(
            "refresh: a different instrument answers on {resource} ({}) — asking for a full rescan to refile it",
            row.message));
        let _ = rescan_tx.try_send(());
    }
}
