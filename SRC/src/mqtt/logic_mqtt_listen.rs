// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
/**
 * Header: logic_mqtt_listen.rs
 * Purpose: The bus side of a catalogued instrument — its command path and its
 *          background check-in.
 * Description: One thread serves `…/Write` and answers on `…/Read`. A second
 *              sweeps every catalogued device on a thirty-second cycle and
 *              publishes what it found.
 *
 * The two threads share DEVICE_MAP and nothing else. A device served a command
 * in the last sweep is NOT checked in on: the command path already proved it
 * answers, and opening a second VISA session against an instrument that is
 * mid-transaction is a lock fight, not a health check.
 *
 * The sweep publishes onto topics that are true only as of the last sweep —
 * `status_bit`, `error`, `reachable`, `last_online`. It must never write the
 * discovery attributes (`manufacturer`, `model`, `raw_idn`), which are true from
 * the moment the device was catalogued onward. That split is the whole reason a
 * subscriber can tell what an instrument IS from how it is DOING.
 */

use rumqttc::{Client, MqttOptions, QoS, Event, Packet};
use std::time::Duration;
use std::sync::Mutex;
use std::collections::HashMap;
use std::thread;
use pyo3::prelude::*;
use crate::pyvisa_wrapper::{execute_query, execute_write, execute_status_and_errors, render_error_queue};

pub static DEVICE_MAP: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);
pub static DEVICE_LAST_ACTIVITY: Mutex<Option<HashMap<String, u64>>> = Mutex::new(None);
pub static DEVICE_FAILURES: Mutex<Option<HashMap<String, u8>>> = Mutex::new(None);
/// Instrument -> unix seconds its current answering spell began.
///
/// Presence in this map IS the claim that `last_online = -1` is already on the
/// broker for that device, which is what keeps the sweep from restating a
/// constant every thirty seconds per instrument. Removed when the device is
/// published unreachable, so a returning instrument starts a new spell.
pub static DEVICE_ONLINE_SINCE: Mutex<Option<HashMap<String, u64>>> = Mutex::new(None);

/// How long a device is left alone after it last answered something.
const QUIET_BEFORE_CHECK_IN: u64 = 30;

// Inline comment: Logic for update_device_map
pub fn update_device_map(topic: String, resource: String) {
    let mut map_guard = DEVICE_MAP.lock().unwrap();
    if map_guard.is_none() {
        *map_guard = Some(HashMap::new());
    }
    if let Some(map) = map_guard.as_mut() {
        map.insert(topic, resource);
    }
}

pub fn record_activity(topic_prefix: &str) {
    if let Ok(duration) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        let now = duration.as_secs();
        if let Ok(mut activity) = DEVICE_LAST_ACTIVITY.lock() {
            if activity.is_none() { *activity = Some(HashMap::new()); }
            activity.as_mut().unwrap().insert(topic_prefix.to_string(), now);
        }
        if let Ok(mut failures) = DEVICE_FAILURES.lock() {
            if failures.is_none() { *failures = Some(HashMap::new()); }
            failures.as_mut().unwrap().insert(topic_prefix.to_string(), 0);
        }
    }
}

/// Say the device is up, without claiming it just answered.
///
/// Deliberately separate from `record_activity`: calling that here would refresh
/// the activity clock on every sweep, the quiet window would never expire, and
/// a device that answered once would never be checked in on again.
///
/// Written ONCE per spell rather than once per sweep. `last_online` used to
/// carry `now` and be restamped every thirty seconds per instrument — a
/// timestamp is never equal to the last one, so nothing could dedupe it. It is
/// `-1` for as long as the instrument answers (see
/// `apkaudio_contracts::presence`) and `online_since` says when that started,
/// so both are constants and the sweep is silent about a bench that is fine.
fn publish_reachable(client: &Client, topic_prefix: &str, now: u64) {
    {
        let mut guard = DEVICE_ONLINE_SINCE.lock().unwrap();
        if guard.is_none() { *guard = Some(HashMap::new()); }
        let map = guard.as_mut().unwrap();
        if map.contains_key(topic_prefix) {
            return; // Already said so; nothing has changed since.
        }
        map.insert(topic_prefix.to_string(), now);
    }
    publish_patch(client, topic_prefix, &[
        ("last_online", serde_json::json!(apkaudio_contracts::presence::ONLINE_NOW)),
        ("online_since", serde_json::json!(now)),
        ("reachable", serde_json::json!(1)),
        ("connected", serde_json::json!(1)),
    ]);
}

/// Amend the device's ONE document and republish it whole — see
/// `crate::device_doc`. Says nothing when nothing changed.
fn publish_patch(client: &Client, topic_prefix: &str, fields: &[(&str, serde_json::Value)]) {
    if let Some(doc) = crate::device_doc::patch(topic_prefix, fields) {
        let _ = client.publish(topic_prefix, QoS::AtLeastOnce, true, doc.into_bytes());
    }
}

