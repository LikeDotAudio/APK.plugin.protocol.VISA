// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The VISA background services: liveness heartbeat, and the write daemon.
//!
//! Split out of the orchestrator's `main.rs` for WP-18 / PLAN-45.02, and out of
//! the orchestrator altogether for PLAN-3316.01 step 6.6: it is `apk-visa`'s now.
//!
//! Both own a MQTT client of their own and are spawned once from `visa_scan`. The
//! heartbeat's contract is the important one and it is a hard-won constraint:
//! it probes with a REAL VISA session, never a raw socket, because knocking on
//! the VXI-11 RPC portmapper wedged this bench's LAN-GPIB gateways until they
//! were power-cycled. See `spawn_visa_heartbeat`'s own docs.

use crate::visa_constants::{VISA_PROBE_SCRIPT, VISA_WRITE_SCRIPT, VXI11_CLIENT_PY};
use apkaudio_bench::trigger::is_truthy as is_truthy_trigger;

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
pub(crate) const SCAN_LOG_TOPIC: &str = "APK.audio/System/Protocols/visa/Scan/Log";

/// Retained scan state: `scanning` | `idle`.
///
/// Retained, unlike the log, because this IS state — a page loaded mid-scan
/// should know a scan is running. The Discovered-tab builder reads it and marks
/// every row amber while a scan is in flight, so a stale table cannot be
/// mistaken for a current one.
pub(crate) const SCAN_STATE_TOPIC: &str = "APK.audio/System/Protocols/visa/Scan/State";

