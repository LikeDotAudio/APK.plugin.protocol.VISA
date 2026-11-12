// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Putting it on the bus: queue-safe retained publishing that never parks a
//! runtime worker, one-field patches of a device document, and device deletes.

/// Change some fields of a device and republish its WHOLE document. A device
/// this process never published has no document to amend, so says nothing.
pub(super) fn publish_patch(client: &rumqttc::Client, prefix: &str, fields: &[(&str, serde_json::Value)]) {
    if let Some(doc) = apkaudio_bench::device_doc::patch(prefix, fields) {
        send_state(client, prefix, true, doc);
    }
}

/// Hand one QoS-1 message to `client` WITHOUT PARKING A RUNTIME WORKER.
///
/// `rumqttc::Client::publish` is a blocking flume send into a queue of 10. The
/// scan and the heartbeat are `tokio::spawn` tasks, and in the orchestrator that
/// runtime was the one `axum::serve` used: with the broker gone (the drain thread
/// sits in `broker_backoff`, up to 60 s) the eleventh publish parked a worker,
/// and enough of them parked the web API with it — the SPOG shape PLAN-3317.01
/// fixed in `spog_bridge.rs`. In `apk-visa` the other tasks on the runtime are
/// the scan's own, and the rule holds for the same reason.
///
/// NOT `try_publish` AND DROP, which is right for a fader and wrong here: these
/// are retained device documents, deletes and SCPI writes, and a dropped one is
/// a wrong bus until the next scan. So the fast path is `try_publish`; only a
/// full queue waits, and it waits inside `block_in_place`, which hands the
/// worker's other tasks (the HTTP server's among them) to another worker
/// first. Off the runtime — a plain thread — it simply waits, which is what a
/// dedicated thread is for. It must never be called on the thread that drives
/// the client's `Connection`: that thread is the only thing that empties the
/// queue (see the Clear handler in `spawn_visa_write_daemon`).
///
/// Returns whether the message was queued.
pub(crate) fn send_state(
    client: &rumqttc::Client,
    topic: impl Into<String>,
    retain: bool,
    payload: impl Into<Vec<u8>>,
) -> bool {
    let (topic, payload) = (topic.into(), payload.into());
    match client.try_publish(topic.clone(), rumqttc::QoS::AtLeastOnce, retain, payload.clone()) {
        Ok(()) => true,
        Err(_full_or_gone) => {
            match off_the_worker(|| client.publish(topic.clone(), rumqttc::QoS::AtLeastOnce, retain, payload)) {
                Ok(()) => true,
                Err(e) => {
                    apk_plugin_runner::elog!(error, "   🛑 [VISA] {topic} not published — {e}");
                    false
                }
            }
        }
    }
}

/// Run a call that may block without holding a runtime worker hostage.
///
/// `block_in_place` on a multi-thread runtime (the orchestrator's), a plain
/// call anywhere else: a current-thread runtime cannot hand its tasks away and
/// `block_in_place` panics there, and a plain thread has no worker to protect.
/// Same rule as `off_the_worker` in PLUGIN.MIDI (PLAN-3317.01).
pub(super) fn off_the_worker<T>(call: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(call)
        }
        _ => call(),
    }
}

/// Delete a device: its document, and every per-field leaf the old layout
/// ever wrote beneath it, so no fossil outlives the migration. MQTT has no
/// delete-by-wildcard; an empty retained payload per exact topic is the delete.
pub(crate) fn wipe_device(client: &rumqttc::Client, prefix: &str) {
    apkaudio_bench::device_doc::forget(prefix);
    send_state(client, prefix, true, Vec::<u8>::new());
    wipe_legacy_leaves(client, prefix);
}

/// Only the old per-field leaves under a device, leaving its document alone.
pub(crate) fn wipe_legacy_leaves(client: &rumqttc::Client, prefix: &str) {
    for leaf in apkaudio_bench::device_doc::LEGACY_LEAVES {
        // `Write`/`Read` are live channels of a device still in use; they are
        // emptied when the scan republishes it.
        if leaf == "Write" || leaf == "Read" {
            continue;
        }
        send_state(client, format!("{prefix}/{leaf}"), true, Vec::<u8>::new());
    }
}

/// PLAN-3317.01's follow-up, for VISA: a broker that has gone away must not
/// park the runtime the HTTP server shares.
#[cfg(test)]
mod tests {
    use super::{off_the_worker, send_state};
    use crate::visa::test_support::stalled_client;
    use std::time::{Duration, Instant};

    /// ONE worker, so the defect has nowhere to hide: a parked worker is the
    /// whole runtime, and the probe below never runs.
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn a_full_queue_never_parks_the_runtime_worker() {
        let (client, close) = stalled_client();
        // The scan's shape: a tokio task publishing retained documents, far
        // past the queue's 10.
        let scan = tokio::spawn(async move {
            let mut queued = 0usize;
            for n in 0..1_000 {
                if send_state(&client, format!("APK.audio/test/{n}"), true, b"{}".to_vec()) {
                    queued += 1;
                }
            }
            queued
        });
        // The HTTP server's shape: any other task on the same runtime. With
        // the blocking `publish` it would have waited behind the scan's worker
        // once the scan parked; with `block_in_place` it is handed on.
        for _ in 0..5 {
            let asked = Instant::now();
            let probe = tokio::spawn(async { tokio::task::yield_now().await });
            // Polled from this (non-worker) thread, so the deadline holds even
            // when the one worker is parked.
            while !probe.is_finished() {
                assert!(asked.elapsed() < Duration::from_millis(100),
                        "another task on the runtime waited {:?} behind a full MQTT queue", asked.elapsed());
                std::thread::sleep(Duration::from_millis(1));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!scan.is_finished(), "the retained sends are meant to WAIT for room, not be dropped");
        // The broker "comes back" as a closed channel: the parked send returns
        // and the rest fail fast rather than hang.
        drop(close);
        let queued = tokio::time::timeout(Duration::from_secs(5), scan)
            .await
            .expect("the scan task never came back after its queue went away")
            .unwrap();
        assert_eq!(queued, 10, "the first 10 fit the queue; nothing after the close is claimed as sent");
    }

    /// `block_in_place` panics on a current-thread runtime; the helper must
    /// not take any caller's runtime down for being the wrong flavour.
    #[tokio::test(flavor = "current_thread")]
    async fn off_the_worker_runs_on_a_current_thread_runtime() {
        assert_eq!(off_the_worker(|| 7), 7);
    }

    #[test]
    fn off_the_worker_runs_off_any_runtime() {
        assert_eq!(off_the_worker(|| 7), 7);
    }
}
