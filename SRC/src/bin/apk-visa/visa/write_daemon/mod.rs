// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The VISA write daemon: live SCPI over `…/Write`, answered on `/Reply`, plus
//! the Rescan / Clear / Refresh triggers. Owns one MQTT client; a router thread
//! reads it and a worker thread talks to the instruments.

mod diagnose;
mod ear;
mod envelope;
mod queue;
mod red_flag;
mod refresh;
mod reply;
mod router;
mod the_hour;
mod topics;
mod worker;
pub(crate) use worker::say_activity;

use apkaudio_visa::settings::settings;


/// VISA Write daemon + rescan listener. Owns its own MQTT connection on a
/// dedicated OS thread (rumqttc sync iter blocks). `topic_to_resource` is
/// shared with the scan loop, which swaps in a fresh mapping per scan;
/// a non-retained truthy publish on .../Device/Rescan signals that loop.
pub(crate) fn spawn_visa_write_daemon(
    topic_to_resource: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>,
    rescan_tx: tokio::sync::mpsc::Sender<()>,
    daemon_host: String,
    daemon_port: u16,
) {
    println!("🚀 [VISA AGENT] Starting MQTT Daemon for live SCPI commands + rescan/clear triggers...");
    // The runner's session constructor (W02): credentials, keep-alive 30 s,
    // a per-process client id.
    // An instrument reply can be far larger than a control value. One N9340B
    // trace is 461 samples — roughly 8 KB of text — and asking for all four
    // plus the span returns about 31 KB. rumqttc's default packet limit is
    // 10 KB, so those publishes were dropped on send: the query ran, the
    // instrument answered, and nothing ever appeared on the bus. Matches the
    // 256 MB the KOMAND agent already allows on its side.
    let (mqtt_client_sub, mqtt_connection_sub) = apk_plugin_runner::session::Session::new("visa", "write")
        .to(&daemon_host, daemon_port)
        .max_packet(settings().mqtt_max_packet_bytes)
        .capacity(10)
        .connect();

    // THERE IS A SECOND CONSUMER OF THIS EXACT FILTER, AND IT IS NOT REACHED.
    //
    // `apkaudio-visa`'s own `mqtt/logic_mqtt_listen.rs:165-216` serves the same
    // `…/+/+/+/Write` shape and reads a DIFFERENT payload: it unwraps
    // `{correlation_id, command}`, executes only the command, and echoes
    // `{correlation_id, result}` back on `/Read`. This consumer sends the whole
    // `{correlation_id, result}` back on `/Read`. This consumer sends the whole
    // payload to the instrument (`instrument::write_bytes` in `worker.rs`), so
    // that envelope would go out as SCPI — the two are not interchangeable and
    // neither file named the other until PLAN-273.01.
    //
    // Reachability is the asymmetry: that arm is only entered through
    // `start_mqtt_daemon`, a `#[pyfunction]` behind the `python` feature, whose
    // one caller was `Test/visa_tester.py` (deleted with the Python probe).
    // This thread is started by `apk-visa`. So there is one contract on the
    // wire today and two written down, and WHICH ONE IS THE CONTRACT IS AN OPEN
    // DECISION, not an oversight.
    //
    // THE ID IS BROUGHT HERE (ROAD-3616, `envelope`): this consumer now also
    // takes `{command, correlation_id}` on `/Write`, sends only the command,
    // and echoes `correlation_id` on `/Reply` beside `command` — so an asker
    // matches its own answer, not the first one with the same command text.
    // A bare SCPI payload is unchanged. `queue::enqueue` keeps the envelope
    // whole, so its "byte-identical pending query" rule folds only one
    // asker's repeats, never two askers' questions into one answer.
    //
    // The four subscriptions (`topics::subscriptions`) are made by the router on
    // every ConnAck, so a reconnect — paced by `broker_backoff` there — comes
    // back subscribed.

    // The queue between the two threads: see `queue` for what it drops.
    let write_queue: queue::WriteQueue =
        std::sync::Arc::new((std::sync::Mutex::new(std::collections::VecDeque::new()), std::sync::Condvar::new()));

    worker::spawn(write_queue.clone(), mqtt_client_sub.clone(), rescan_tx.clone());
    // The declared instruments' top-of-the-hour commands (the router's chak-chuck).
    super::declared_registry::spawn_chime(mqtt_client_sub.clone());
    router::spawn(mqtt_connection_sub, mqtt_client_sub, topic_to_resource, rescan_tx,
                  daemon_host, daemon_port, write_queue);
}

/// A command sent outside the queue (the top-of-the-hour chime), said on the
/// device's `/Reply` like any other: `done`, or the error.
pub(super) fn publish_done(client: &rumqttc::Client, topic_prefix: &str, resource: &str, command: &str,
                           outcome: Result<(), &str>) {
    reply::publish_reply(client, topic_prefix, resource, command, outcome.map(|()| reply::Answer::Done));
}