/// Seconds between heartbeat probes. `APKAUDIO_VISA_HEARTBEAT_SECS=0` disables it.
///
/// ONE instrument is probed per tick, round-robin. This is the LONGEST pause:
/// `heartbeat_pause` shortens it whenever the bench is large enough that a
/// rotation would outrun `device_doc::VERIFIED_TTL_SECS` (a 24-instrument bench
/// runs at 7 s, so each instrument is re-verified every ~4 minutes).
///
/// That used to have to beat `ONLINE_WINDOW_SECONDS` (15 min) in
/// `discovered.rs`, because a row was green while its timestamp was fresh. It
/// no longer does: this daemon says `reachable` and `last_online = -1` in its
/// own words and the table reads them, so the cadence is now only about how
/// quickly an unplugged instrument is NOTICED, not about keeping a live one
/// from expiring.
///
/// Liveness used to be a by-product of scanning: `last_online` was stamped when a
/// scan probed an instrument and never touched again, so the Discovered table
/// turned red fifteen minutes after every scan whether or not anything had moved.
fn visa_heartbeat_secs() -> u64 {
    std::env::var("APKAUDIO_VISA_HEARTBEAT_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20)
}

/// Consecutive failed probes before an instrument is called unreachable.
///
/// One miss is a busy GPIB gateway mid-transaction, not a disconnected
/// instrument. Two is a pattern.
const VISA_HEARTBEAT_FAILS: u32 = 2;

/// Keep discovered instruments' liveness current between scans.
///
/// Probes with the SAME `*IDN?` path the scan uses — one python process, one
/// pyvisa session, opened and closed properly.
///
/// It is worth saying why, because the cheap-looking alternative is a trap. A
/// previous version of this opened a bare TCP connection to each instrument's
/// transport port instead: no python, no instrument traffic, microseconds per
/// device. For `::SOCKET` instruments that is harmless. For VXI-11 it means
/// knocking on the RPC portmapper (port 111), and this bench's LAN-GPIB gateways
/// do not reclaim the state that leaves behind. After roughly twenty minutes of
/// 30-second knocks BOTH gateways stopped creating links — every instrument
/// behind them went dark with VI_ERROR_IO, including to the scanner, and they
/// needed a power cycle. A directly-attached instrument on the same network was
/// unaffected, which is what identified the gateways as the victim.
///
/// So: no raw-socket probing. A real VISA session, one at a time, is both the
/// honest signal (the instrument answered, not merely its gateway's portmapper)
/// and the gentle one.
pub(crate) fn spawn_visa_heartbeat(
    topic_to_resource: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>,
    scanning: std::sync::Arc<std::sync::atomic::AtomicBool>,
    listen_only: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    mqtt_host: String,
    mqtt_port: u16,
) {
    use apkaudio_bench::device_doc::{self, VERIFIED_AT};
    use serde_json::json;

    let interval = visa_heartbeat_secs();
    if interval == 0 {
        println!("⏸️  [VISA HEARTBEAT] disabled (APKAUDIO_VISA_HEARTBEAT_SECS=0)");
        return;
    }
    tokio::spawn(async move {
        let mut mqttoptions =
            rumqttc::MqttOptions::new("apkaudio-visa-heartbeat", &mqtt_host, mqtt_port);
        mqttoptions.set_keep_alive(std::time::Duration::from_secs(30));
        if let Some((username, password)) = apkaudio_contracts::broker_auth::credentials() {
            mqttoptions.set_credentials(username, password);
        }
        let (client, mut connection) = rumqttc::Client::new(mqttoptions, 10);
        std::thread::spawn(move || {
            apkaudio_contracts::broker_backoff::drain(
                "visa",
                connection.iter(),
                |e| matches!(e, rumqttc::ConnectionError::ConnectionRefused(_)),
                |_| {},
            );
        });
        println!("💓 [VISA HEARTBEAT] one instrument re-verified at most every {interval}s, \
                  every instrument within {}s", device_doc::VERIFIED_TTL_SECS);

        let mut misses: std::collections::HashMap<String, u32> = Default::default();
        let mut unreachable: std::collections::HashSet<String> = Default::default();
        // Instrument -> when its current answering spell began. `last_online`
        // carries `-1` (present tense, see `apkaudio_contracts::presence`) for
        // as long as the instrument keeps proving itself; when the spell ends it
        // becomes the last `verified_at`.
        let mut online_since: std::collections::HashMap<String, u64> = Default::default();
        let mut cursor: usize = 0;
        let mut warned_overfull = false;

        loop {
            // THE PAUSE FOLLOWS THE BENCH SIZE. One device per tick, and every
            // device must be re-verified inside VERIFIED_TTL_SECS, so a bench
            // that grew shortens the pause rather than letting its tail go stale.
            let count = topic_to_resource.lock().unwrap().len();
            let pause = heartbeat_pause(interval, count);
            if !rotation_fits(pause, count) && !warned_overfull {
                warned_overfull = true;
                scan_log(&client, "warn", format!(
                    "{count} instruments cannot all be re-verified within {}s at one probe per tick — \
                     the ones not reached in time will read stale until they are",
                    device_doc::VERIFIED_TTL_SECS));
            }
            tokio::time::sleep(pause).await;

            // A scan is already talking to every instrument on the bench, and
            // GPIB gateways serve one link at a time. Probing across it would
            // contend for the resource the scan is mid-way through using.
            if scanning.load(std::sync::atomic::Ordering::Relaxed) {
                continue;
            }

            let mut devices: Vec<(String, String)> = {
                let map = topic_to_resource.lock().unwrap();
                map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
            };
            if devices.is_empty() {
                continue;
            }
            // HashMap order is not stable across iterations; sorting makes the
            // rotation actually visit every device instead of resampling.
            devices.sort();
            misses.retain(|prefix, _| devices.iter().any(|(p, _)| p == prefix));
            online_since.retain(|prefix, _| devices.iter().any(|(p, _)| p == prefix));

            // THE TRUST WINDOW, enforced on every tick and for every device —
            // not only the one this tick probes. Whatever has not proved itself
            // within VERIFIED_TTL_SECS stops saying it is present.
            let now = device_doc::now_secs();
            for (prefix, resource) in &devices {
                let Some(doc) = device_doc::get(prefix) else { continue };
                if let Some(fields) = device_doc::stale_fields(&doc, now) {
                    publish_patch(&client, prefix, &fields);
                    online_since.remove(prefix);
                    unreachable.insert(prefix.clone());
                    scan_log(&client, "warn", format!(
                        "{resource} not verified in {}s — stale", device_doc::VERIFIED_TTL_SECS));
                }
            }

            let (prefix, resource) = devices[cursor % devices.len()].clone();
            cursor = cursor.wrapping_add(1);
            if resource.trim().is_empty() {
                continue;
            }

            // A declared listen-only instrument answers no query, so `*IDN?`
            // proves nothing and costs a gateway the whole timeout. Its gateway
            // is asked instead — see `declared_presence`.
            if listen_only.lock().unwrap().contains(&resource) {
                let probe_for = resource.clone();
                let presence = tokio::task::spawn_blocking(move || {
                    let hosts: Vec<String> = apkaudio_visa::scanner::gpib_behind_gateway(&probe_for)
                        .map(|(h, _)| vec![h])
                        .unwrap_or_default();
                    let listings = apkaudio_visa::scanner::gateway_listings(&hosts);
                    super::visa_scan::declared_presence(&probe_for, &listings)
                })
                .await
                .unwrap_or(super::visa_scan::DeclaredPresence::Absent);
                let fields: Vec<(&str, serde_json::Value)> =
                    super::visa_scan::declared_fields(presence, device_doc::now_secs())
                        .into_iter()
                        .map(|(k, v)| (k, if v.is_empty() { serde_json::Value::Null } else { json!(v) }))
                        .collect();
                publish_patch(&client, &prefix, &fields);
                continue;
            }

            let answer: Option<serde_json::Value> = run_visa_probe(&resource).await;

            // "Something answered at that address" is not the instrument. The
            // answer has to be THIS instrument: same serial, or for a
            // serial-less box the same make and model.
            let doc = device_doc::get(&prefix);
            let verdict = heartbeat_verdict(doc.as_ref(), answer.as_ref());
            let now = device_doc::now_secs();

            match verdict {
                HeartbeatVerdict::Verified => {
                    misses.insert(prefix.clone(), 0);
                    let mut fields = vec![
                        (VERIFIED_AT, json!(now)),
                        ("reachable", json!(1)),
                        ("connected", json!(1)),
                        ("status", json!("identified")),
                    ];
                    if let std::collections::hash_map::Entry::Vacant(e) =
                        online_since.entry(prefix.clone())
                    {
                        e.insert(now);
                        fields.push(("last_online", json!(apkaudio_contracts::presence::ONLINE_NOW)));
                        fields.push(("online_since", json!(now)));
                    }
                    publish_patch(&client, &prefix, &fields);
                    if let Some(doc) = &doc {
                        apk_plugin_runner::presence::seen(&visa_sighting(&resource, doc, true), None);
                    }
                    if unreachable.remove(&prefix) {
                        scan_log(&client, "ok", format!("{resource} is answering again, as itself"));
                    }
                }
                HeartbeatVerdict::Silent | HeartbeatVerdict::Impostor(_) => {
                    let count = misses.entry(prefix.clone()).or_insert(0);
                    *count += 1;
                    // One silent probe is a busy gateway mid-transaction. A
                    // DIFFERENT instrument answering is not ambiguous at all:
                    // the lease moved, and this device is not here.
                    if let HeartbeatVerdict::Impostor(other) = &verdict {
                        *count = (*count).max(VISA_HEARTBEAT_FAILS);
                        scan_log(&client, "warn", format!(
                            "{resource} answers as '{other}' — not the instrument recorded there"));
                    }
                    if *count >= VISA_HEARTBEAT_FAILS && unreachable.insert(prefix.clone()) {
                        online_since.remove(&prefix);
                        let mut fields = vec![
                            ("reachable", json!(0)),
                            ("connected", json!(0)),
                            ("status", json!("unreachable")),
                            ("online_since", serde_json::Value::Null),
                        ];
                        // The spell is over, so `last_online` stops being a
                        // tense and becomes a time: the last verification.
                        let last = doc.as_ref().map(|d| device_doc::text(d, VERIFIED_AT)).unwrap_or_default();
                        fields.push(("last_online", if last.is_empty() { serde_json::Value::Null } else { json!(last) }));
                        publish_patch(&client, &prefix, &fields);
                        scan_log(&client, "warn", format!("{resource} stopped answering as itself"));
                    }
                }
            }
        }
    });
}

/// The instrument as a presence sighting, built from its device document.
///
/// ONE builder for the scan and the heartbeat, so both report the SAME device
/// id to the presence tracker: the heartbeat's re-verification is what keeps
/// the tracker's clock (`PRESENCE_INACTIVE_AFTER`, the trust window) from
/// running out between scans.
///
/// IDENTITY IS THE SERIAL WHEN THE SERIAL IS REAL, and the VISA resource
/// otherwise — four HP 34401A DMMs on this bench all report serial "0".
pub(crate) fn visa_sighting(
    resource: &str,
    doc: &serde_json::Map<String, serde_json::Value>,
    online: bool,
) -> apkaudio_contracts::device_publish::Sighting {
    let field = |k: &str| apkaudio_bench::device_doc::text(doc, k).trim().to_string();
    let model = {
        let m = field("model");
        if m.is_empty() { "Unknown".to_string() } else { m }
    };
    let mut sighting = apkaudio_contracts::device_publish::Sighting::new("visa", resource)
        .class(&field("device_type"))
        .made_by(&field("manufacturer"), &model)
        .firmware(&field("firmware"))
        .raw_idn(&field("raw_idn"))
        .notes(&field("notes"))
        .status(if online {
            apkaudio_contracts::device_record::DeviceRecordStatus::Identified
        } else {
            apkaudio_contracts::device_record::DeviceRecordStatus::Unresponsive
        })
        .extra(apkaudio_contracts::device_record::DeviceRecordExtra {
            midi: None,
            visa: Some(apkaudio_contracts::device_record::DeviceRecordExtraVisa {
                resource: resource.to_string(),
            }),
        });
    if let Some(serial) = apkaudio_bench::device_doc::usable_serial(&field("serial")) {
        sighting = sighting.serial(&serial);
    }
    sighting
}

/// The python probe's own ceiling.
const PROBE_CEILING_SECS: u64 = PROBE_SELF_DEADLINE_SECS + 1;

/// Headroom kept under the TTL, so a rotation that runs a little long (a probe
/// that sat out its ceiling) still lands inside the window.
const ROTATION_MARGIN_SECS: u64 = 60;

/// The pause before the next heartbeat probe, for a bench of `devices`.
///
/// The configured interval, unless that would let the rotation outrun the trust
/// window: `devices × (pause + probe ceiling)` must stay inside
/// `VERIFIED_TTL_SECS − ROTATION_MARGIN_SECS`. Floored at half a second — below
/// that the gateways are the bottleneck, and [`rotation_fits`] says so.
pub(crate) fn heartbeat_pause(configured_secs: u64, devices: usize) -> std::time::Duration {
    let configured_ms = configured_secs.saturating_mul(1000);
    if devices == 0 {
        return std::time::Duration::from_millis(configured_ms);
    }
    let budget_ms = (apkaudio_bench::device_doc::VERIFIED_TTL_SECS - ROTATION_MARGIN_SECS) * 1000
        / devices as u64;
    let pause_ms = budget_ms.saturating_sub(PROBE_CEILING_SECS * 1000).max(500);
    std::time::Duration::from_millis(pause_ms.min(configured_ms))
}

/// Can one full rotation at this pause visit every device inside the TTL, even
/// when every probe sits out its ceiling?
pub(crate) fn rotation_fits(pause: std::time::Duration, devices: usize) -> bool {
    let per_device = pause + std::time::Duration::from_secs(PROBE_CEILING_SECS);
    per_device * devices as u32
        <= std::time::Duration::from_secs(apkaudio_bench::device_doc::VERIFIED_TTL_SECS)
}

/// What one heartbeat probe proved.
#[derive(Debug, PartialEq)]
pub(crate) enum HeartbeatVerdict {
    /// The instrument recorded here answered, as itself.
    Verified,
    /// Nothing identifiable answered (timeout, error, no document to compare).
    Silent,
    /// Something answered — and it is a different instrument (its `*IDN?`).
    Impostor(String),
}

/// Judge one probe answer against the document it is meant to confirm.
///
/// Pure, so the rule is testable: presence is `*IDN?` answering at the
/// resource NOW as the instrument the document names. With no document there is
/// nothing to be the same AS, so nothing is verified.
pub(crate) fn heartbeat_verdict(
    doc: Option<&serde_json::Map<String, serde_json::Value>>,
    answer: Option<&serde_json::Value>,
) -> HeartbeatVerdict {
    let Some(answer) = answer else { return HeartbeatVerdict::Silent };
    if answer.get("error").is_some() {
        return HeartbeatVerdict::Silent;
    }
    let raw = answer.get("raw_idn").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let Some(doc) = doc else { return HeartbeatVerdict::Silent };
    if apkaudio_bench::device_doc::same_instrument(doc, answer) {
        HeartbeatVerdict::Verified
    } else if raw.is_empty() {
        HeartbeatVerdict::Silent
    } else {
        HeartbeatVerdict::Impostor(raw)
    }
}

/// The deadline the probe script keeps FOR ITSELF (VISA_PROBE_SCRIPT reads
/// it from argv[2]): every open, query and raw-RPC timeout inside it fits in
/// this, so an unanswered probe ends by closing its own session.
pub(crate) const PROBE_SELF_DEADLINE_SECS: u64 = 4;
/// How long a probe past its deadline gets, after SIGTERM, to close.
const PROBE_TERM_GRACE_SECS: u64 = 3;

/// Run one `*IDN?` probe and read its JSON answer.
///
/// ⚠️ THE VISA CLOSE IS PART OF THE KILLING. A probe used to be dropped at a
///    3s ceiling while pyvisa's open (2s) + query (2s) + raw fallback were
///    still running; the child kept going unobserved, and one killed mid-link
///    left the session open ON THE GATEWAY — the E5810's status page showed an
///    orphaned `44.44.44.166 … gpib7,5` session, held for its 7200s LAN
///    keepalive, with the bus behind it. So: the script bounds itself below
///    this ceiling and closes on every path; a probe that still overruns is
///    asked (SIGTERM → the script's `finally` sends DESTROY_LINK and closes)
///    before it is ever SIGKILLed.
pub(crate) async fn run_visa_probe(resource: &str) -> Option<serde_json::Value> {
    use tokio::io::AsyncReadExt;
    let mut child = tokio::process::Command::new("python3")
        .arg("-c")
        .arg(format!("{VXI11_CLIENT_PY}{VISA_PROBE_SCRIPT}"))
        .arg(resource)
        .arg(PROBE_SELF_DEADLINE_SECS.to_string())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let ceiling = std::time::Duration::from_secs(PROBE_SELF_DEADLINE_SECS + 1);
    let finished = tokio::time::timeout(ceiling, async {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf).await;
        let _ = child.wait().await;
        buf
    })
    .await;
    match finished {
        Ok(buf) => serde_json::from_slice(&buf).ok(),
        Err(_) => {
            if let Some(pid) = child.id() {
                let _ = tokio::process::Command::new("sh")
                    .arg("-c")
                    .arg(format!("kill -TERM {pid}"))
                    .status()
                    .await;
            }
            let grace = std::time::Duration::from_secs(PROBE_TERM_GRACE_SECS);
            if tokio::time::timeout(grace, child.wait()).await.is_err() {
                let _ = child.kill().await;
            }
            None
        }
    }
}