/// One check-in with one instrument. Returns whether it answered.
///
/// THE QUESTION IS `*STB?`, AND IT USED TO BE `*IDN?`.
///
/// `*IDN?` is vital exactly once — it is what turns a bare VISA resource string
/// into a manufacturer, a model and a category, and every topic below is built
/// out of that one answer. Asked again it returns the same string. This sweep
/// asked it of every device every thirty seconds, forever, and kept only
/// `is_ok()`: a whole VISA session spent to re-learn a constant, several
/// thousand times a day, publishing nothing.
///
/// `*STB?` costs the same session and answers with live state. An instrument
/// that answers it is exactly as alive as one that answers `*IDN?`, so liveness
/// still falls out of the same call — but now the call also brings back the
/// status byte and whatever is queued behind it, which is the part of a check-in
/// anyone actually needed.
fn check_in(client: &Client, topic_prefix: &str, resource_name: &str) -> bool {
    let Ok((status, errors)) = Python::with_gil(|py| execute_status_and_errors(py, resource_name))
    else {
        // The session never opened.
        return false;
    };
    let Some(status) = status else {
        // It opened, and then would not answer as an instrument. Reachable at
        // the socket is not the same as alive, and it is not published as alive.
        return false;
    };

    publish_patch(client, topic_prefix, &[
        ("status_bit", serde_json::json!(status)),
        ("error", serde_json::json!(render_error_queue(&errors))),
    ]);
    true
}

