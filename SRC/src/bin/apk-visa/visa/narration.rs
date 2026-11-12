// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! What the scan says, on which topic, at which QoS: the live narration line
//! (`scan_log_topic`, droppable) and the retained scan state.

use super::publish::send_state;

// The scan's two topics live with the scan (PLAN-3316.01 step 6.6: they were
// in the orchestrator's main.rs, which only ever handed them here). The
// orchestrator's `discovered.rs` spells the state topic again for its read — it
// is the panel builder's rebuild cue.
/// Topic carrying live scan narration to anyone watching — currently the browser
/// console (`MqttProvider.jsx`), which subscribes and prints each line.
///
/// Non-retained on purpose: this is an *event stream*, not state. A late joiner
/// should not be shown the tail of a scan that finished an hour ago as though it
/// were happening now. The resulting device records ARE retained; the narration
/// about producing them is not.
pub(super) use apkaudio_visa::bus_topics::scan_log as scan_log_topic;

/// Retained scan state: `scanning` | `idle`.
///
/// Retained, unlike the log, because this IS state — a page loaded mid-scan
/// should know a scan is running. The Discovered-tab builder reads it and marks
/// every row amber while a scan is in flight, so a stale table cannot be
/// mistaken for a current one.
pub(super) use apkaudio_visa::bus_topics::scan_state as scan_state_topic;

pub(crate) fn set_scan_state(client: &rumqttc::Client, state: &str) {
    send_state(client, scan_state_topic(), true, state.as_bytes().to_vec());
}

/// Print a scan line to the container log AND publish it to the bus.
///
/// The container log is invisible to anyone running the UI — which is the whole
/// problem this solves. Everything that matters goes on the bus (design audit
/// §4.6); this is that principle applied to the scan.
pub(crate) fn scan_log(client: &rumqttc::Client, level: &str, message: impl AsRef<str>) {
    let message = message.as_ref();
    println!("   📡 [VISA SCAN] {message}");
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // THE LEVEL IS A CONTRACT NOW, AND FOR ITS WHOLE LIFE IT WAS A COMMENT.
    //
    // This used to be a `serde_json::json!` literal whose only declaration of
    // the level vocabulary was a trailing `// "info" | "ok" | "warn" | "error"`
    // on the field. `ok` is in that comment, on the wire, and toned green by
    // two front-end files -- and it was in NO vocabulary the contracts package
    // exported, because `LOG_LEVELS` judges a topic SEGMENT of the `System/Log`
    // family and this level rides in a PAYLOAD. So nothing anywhere could have
    // caught a typo here. `apkaudio_contracts::scan_log_line` is that
    // vocabulary, generated from the same zod schema the front end's shape
    // comes from. PLAN-1040.01.
    let line = match apkaudio_contracts::scan_log_line::line(level, message, ts) {
        Ok(line) => line,
        Err(fault) => {
            // A refusal must not cost the sentence: this is live-event
            // narration a human is watching, and losing the line entirely is a
            // worse outcome than toning it neutrally. Say what was wrong in the
            // container log -- the one reader that can act on it -- and send
            // the line as `info`, which is what every consumer already falls
            // back to for a level it cannot tone.
            apk_plugin_runner::elog!(warn, "   ⚠️  [VISA SCAN] {fault}");
            match apkaudio_contracts::scan_log_line::line("info", message, ts) {
                Ok(line) => line,
                Err(_) => return, // an empty message; there is nothing to narrate
            }
        }
    };
    let Ok(payload) = serde_json::to_string(&line) else { return };
    // QoS 0, non-retained: dropping a narration line under load is preferable to
    // slowing the scan down for it — and `try_publish` is what makes that true.
    // `publish` waited for room in the queue, so with the broker gone the
    // narration parked the scan's runtime worker (PLAN-3317.01 follow-up). The
    // line is already in the container log above.
    apk_plugin_runner::loopback::published(client.try_publish(scan_log_topic(), rumqttc::QoS::AtMostOnce, false, payload.into_bytes()).is_ok());
}

#[cfg(test)]
mod tests {
    use super::scan_log;
    use crate::visa::test_support::stalled_client;
    use std::time::{Duration, Instant};

    /// Narration is QoS 0 and droppable: a full queue costs the line, not the
    /// scan. 1,000 lines against a dead queue return at once.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn scan_narration_is_dropped_rather_than_waited_for() {
        let (client, _close) = stalled_client();
        let started = Instant::now();
        for n in 0..1_000 {
            scan_log(&client, "info", format!("line {n}"));
        }
        assert!(started.elapsed() < Duration::from_secs(2), "narration waited on the queue");
    }
}