/// Change some fields of a device and republish its WHOLE document. A device
/// this process never published has no document to amend, so says nothing.
fn publish_patch(client: &rumqttc::Client, prefix: &str, fields: &[(&str, serde_json::Value)]) {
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
                    eprintln!("   🛑 [VISA] {topic} not published — {e}");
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
/// Same rule as `off_the_worker` in plugin:MIDI (PLAN-3317.01).
pub(crate) fn off_the_worker<T>(call: impl FnOnce() -> T) -> T {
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

pub(crate) fn set_scan_state(client: &rumqttc::Client, state: &str) {
    send_state(client, SCAN_STATE_TOPIC, true, state.as_bytes().to_vec());
}

/// Print a scan line to the container log AND publish it to the bus.
///
/// The container log is invisible to anyone running the UI — which is the whole
/// problem this solves. Everything that matters goes on the bus (design audit
/// §4.6); this is that principle applied to the scan.
/// Re-hunt one serial port and republish its one document — see REFRESH_TOPIC.
///
/// Written to the topic the instrument already has, so a refresh never moves
/// or renumbers a row. An answer from a DIFFERENT model is not filed here: that
/// is a re-categorisation, which a full pass does properly, so one is asked for.
/// A port that does not answer loses ITS presence (`distrust`) and nothing
/// else's. A port with no declared or cached settings is left alone — see
/// `serial_hunter::hunt_port`.
fn refresh_serial(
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
    let mut counts = std::collections::HashMap::new();
    let Some(row) = apkaudio_visa::serial_publish::rows_for(vec![finding], &mut counts, now).pop() else { return };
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
            eprintln!("   ⚠️  [VISA SCAN] {fault}");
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
    let _ = client.try_publish(SCAN_LOG_TOPIC, rumqttc::QoS::AtMostOnce, false, payload.into_bytes());
}


/// Ask `*IDN?` of every candidate, concurrently — but one lane per HOST.
///
/// THE LANE IS THE HOST, AND THAT IS THE ONLY THING HERE THAT IS NOT PARALLEL.
///
/// Probing is a python3 subprocess with a three-second ceiling, and it spends
/// all three of them waiting on a socket. Twenty-six candidates in a row is a
/// minute and a quarter of a boot in which nothing at all is computed, which is
/// why the old single-file loop had to go.
///
/// It does not follow that every probe can run at once. A GPIB-to-LAN gateway
/// is ONE TCP endpoint serving several instruments behind it, and it serves one
/// link at a time — the same fact that makes `spawn_visa_heartbeat` stand aside
/// during a scan. Two probes racing for one gateway is how a healthy instrument
/// reports as missing, which is the exact failure this whole file keeps trying
/// not to cause.
///
/// So resources are grouped by the host in their VISA address: different hosts
/// are asked simultaneously, resources sharing a host are asked in turn. On this
/// bench that is roughly ten lanes rather than one, and no gateway is ever
/// spoken to twice at the same moment.
///
/// Returns one entry per candidate, IN CANDIDATE ORDER, so that the caller's
/// order-dependent attribution is untouched by which host happened to answer
/// first. `None` means the probe produced nothing parseable — a timeout, a
/// missing python3, or garbage on stdout.
pub(crate) async fn probe_idn_by_host(candidates: Vec<String>) -> Vec<(String, Option<serde_json::Value>)> {
    if candidates.is_empty() {
        return Vec::new();
    }

    // `TCPIP::<host>::INSTR`, `TCPIP::<host>::<port>::SOCKET` and
    // `TCPIP::<host>::gpib0,17::INSTR` all name the host in the same place.
    // Anything else — USB::, GPIB::, ASRL:: — is a local bus with no shared
    // endpoint to protect, so it gets a lane of its own under its own name.
    fn lane_of(resource: &str) -> String {
        let mut parts = resource.split("::");
        match (parts.next(), parts.next()) {
            (Some(scheme), Some(host)) if scheme.to_ascii_uppercase().starts_with("TCPIP") => {
                host.to_ascii_lowercase()
            }
            _ => resource.to_string(),
        }
    }

    let mut lanes: std::collections::HashMap<String, Vec<(usize, String)>> =
        std::collections::HashMap::new();
    for (idx, resource) in candidates.iter().enumerate() {
        lanes.entry(lane_of(resource)).or_default().push((idx, resource.clone()));
    }
    println!("   🔀 [VISA AGENT] probing {} resource(s) across {} host lane(s)",
             candidates.len(), lanes.len());

    let mut set = tokio::task::JoinSet::new();
    for (_lane, work) in lanes {
        set.spawn(async move {
            let mut answers = Vec::with_capacity(work.len());
            for (idx, resource) in work {
                let parsed = run_visa_probe(&resource).await;
                answers.push((idx, parsed));
            }
            answers
        });
    }

    let mut by_index: Vec<Option<serde_json::Value>> = (0..candidates.len()).map(|_| None).collect();
    while let Some(joined) = set.join_next().await {
        // A panicking lane loses its own results and nobody else's. It used to
        // be able to take the scan with it.
        let Ok(answers) = joined else { continue };
        for (idx, parsed) in answers {
            by_index[idx] = parsed;
        }
    }

    candidates.into_iter().zip(by_index).collect()
}

/// Collect the device-topic prefixes already retained on the broker.
///
/// MQTT has no "delete by wildcard": clearing retained state requires publishing
/// an empty payload to each exact topic. So to tidy up after a previous run we
/// must first find out what that run left behind.
///
/// Subscribes to the device wildcard, drains retained deliveries for a short
/// window, and returns the distinct `.../<Category>/<Model>/<DevN>` prefixes.
pub(crate) fn harvest_retained_device_prefixes(host: &str, port: u16) -> Vec<String> {
    harvest_retained_devices(host, port).into_keys().collect()
}

/// The same sweep, keeping the `resource` each device was last reachable at.
///
/// THE BUS IS ALREADY THE MEMORY. `resource` is one of the fourteen retained
/// device keys, so the address every instrument answered on last time has been
/// sitting on the broker across every restart — and this function threw it
/// away, returning only the topic prefixes it needed for the cleanup.
///
/// Keeping it is what lets a scan start with "we found this here last time,
/// check there first" instead of walking 254 addresses to rediscover a bench
/// that has not moved. No new file, no cache to go stale, and it works for a
/// second machine attaching to the same broker: whatever the bus remembers is
/// what the next scan starts from.
///
/// An empty string is a real value here and means the prefix is known but the
/// address is not — a device adopted from a run whose `resource` had already
/// been cleared. The caller filters those; it must not probe "".
pub(crate) fn harvest_retained_devices(host: &str, port: u16) -> std::collections::HashMap<String, String> {
    harvest_retained_documents(host, port)
        .into_iter()
        .map(|(prefix, (resource, _))| (prefix, resource))
        .collect()
}

/// The same sweep, keeping each device's whole document as well, so the boot
/// can hold it to the trust window (see `device_doc::adopt`). `None` for a
/// device known only from legacy per-field leaves.
pub(crate) fn harvest_retained_documents(
    host: &str,
    port: u16,
) -> std::collections::HashMap<String, (String, Option<serde_json::Map<String, serde_json::Value>>)> {
    use std::collections::HashMap;

    let mut opts = rumqttc::MqttOptions::new("apkaudio-visa-retained-harvest", host, port);
    opts.set_keep_alive(std::time::Duration::from_secs(5));
    if let Some((username, password)) = apkaudio_contracts::broker_auth::credentials() {
        opts.set_credentials(username, password);
    }
    let (client, mut connection) = rumqttc::Client::new(opts, 64);
    if client
        .subscribe("APK.audio/System/Protocols/visa/Device/#", rumqttc::QoS::AtLeastOnce)
        .is_err()
    {
        return HashMap::new();
    }

    let mut prefixes: HashMap<String, (String, Option<serde_json::Map<String, serde_json::Value>>)> = HashMap::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1500);
    for notification in connection.iter() {
        if std::time::Instant::now() > deadline {
            break;
        }
        if let Ok(rumqttc::Event::Incoming(rumqttc::Packet::Publish(p))) = notification {
            // Only retained deliveries describe prior state; live traffic during
            // the window is somebody else's business.
            if !p.retain || p.payload.is_empty() {
                continue;
            }
            // .../Device/<Category>/<Model>/<DevN>  carrying the device document.
            if let Some(doc) = apkaudio_bench::device_doc::parse(&p.payload) {
                if p.topic.split('/').count() == 8 {
                    let resource = apkaudio_bench::device_doc::text(&doc, "resource");
                    prefixes.insert(p.topic.clone(), (resource.trim().chars().take(200).collect(), Some(doc)));
                }
                continue;
            }
            // LEGACY: .../Device/<Category>/<Model>/<DevN>/<key>  ->  strip <key>.
            // Still read, so the first boot after the migration adopts — and
            // then wipes — the old per-field rows.
            if let Some((prefix, key)) = p.topic.rsplit_once('/') {
                if prefix.contains("/Device/") && prefix != "APK.audio/System/Protocols/visa/Device" {
                    let entry = prefixes.entry(prefix.to_string()).or_default();
                    if key == "resource" {
                        // Clipped and trimmed: this becomes an argv to a probe
                        // subprocess, and it arrived off a broker.
                        entry.0 = String::from_utf8_lossy(&p.payload).trim().chars().take(200).collect();
                    }
                }
            }
        }
    }
    let _ = client.disconnect();
    prefixes
}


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
    const RESCAN_TOPIC: &str = "APK.audio/System/Protocols/visa/Device/Rescan";
    /// Wipes every retained discovered-device topic. The Discovered tab's CLEAR
    /// button publishes here.
    const CLEAR_TOPIC: &str = "APK.audio/System/Protocols/visa/Device/Clear";
    /// Ask ONE serial instrument again, now. Payload: its resource
    /// (`ASRL/dev/ttyUSB0::INSTR`). The Discovery Engine's per-row Refresh
    /// publishes here. NOT a Rescan: a rescan is a clean slate, so every
    /// instrument read stale until the pass ended, and four meters sat Offline
    /// for over a minute per click.
    const REFRESH_TOPIC: &str = "APK.audio/System/Protocols/visa/Device/Refresh";
    println!("🚀 [VISA AGENT] Starting MQTT Daemon for live SCPI commands + rescan/clear triggers...");
    let mut mqttoptions_sub = rumqttc::MqttOptions::new("apkaudio-visa-daemon", &daemon_host, daemon_port);
    mqttoptions_sub.set_keep_alive(std::time::Duration::from_secs(30));
    if let Some((username, password)) = apkaudio_contracts::broker_auth::credentials() {
        mqttoptions_sub.set_credentials(username, password);
    }
    // An instrument reply can be far larger than a control value. One N9340B
    // trace is 461 samples — roughly 8 KB of text — and asking for all four
    // plus the span returns about 31 KB. rumqttc's default packet limit is
    // 10 KB, so those publishes were dropped on send: the query ran, the
    // instrument answered, and nothing ever appeared on the bus. Matches the
    // 256 MB the KOMAND agent already allows on its side.
    mqttoptions_sub.set_max_packet_size(256 * 1024 * 1024, 256 * 1024 * 1024);
    let (mqtt_client_sub, mut mqtt_connection_sub) = rumqttc::Client::new(mqttoptions_sub, 10);

    // THERE IS A SECOND CONSUMER OF THIS EXACT FILTER, AND IT IS NOT REACHED.
    //
    // `apkaudio-visa`'s own `mqtt/logic_mqtt_listen.rs:165-216` serves the same
    // `…/+/+/+/Write` shape and reads a DIFFERENT payload: it unwraps
    // `{correlation_id, command}`, executes only the command, and echoes
    // `{correlation_id, result}` back on `/Read`. This consumer hands the whole
    // payload to `python3` as argv below (`:476-480`), so that envelope would go
    // to the instrument as SCPI — the two are not interchangeable and neither
    // file named the other until PLAN-273.01.
    //
    // Reachability is the asymmetry: that arm is only entered through
    // `start_mqtt_daemon`, a `#[pyfunction]` whose one caller anywhere is
    // `Protocol-visa/Test/visa_tester.py:119`. This thread is started by
    // `apk-visa`. So there is one contract on the wire today and two written
    // down, and WHICH ONE IS THE CONTRACT IS AN OPEN DECISION, not an oversight.
    //
    // If the id is brought here: `/Reply` (`:512-525`) is the surface for it —
    // it is unretained and already carries `command`, `raw` and `resource` —
    // and the write queue below must be read first. `:625` drops a pending
    // query whose payload is byte-identical and `:630` drops superseded
    // non-query writes, so a timeout cannot tell "no answer" from "never
    // asked", and an id in the payload changes what those two lines collapse.
    let _ = mqtt_client_sub.subscribe("APK.audio/System/Protocols/visa/Device/+/+/+/Write", rumqttc::QoS::AtLeastOnce);
    let _ = mqtt_client_sub.subscribe(RESCAN_TOPIC, rumqttc::QoS::AtLeastOnce);
    let _ = mqtt_client_sub.subscribe(CLEAR_TOPIC, rumqttc::QoS::AtLeastOnce);
    let _ = mqtt_client_sub.subscribe(REFRESH_TOPIC, rumqttc::QoS::AtLeastOnce);

    // Instrument writes run on their OWN thread, and a superseded one is dropped.
    //
    // Each write costs a fresh `python3` + pyvisa import + VXI-11 link — a few
    // hundred milliseconds. Running that inline on the event loop meant the whole
    // consumer stalled for the duration, so a fader drag emitting eight values
    // queued eight interpreters back to back: KOMAND had already reached 535 MHz
    // while the instrument was still being told 476. The panel led the hardware
    // by seconds and every other subscription waited behind it.
    //
    // Queued as (topic_prefix, resource, payload) in arrival order. Pushing a
    // non-query write DISCARDS any pending non-query write for the same topic,
    // because an intermediate point of a drag that has already moved on is a
    // value nobody wants the instrument to stop at. Queries are never discarded:
    // something is waiting for each reply, and dropping one strands that reader.
    type WriteJob = (String, String, String);
    let write_queue: std::sync::Arc<(std::sync::Mutex<std::collections::VecDeque<WriteJob>>, std::sync::Condvar)> =
        std::sync::Arc::new((std::sync::Mutex::new(std::collections::VecDeque::new()), std::sync::Condvar::new()));

    {
        let rescan_tx_worker = rescan_tx.clone();
        let write_queue = write_queue.clone();
        let mqtt_client_worker = mqtt_client_sub.clone();
        std::thread::spawn(move || {
            let (lock, cvar) = &*write_queue;
            loop {
                let job = {
                    let mut q = lock.lock().unwrap();
                    while q.is_empty() {
                        q = cvar.wait(q).unwrap();
                    }
                    q.pop_front()
                };
                let Some((topic_prefix, resource_name, payload)) = job else { continue };

                println!("   📡 [VISA MQTT] Executing on {} -> {}", resource_name, payload);

                // Hard Reset trigger: executing *RST / RESET explicitly requests an immediate re-discovery pass
                if payload.contains("*RST") || payload.to_uppercase().contains("RESET") {
                    println!("   🔥 [VISA MQTT] Hard Reset requested on {}. Triggering immediate re-discovery...", resource_name);
                    let _ = rescan_tx_worker.try_send(());
                }

                // SECURITY: the resource and the SCPI command are passed as
                // argv, never interpolated into the script body. The previous
                // version built the source with `payload.replace("'", "\\'")`,
                // which is not an escape — it writes a backslash into Python
                // source, so a payload ending in a backslash consumed the
                // closing quote and broke out into executable code. The
                // payload arrives raw off MQTT, so that was remote code
                // execution. As argv, a payload containing quotes,
                // backslashes, or newlines is inert data to the interpreter.
                if let Ok(output) = std::process::Command::new("python3")
                    .arg("-c")
                    .arg(format!("{VXI11_CLIENT_PY}{VISA_WRITE_SCRIPT}"))
                    .arg(&resource_name)
                    .arg(&payload)
                    .output()
                {
                    let out_str = String::from_utf8_lossy(&output.stdout).trim().to_string();

                    // A failure is not a reading.
                    //
                    // The VISA helper reports faults on stdout like any other
                    // answer, so an error string is indistinguishable from a
                    // measurement to everything downstream. Publishing it landed
                    // `Reading/bandwidth_settings/resolution = ERROR: … Hz` on a
                    // RETAINED topic — a listener would unit-convert it, and it
                    // would sit there until the next successful query replaced
                    // it. Which never comes, if the instrument stays unreachable.
                    if out_str.starts_with("ERROR:") {
                        eprintln!("      ⚠️ [VISA MQTT] {} -> {}", resource_name, out_str);
                        continue;
                    }

                    if payload.contains('?') {
                        println!("      ⮜ [VISA MQTT] {} response -> {}", resource_name, out_str);
                        let read_topic = format!("{}/Read", topic_prefix);
                        let _ = mqtt_client_worker.publish(read_topic, rumqttc::QoS::AtLeastOnce, true, out_str.as_bytes());

                        // Say WHICH QUESTION this answers.
                        //
                        // `/Read` carries a bare string, so a reply cannot be
                        // told from any other reply on the same device: the
                        // heartbeat's `*IDN?` lands on the same topic as a
                        // frequency query and overwrites it. Nothing downstream
                        // can decompose a compound answer it cannot attribute.
                        // Pairing the query with its answer here is what lets
                        // KOMAND look the command up and publish each field as its
                        // own reading. Non-retained: this is an event about one
                        // exchange, while the readings it produces are state.
                        let envelope = serde_json::json!({
                            "command": payload,
                            "raw": out_str,
                            "resource": resource_name,
                        });
                        let _ = mqtt_client_worker.publish(
                            format!("{}/Reply", topic_prefix),
                            rumqttc::QoS::AtLeastOnce,
                            false,
                            envelope.to_string().into_bytes(),
                        );
                        let write_topic = format!("{}/Write", topic_prefix);
                        let _ = mqtt_client_worker.publish(write_topic, rumqttc::QoS::AtLeastOnce, true, "");
                    } else if !out_str.is_empty() {
                        println!("      ⚠️ [VISA MQTT] {} warning/error -> {}", resource_name, out_str);
                    }
                }
            }
        });
    }

    let daemon_host_sub = daemon_host.clone();
    std::thread::spawn(move || {
        for notification in mqtt_connection_sub.iter() {
            if let Ok(rumqttc::Event::Incoming(rumqttc::Packet::Publish(publish))) = notification {
                let topic = publish.topic.clone();
                let payload = String::from_utf8_lossy(&publish.payload).trim().to_string();

                if topic == CLEAR_TOPIC {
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

                if topic == REFRESH_TOPIC {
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

                if topic == RESCAN_TOPIC {
                    // Retained messages are state, not commands: only a live
                    // press triggers (the browser's settle-retained publish
                    // and boot-time retained replay must not start scans).
                    if !publish.retain && is_truthy_trigger(&payload) {
                        println!("   🔁 [VISA MQTT] Rescan requested via {}", topic);
                        let _ = rescan_tx.try_send(()); // full channel = scan already pending
                    }
                    continue;
                }

                if payload.is_empty() { continue; }

                if let Some(topic_prefix) = topic.strip_suffix("/Write") {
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
                    }
                    if let Some(resource_name) = resource {
                        // Hand off and go straight back to reading the socket —
                        // see the worker above for why this must not run inline.
                        let (lock, cvar) = &*write_queue;
                        let mut q = lock.lock().unwrap();
                        let before = q.len();
                        if payload.contains('?') {
                            // An IDENTICAL query still pending would return an
                            // identical answer to the same uncorrelated /Read
                            // topic, so running it twice buys nothing and costs
                            // another interpreter. This matters because every
                            // readback-bearing control queues one query per
                            // sample of a drag; without this, closing the loop
                            // would reintroduce exactly the backlog that moving
                            // writes off the event loop removed. Queries that
                            // DIFFER are all kept — each has its own answer.
                            q.retain(|(t, _, p)| t != topic_prefix || p != &payload);
                        } else {
                            // A superseded set: an intermediate point of a drag
                            // that has already moved on is not a value anyone
                            // wants the instrument to stop at.
                            q.retain(|(t, _, p)| t != topic_prefix || p.contains('?'));
                        }
                        let dropped = before - q.len();
                        if dropped > 0 {
                            println!("   ⏭️  [VISA MQTT] superseded {dropped} pending on {topic_prefix}");
                        }
                        q.push_back((topic_prefix.to_string(), resource_name, payload.clone()));
                        cvar.notify_one();
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod heartbeat_tests {
    use super::*;
    use serde_json::json;

    fn doc(make: &str, model: &str, serial: &str) -> serde_json::Map<String, serde_json::Value> {
        apkaudio_bench::device_doc::from_pairs([
            ("manufacturer", make.to_string()),
            ("model", model.to_string()),
            ("serial", serial.to_string()),
            ("resource", "TCPIP::44.44.44.155::INSTR".to_string()),
        ])
    }

    fn idn(make: &str, model: &str, serial: &str) -> serde_json::Value {
        json!({"manufacturer": make, "model": model, "serial": serial,
               "raw_idn": format!("{make},{model},{serial},1.0")})
    }

    #[test]
    fn only_the_recorded_instrument_answering_counts_as_alive() {
        let generator = doc("Agilent Technologies", "33210A", "MY48000299");
        assert_eq!(
            heartbeat_verdict(Some(&generator), Some(&idn("Agilent Technologies", "33210A", "MY48000299"))),
            HeartbeatVerdict::Verified
        );
        // DHCP handed .155 to something else that also answers *IDN?.
        assert_eq!(
            heartbeat_verdict(Some(&generator), Some(&idn("Rigol", "DS1054Z", "DS1ZA0000"))),
            HeartbeatVerdict::Impostor("Rigol,DS1054Z,DS1ZA0000,1.0".into())
        );
        // Same model, another box.
        assert!(matches!(
            heartbeat_verdict(Some(&generator), Some(&idn("Agilent Technologies", "33210A", "MY00000001"))),
            HeartbeatVerdict::Impostor(_)
        ));
        // Nothing, an error, or no document to compare with: never alive.
        assert_eq!(heartbeat_verdict(Some(&generator), None), HeartbeatVerdict::Silent);
        assert_eq!(heartbeat_verdict(Some(&generator), Some(&json!({"error": "VI_ERROR_TMO"}))),
                   HeartbeatVerdict::Silent);
        assert_eq!(heartbeat_verdict(None, Some(&idn("Agilent Technologies", "33210A", "MY48000299"))),
                   HeartbeatVerdict::Silent);
    }

    #[test]
    fn a_serial_less_meter_is_verified_on_make_and_model() {
        let meter = doc("HEWLETT-PACKARD", "34401A", "0");
        assert_eq!(heartbeat_verdict(Some(&meter), Some(&idn("HEWLETT-PACKARD", "34401A", "0"))),
                   HeartbeatVerdict::Verified);
        assert!(matches!(
            heartbeat_verdict(Some(&meter), Some(&idn("HEWLETT-PACKARD", "3478A", "0"))),
            HeartbeatVerdict::Impostor(_)
        ));
    }

    #[test]
    fn the_rotation_re_verifies_every_device_inside_the_ttl() {
        let ttl = apkaudio_bench::device_doc::VERIFIED_TTL_SECS;
        // A small bench keeps the configured pace.
        assert_eq!(heartbeat_pause(20, 5), std::time::Duration::from_secs(20));
        // Every size up to what one probe ceiling allows fits inside the TTL.
        for devices in 1..=((ttl / (PROBE_CEILING_SECS + 1)) as usize) {
            let pause = heartbeat_pause(20, devices);
            assert!(rotation_fits(pause, devices),
                    "{devices} devices at {pause:?} per tick overruns {ttl}s");
        }
        // 24 instruments at the old fixed 20 s was 8 minutes a rotation.
        assert!(!rotation_fits(std::time::Duration::from_secs(20), 24));
        assert!(rotation_fits(heartbeat_pause(20, 24), 24));
        // A bench too big for one probe per tick is reported, not hidden: the
        // unvisited ones are demoted by the stale sweep.
        assert!(!rotation_fits(heartbeat_pause(20, 500), 500));
    }
}

/// PLAN-3317.01's follow-up, for VISA: a broker that has gone away must not
/// park the runtime the HTTP server shares.
#[cfg(test)]
mod outage_tests {
    use super::{off_the_worker, scan_log, send_state};
    use std::time::{Duration, Instant};

    /// A client whose `Connection` nobody drives — exactly the state of the
    /// queue while the drain thread sleeps in `broker_backoff`. Capacity 10,
    /// as the scan, the heartbeat and the write daemon each use. The
    /// `Connection` owns a runtime of its own, which may not be dropped inside
    /// an async context, so it lives on a plain thread until the returned
    /// sender is used or dropped — and then its channel closes.
    fn stalled_client() -> (rumqttc::Client, std::sync::mpsc::Sender<()>) {
        let options = rumqttc::MqttOptions::new("visa-outage-test", "127.0.0.1", 9);
        let (client, connection) = rumqttc::Client::new(options, 10);
        let (close, closed) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            let _ = closed.recv();
            drop(connection);
        });
        (client, close)
    }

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