#[pyfunction]
#[pyo3(signature = (broker_ip, port, base_topic))]
// Inline comment: Logic for start_mqtt_daemon
pub fn start_mqtt_daemon(broker_ip: String, port: u16, base_topic: String) -> PyResult<()> {
    let mut mqttoptions = MqttOptions::new(format!("apkaudio-visa-daemon-{}", std::process::id()), &broker_ip, port);
    mqttoptions.set_keep_alive(Duration::from_secs(5));
    if let Some((username, password)) = apkaudio_contracts::broker_auth::credentials() {
        mqttoptions.set_credentials(username, password);
    }
    
    let (client, mut connection) = Client::new(mqttoptions, 10);
    
    let sub_topic = format!("{}/+/+/+/Write", base_topic.trim_end_matches('/'));
    let _ = client.subscribe(&sub_topic, QoS::AtLeastOnce);
    
    let client_heartbeat = client.clone();
    
    thread::spawn(move || {
        // Paced: an unpaced refusal here reconnects inside the same
        // millisecond. See apkaudio_contracts::broker_backoff.
        let mut backoff = apkaudio_contracts::broker_backoff::Backoff::new();
        for notification in connection.iter() {
            let Some(notification) = apkaudio_contracts::broker_backoff::step(
                "visa-listen", &mut backoff, notification, |e| matches!(e, rumqttc::ConnectionError::ConnectionRefused(_))) else {
                continue;
            };
            if let Event::Incoming(Packet::Publish(publish)) = notification {
                let topic = publish.topic.clone();
                let payload = String::from_utf8_lossy(&publish.payload).trim().to_string();
                
                // Skip empty payloads (initial topic creation)
                if payload.is_empty() {
                    continue;
                }
                
                // THERE IS A SECOND CONSUMER OF THIS EXACT FILTER, AND IT IS
                // THE ONE THAT RUNS.
                //
                // `apk-visa`'s write daemon (`bin/apk-visa/visa.rs`, was the
                // orchestrator's `services/visa.rs`) subscribes to
                // `APK.audio/System/Protocols/visa/Device/+/+/+/Write` — the
                // same shape `sub_topic` above builds — and the two disagree
                // about what the payload IS. This arm unwraps
                // `{correlation_id, command}` and executes only the command;
                // that one sends the WHOLE payload to the instrument
                // (`instrument::write`), so a JSON envelope arriving there is
                // sent as SCPI. Its reply is a `/Reply` envelope carrying
                // `{command, raw, resource}` — the command text, never the id
                // this arm echoes.
                //
                // Which one is the contract is UNSETTLED — PLAN-273.01. What is
                // settled is the reachability: `start_mqtt_daemon` below is a
                // `#[pyfunction]`, and its only caller was `Test/visa_tester.py`,
                // deleted with the Python probe. `Core/Cargo.toml:84` does
                // enable the `python` feature, so this code is compiled into
                // the shipped orchestrator — it is simply never entered from
                // it. Correct payload shape, unreachable entry point.
                //
                // Do not "fix" either arm to match the other without reading
                // that plan first: the running side's write queue deduplicates
                // identical pending payloads (`visa.rs:625`), so adding an id
                // to a payload changes what the queue collapses.
                if let Some(topic_prefix) = topic.strip_suffix("/Write") {
                    let resource_opt = {
                        let map_guard = DEVICE_MAP.lock().unwrap();
                        if let Some(map) = map_guard.as_ref() {
                            map.get(topic_prefix).cloned()
                        } else {
                            None
                        }
                    };
                    
                    if let Some(resource_name) = resource_opt {
                        // Parse JSON if possible to extract correlation_id and command
                        let mut correlation_id = None;
                        let mut command_to_execute = payload.clone();
                        
                        if let Ok(json_val) = serde_json::from_str::<serde_json::Value>(&payload) {
                            if let Some(cmd) = json_val.get("command").and_then(|v| v.as_str()) {
                                command_to_execute = cmd.to_string();
                            }
                            if let Some(cid) = json_val.get("correlation_id").and_then(|v| v.as_str()) {
                                correlation_id = Some(cid.to_string());
                            }
                        }

                        if command_to_execute.contains('?') {
                            // Query: command contains a '?' so read response via PyVISA
                            let query_res = Python::with_gil(|py| {
                                execute_query(py, &resource_name, &command_to_execute)
                            });
                            
                            let result_str = match query_res {
                                Ok(res) => {
                                    record_activity(topic_prefix);
                                    res
                                },
                                Err(e) => format!("ERROR: {}", e),
                            };
                            
                            let read_topic = format!("{}/Read", topic_prefix);
                            let write_topic = format!("{}/Write", topic_prefix);
                            
                            // Wrap result in JSON if correlation ID exists
                            let final_result = if let Some(cid) = correlation_id {
                                serde_json::json!({
                                    "correlation_id": cid,
                                    "result": result_str
                                }).to_string()
                            } else {
                                result_str
                            };
                            
                            let _ = client.publish(read_topic, QoS::AtLeastOnce, true, final_result.as_bytes());
                            let _ = client.publish(write_topic, QoS::AtLeastOnce, true, "".as_bytes());
                        } else {
                            // Write-only: send command via PyVISA
                            let write_res = Python::with_gil(|py| {
                                execute_write(py, &resource_name, &command_to_execute)
                            });
                            if write_res.is_ok() {
                                record_activity(topic_prefix);
                            }
                        }
                    }
                }
            }
        }
    });

    // ---------------------------------------------------------
    // Background check-in sweep
    // ---------------------------------------------------------
    thread::spawn(move || {
        loop {
            // Clone the map entries to avoid holding the lock during slow operations
            let devices: Vec<(String, String)> = {
                let map_guard = DEVICE_MAP.lock().unwrap();
                if let Some(map) = map_guard.as_ref() {
                    map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
                } else {
                    Vec::new()
                }
            };
            
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
            
            for (topic_prefix, resource_name) in devices {
                let last_active = {
                    let guard = DEVICE_LAST_ACTIVITY.lock().unwrap();
                    guard.as_ref().and_then(|m| m.get(&topic_prefix).copied()).unwrap_or(0)
                };
                
                // saturating, because a clock that steps backwards must not
                // underflow the window into "never check in again".
                if now.saturating_sub(last_active) <= QUIET_BEFORE_CHECK_IN {
                    // It answered the command path recently. Keep it green and
                    // leave it alone — see the module header on lock fights.
                    publish_reachable(&client_heartbeat, &topic_prefix, now);
                } else if check_in(&client_heartbeat, &topic_prefix, &resource_name) {
                    record_activity(&topic_prefix);
                    publish_reachable(&client_heartbeat, &topic_prefix, now);
                } else {
                    // One miss is not a verdict — it is usually an instrument
                    // that was busy. It gets a second ask before anything is
                    // published as unreachable.
                    thread::sleep(Duration::from_millis(1500));
                    if check_in(&client_heartbeat, &topic_prefix, &resource_name) {
                        record_activity(&topic_prefix);
                        publish_reachable(&client_heartbeat, &topic_prefix, now);
                    } else {
                        {
                            let mut guard = DEVICE_FAILURES.lock().unwrap();
                            if guard.is_none() { *guard = Some(HashMap::new()); }
                            let map = guard.as_mut().unwrap();
                            map.insert(topic_prefix.clone(), 2);
                        }
                        // The spell is over, so `last_online` stops being a
                        // tense and becomes a time: the moment this instrument
                        // last actually answered. Unlike a discovery agent this
                        // path does not retract the row, so that stamp stays on
                        // the table where somebody can read it.
                        {
                            let mut guard = DEVICE_ONLINE_SINCE.lock().unwrap();
                            if let Some(map) = guard.as_mut() {
                                map.remove(&topic_prefix);
                            }
                        }
                        let mut fields = vec![
                            ("reachable", serde_json::json!(0)),
                            ("connected", serde_json::json!(0)),
                            ("online_since", serde_json::Value::Null),
                        ];
                        if last_active > 0 {
                            fields.push(("last_online", serde_json::json!(last_active.to_string())));
                        }
                        publish_patch(&client_heartbeat, &topic_prefix, &fields);
                    }
                }
                
                // Sleep between devices to avoid network/GIL slamming
                thread::sleep(Duration::from_millis(500));
            }
            
            // Rest before next round-robin sweep
            thread::sleep(Duration::from_secs(30));
        }
    });
    
    Ok(())
}
