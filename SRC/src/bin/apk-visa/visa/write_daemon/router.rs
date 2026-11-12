// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The reader thread: drives the daemon's `Connection` and routes each publish
//! — Clear, Refresh, Rescan, or a `…/Write` handed to the queue.

use apkaudio_bench::trigger::is_truthy as is_truthy_trigger;

use super::queue::{enqueue, WriteQueue};
use super::refresh::refresh_serial;
use super::reply::publish_reply_from_reader;
use super::topics::{clear_topic, refresh_topic, rescan_topic, subscriptions};
use crate::visa::harvest::harvest_retained_device_prefixes;
use crate::visa::publish::wipe_device;

/// Start the thread. It is the ONLY thing that empties `mqtt_client_sub`'s
/// queue, so nothing it runs may wait on that queue (see the Clear handler).
#[allow(clippy::too_many_arguments)]
pub(super) fn spawn(
    mut mqtt_connection_sub: rumqttc::Connection,
    mqtt_client_sub: rumqttc::Client,
    topic_to_resource: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>,
    rescan_tx: tokio::sync::mpsc::Sender<()>,
    daemon_host_sub: String,
    daemon_port: u16,
    write_queue: WriteQueue,
) {
    std::thread::spawn(move || {
        let (clear, refresh, rescan) = (clear_topic(), refresh_topic(), rescan_topic());
        // THE HOUR: the phase last put in force, so a cycle starts on the edge.
        let mut hour_phase = apkaudio_visa::the_hour::Phase::Running;
        // A BROKER THAT IS AWAY IS WAITED OUT, NOT HAMMERED (RP-08). An `Err`
        // used to be dropped and the next `iter()` turn reconnected at once —
        // a hot loop for as long as the broker was down. `broker_backoff::step`
        // sleeps the house backoff on an error and resets it on the next good
        // event.
        let mut backoff = apkaudio_contracts::broker_backoff::Backoff::new();
        for notification in mqtt_connection_sub.iter() {
            let Some(event) = apkaudio_contracts::broker_backoff::step(
                "visa:write-daemon",
                &mut backoff,
                notification,
                |e| matches!(e, rumqttc::ConnectionError::ConnectionRefused(_)),
            ) else {
                continue;
            };
            if let rumqttc::Event::Incoming(rumqttc::Packet::ConnAck(_)) = event {
                for filter in subscriptions() {
                    let _ = mqtt_client_sub.try_subscribe(filter, rumqttc::QoS::AtLeastOnce);
                }
                continue;
            }
            if let rumqttc::Event::Incoming(rumqttc::Packet::Publish(publish)) = event {
                let topic = publish.topic.clone();
                let payload = String::from_utf8_lossy(&publish.payload).trim().to_string();

                if topic == clear {
                    // Same retained-vs-live rule as rescan: a retained replay at
                    // boot must not wipe the registry.
                    if !publish.retain && is_truthy_trigger(&payload) {
                        println!("   🧹 [VISA MQTT] Clear requested — wiping retained device topics");
                        // Harvest what is actually retained, then delete each by
                        // publishing an empty retained payload. MQTT has no
                        // delete-by-wildcard, and the in-memory map only knows
                        // about devices this process found — anything left by an
                        // earlier run would otherwise survive forever.
                        // ON ITS OWN THREAD, NOT THIS ONE. This thread drives
                        // `mqtt_connection_sub`, the only thing that empties
                        // `mqtt_client_sub`'s queue of 10; one device is 1 + the
                        // legacy leaves publishes, so a Clear of more than a
                        // device or two waited here for room only this thread
                        // could make, and the daemon hung for good — no outage
                        // needed (PLAN-3317.01's loose end).
                        let (client, host, map) =
                            (mqtt_client_sub.clone(), daemon_host_sub.clone(), topic_to_resource.clone());
                        std::thread::spawn(move || {
                            let prefixes = harvest_retained_device_prefixes(&host, daemon_port);
                            for prefix in &prefixes {
                                wipe_device(&client, prefix);
                            }
                            map.lock().unwrap().clear();
                            println!("   🧹 [VISA MQTT] cleared {} device(s)", prefixes.len());
                        });
                    }
                    continue;
                }

                if topic == refresh {
                    // Live presses only, like Rescan and Clear. On its own
                    // thread: the hunt holds a port for up to a second, and
                    // this thread is the one that drains the client's queue.
                    if !publish.retain && payload.starts_with("ASRL") {
                        let (client, map, rescan) =
                            (mqtt_client_sub.clone(), topic_to_resource.clone(), rescan_tx.clone());
                        let resource = payload.clone();
                        std::thread::spawn(move || refresh_serial(&client, &map, &rescan, &resource));
                    }
                    continue;
                }

                if topic == rescan {
                    // Retained messages are state, not commands: only a live
                    // press triggers (the browser's settle-retained publish
                    // and boot-time retained replay must not start scans).
                    if !publish.retain && is_truthy_trigger(&payload) {
                        println!("   🔁 [VISA MQTT] Rescan requested via {}", topic);
                        let _ = rescan_tx.try_send(()); // full channel = scan already pending
                    }
                    continue;
                }

                // THE HOUR (retained state, so a replay counts: a plugin that
                // comes up mid-boom must know it is mid-boom). Empty = running.
                if topic == apkaudio_visa::the_hour::TOPIC {
                    let phase = apkaudio_visa::the_hour::ingest(&payload);
                    if phase != hour_phase {
                        super::the_hour::on_phase(&mqtt_client_sub, &topic_to_resource, &write_queue, phase);
                    }
                    hour_phase = phase;
                    continue;
                }

                // THE PERSON'S EAR (`visa::ear_proof`): Yes / No for a
                // listen-only unit's on-connect clicks. On its own thread —
                // this one drains the client's queue.
                if let Some(topic_prefix) = topic.strip_suffix(&format!("/{}", crate::visa::ear_proof::LEAF)) {
                    if !payload.is_empty() {
                        let (client, prefix, bytes, retain) =
                            (mqtt_client_sub.clone(), topic_prefix.to_string(), publish.payload.to_vec(), publish.retain);
                        std::thread::spawn(move || super::ear::take_answer(&client, &prefix, &bytes, retain));
                    }
                    continue;
                }

                if payload.is_empty() { continue; }

                if let Some(topic_prefix) = topic.strip_suffix("/Write") {
                    // THE HOUR HOLDS EVERY WRITE through `boom` and
                    // `reconnecting`: the bench is shut down. Bounced and
                    // said, never queued for later — a command replayed after
                    // the reconnect is a command nobody is waiting for.
                    if apkaudio_visa::the_hour::writes_held() {
                        let until = apkaudio_contracts::time::iso_from_unix_ms(apkaudio_visa::the_hour::until_ms());
                        println!("   🕐 [VISA MQTT] the hour holds {topic_prefix} — bounced: {payload}");
                        publish_reply_from_reader(&mqtt_client_sub, topic_prefix, &payload,
                                      &format!("held: the hour — every instrument is shut down and reconnecting until {until}; send it again after"));
                        continue;
                    }
                    // An EMPTY resource is not a resource.
                    //
                    // Device prefixes are adopted from the retained tree at boot,
                    // before any scan has resolved them to a VISA address, so the
                    // map answers Some("") for a device that is known-about but
                    // not yet connected. That passed the `if let Some` guard and
                    // ran the command against nothing — `Executing on  -> :FREQ…`
                    // followed by VI_ERROR_INV_RSRC_NAME, once per control the
                    // panel published on load.
                    //
                    // Bounce instead: say so once, and drop it. A command sent
                    // before the instrument is reachable has nowhere to go, and
                    // pretending otherwise fills the log with failures that look
                    // like instrument faults rather than a timing window.
                    let resource = topic_to_resource
                        .lock()
                        .unwrap()
                        .get(topic_prefix)
                        .cloned()
                        .filter(|r| !r.trim().is_empty());
                    if resource.is_none() {
                        println!("   ↩️  [VISA MQTT] no connected resource for {topic_prefix} — bounced: {payload}");
                        // Said, not just logged: whoever sent it is waiting.
                        publish_reply_from_reader(&mqtt_client_sub, topic_prefix, &payload,
                                      "bounced: no connected resource for this device right now");
                    }
                    if let Some(resource_name) = resource {
                        // Hand off and go straight back to reading the socket —
                        // see `worker` for why this must not run inline.
                        // A write that lands while the hour's cycle is still
                        // re-opening links waits for it (`the_hour::defer`).
                        if super::the_hour::cycling()
                            && super::the_hour::defer(topic_prefix, &resource_name, &payload) {
                            continue;
                        }
                        let (lock, cvar) = &*write_queue;
                        let mut q = lock.lock().unwrap();
                        enqueue(&mut q, topic_prefix, resource_name, payload.clone());
                        cvar.notify_one();
                    }
                }
            }
        }
    });
}
