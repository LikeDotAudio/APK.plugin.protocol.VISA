// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The VISA background services: liveness heartbeat, and the write daemon.
//!
//! Split out of the orchestrator's `main.rs` for WP-18 / PLAN-45.02, and out of
//! the orchestrator altogether for PLAN-3316.01 step 6.6: it is `apk-visa`'s now.
//!
//! Both own a MQTT client of their own and are spawned once from `visa_scan`. The
//! heartbeat's contract is the important one and it is a hard-won constraint:
//! it probes with a REAL VXI-11 link, never a bare connect, because knocking on
//! the VXI-11 RPC portmapper wedged this bench's LAN-GPIB gateways until they
//! were power-cycled. See `spawn_visa_heartbeat`'s own docs.

use apkaudio_bench::trigger::is_truthy as is_truthy_trigger;
use apkaudio_visa::settings::settings;

mod harvest;
mod narration;
mod probe;
mod publish;
mod sighting;
#[cfg(test)]
mod test_support;

pub(crate) use harvest::harvest_retained_documents;
use harvest::harvest_retained_device_prefixes;
pub(crate) use narration::{scan_log, set_scan_state};
pub(crate) use probe::probe_idn_by_host;
use probe::run_visa_probe;
use publish::publish_patch;
pub(crate) use publish::{send_state, wipe_device, wipe_legacy_leaves};
pub(crate) use sighting::visa_sighting;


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
/// Probes with the SAME `*IDN?` path the scan uses — one VXI-11 link (or one
/// raw socket, or the serial hunter's one question), created and destroyed
/// properly — `apkaudio_visa::instrument::probe_idn`.
///
/// It is worth saying why, because the cheap-looking alternative is a trap. A
/// previous version of this opened a bare TCP connection to each instrument's
/// transport port instead: no link, no instrument traffic, microseconds per
/// device. For `::SOCKET` instruments that is harmless. For VXI-11 it means
/// knocking on the RPC portmapper (port 111), and this bench's LAN-GPIB gateways
/// do not reclaim the state that leaves behind. After roughly twenty minutes of
/// 30-second knocks BOTH gateways stopped creating links — every instrument
/// behind them went dark with VI_ERROR_IO, including to the scanner, and they
/// needed a power cycle. A directly-attached instrument on the same network was
/// unaffected, which is what identified the gateways as the victim.
///
/// So: no bare-connect probing. A real link, one at a time, is both the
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


/// The longest one probe can hold its lane: its deadline plus the teardown
/// allowed past it (`instrument::probe_ceiling`, from config.ini).
fn probe_ceiling() -> std::time::Duration {
    apkaudio_visa::instrument::probe_ceiling(settings())
}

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
    let ceiling_ms = u64::try_from(probe_ceiling().as_millis()).unwrap_or(u64::MAX);
    let pause_ms = budget_ms.saturating_sub(ceiling_ms).max(500);
    std::time::Duration::from_millis(pause_ms.min(configured_ms))
}

/// Can one full rotation at this pause visit every device inside the TTL, even
/// when every probe sits out its ceiling?
pub(crate) fn rotation_fits(pause: std::time::Duration, devices: usize) -> bool {
    let per_device = pause + probe_ceiling();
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
    mqttoptions_sub.set_max_packet_size(settings().mqtt_max_packet_bytes, settings().mqtt_max_packet_bytes);
    let (mqtt_client_sub, mut mqtt_connection_sub) = rumqttc::Client::new(mqttoptions_sub, 10);

    // THERE IS A SECOND CONSUMER OF THIS EXACT FILTER, AND IT IS NOT REACHED.
    //
    // `apkaudio-visa`'s own `mqtt/logic_mqtt_listen.rs:165-216` serves the same
    // `…/+/+/+/Write` shape and reads a DIFFERENT payload: it unwraps
    // `{correlation_id, command}`, executes only the command, and echoes
    // `{correlation_id, result}` back on `/Read`. This consumer sends the whole
    // payload to the instrument (`instrument::write` below), so that envelope
    // would go out as SCPI — the two are not interchangeable and neither file
    // named the other until PLAN-273.01.
    //
    // Reachability is the asymmetry: that arm is only entered through
    // `start_mqtt_daemon`, a `#[pyfunction]` behind the `python` feature, whose
    // one caller was `Test/visa_tester.py` (deleted with the Python probe).
    // This thread is started by `apk-visa`. So there is one contract on the
    // wire today and two written down, and WHICH ONE IS THE CONTRACT IS AN OPEN
    // DECISION, not an oversight.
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
    // Each write costs a fresh VXI-11 link — portmapper, create, write, destroy,
    // over a gateway — and it used to cost a `python3` + pyvisa import on top.
    // Running that inline on the event loop meant the whole consumer stalled for
    // the duration, so a fader drag emitting eight values queued eight
    // exchanges back to back: KOMAND had already reached 535 MHz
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
            // Failures IN A ROW, per resource. Any success zeroes it. Lives
            // here because this thread is the only one that talks to them.
            let mut failures: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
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

                // NO INTERPRETER, SO NOTHING TO ESCAPE INTO. The command used to
                // go to `python3 -c` — first spliced into the script source
                // with `payload.replace("'", "\\'")`, which is not an escape
                // (a payload ending in a backslash broke out into executable
                // code: remote code execution off MQTT), then as argv. It is
                // now bytes on the instrument's link and nothing else reads it.
                // EVERY OUTCOME IS SAID ON `/Reply`, failures included. A failure
                // used to go to this log and nowhere else, so whoever asked
                // could not tell "still working" from "gave up" and had to put
                // a clock on it. Now the one who asked blocks on its answer and
                // the answer always comes: the reply, or the error that ended it.
                let raw = match apkaudio_visa::instrument::write_bytes(&resource_name, &payload, settings()) {
                    Ok(raw) => raw,
                    // A failure is not a reading.
                    //
                    // The Python helper reported faults on stdout like any other
                    // answer, so an error string was indistinguishable from a
                    // measurement to everything downstream. Publishing it
                    // landed `Reading/bandwidth_settings/resolution = ERROR: … Hz`
                    // on a RETAINED topic — a listener would unit-convert it, and
                    // it would sit there until the next successful query
                    // replaced it. Which never comes, if the instrument stays
                    // unreachable. So `/Read` is left alone and only `/Reply`,
                    // which is an event and not state, carries it.
                    Err(why) => {
                        eprintln!("      ⚠️ [VISA MQTT] {} -> ERROR: {}", resource_name, why);
                        let in_row = failures.entry(resource_name.clone()).or_insert(0);
                        *in_row += 1;
                        let d = diagnose_failure(&resource_name, &payload, *in_row, settings());
                        if d.cleared {
                            // A clean slate: the next failure counts from one,
                            // and clears again only after as many more.
                            *in_row = 0;
                        }
                        let said = format!("{why} — {}", d.reason);
                        eprintln!("      🔎 [VISA MQTT] {} -> {}", resource_name, d.reason);
                        publish_reply_with(&mqtt_client_worker, &topic_prefix, &resource_name, &payload,
                                           Err(&said), &d.fields());
                        // The same drained queue the heartbeat's check-in
                        // writes, on the same field, so the device's document
                        // says what its last refusal was.
                        if let Ok(queue) = &d.queue {
                            if !queue.is_empty() {
                                publish_patch(&mqtt_client_worker, &topic_prefix, &[(
                                    "error",
                                    apkaudio_visa::pyvisa_wrapper::render_error_queue(queue).into(),
                                )]);
                            }
                        }
                        continue;
                    }
                };
                failures.remove(&resource_name);
                if payload.contains('?') {
                    // A definite-length block (trailing terminator allowed) whose
                    // payload is NOT text: a picture, BYTE/WORD waveform data.
                    // A block of ASCII numbers stays a text reply — readable, and
                    // lossless through `decode_reply` because it is all printable ASCII.
                    let whole = apkaudio_visa::instrument::block_len(&raw)
                        .filter(|n| *n <= raw.len() && raw[*n..].iter().all(u8::is_ascii_whitespace));
                    let raw = match whole { Some(n) => raw[..n].to_vec(), None => raw };
                    let block = whole.is_some()
                        && !raw.iter().all(|b| b.is_ascii_graphic() || b.is_ascii_whitespace());
                    if block {
                        println!("      ⮜ [VISA MQTT] {} response -> binary block, {} bytes", resource_name, raw.len());
                    }
                    let out_str = if block { String::new() } else { apkaudio_visa::vxi11::decode_reply(&raw) };
                    if !block {
                        println!("      ⮜ [VISA MQTT] {} response -> {}", resource_name, out_str);
                    }
                    // A block goes to `/Read` as its bytes, NOT retained: a
                    // screen image is an answer to one question, and a retained
                    // copy would be replayed to every subscriber that ever joins.
                    let read_topic = format!("{}/Read", topic_prefix);
                    let _ = if block {
                        mqtt_client_worker.publish(read_topic, rumqttc::QoS::AtLeastOnce, false, raw.clone())
                    } else {
                        mqtt_client_worker.publish(read_topic, rumqttc::QoS::AtLeastOnce, true, out_str.as_bytes())
                    };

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
                    publish_reply(&mqtt_client_worker, &topic_prefix, &resource_name, &payload,
                                  Ok(if block { Answer::Block(&raw) } else { Answer::Text(&out_str) }));
                    let write_topic = format!("{}/Write", topic_prefix);
                    let _ = mqtt_client_worker.publish(write_topic, rumqttc::QoS::AtLeastOnce, true, "");
                } else {
                    publish_reply(&mqtt_client_worker, &topic_prefix, &resource_name, &payload, Ok(Answer::Done));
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
                        // Said, not just logged: whoever sent it is waiting.
                        publish_reply(&mqtt_client_sub, topic_prefix, "", &payload,
                                      Err("bounced: no connected resource for this device right now"));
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
                            // another link. This matters because every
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

/// What one exchange produced, for [`publish_reply`].
enum Answer<'a> {
    Text(&'a str),
    Block(&'a [u8]),
    Done,
}

/// What the instrument was asked after a Write failed, and what it said.
struct Diagnosis {
    /// One human sentence, appended to the error on `/Reply`.
    reason: String,
    /// The drained error queue, or why it could not be read.
    queue: Result<Vec<String>, String>,
    /// Failures in a row on this resource, this one included.
    in_row: u32,
    /// Whether `clear_command` was sent (and accepted) after the drain.
    cleared: bool,
}

impl Diagnosis {
    /// The extra fields `/Reply` carries beside `error`.
    fn fields(&self) -> Vec<(&'static str, serde_json::Value)> {
        let mut out = vec![("failures_in_row", self.in_row.into()), ("cleared", self.cleared.into())];
        match &self.queue {
            Ok(q) => out.push(("instrument_errors", serde_json::json!(q))),
            Err(why) => out.push(("error_queue_unread", why.as_str().into())),
        }
        out
    }
}

/// After a failed Write: drain the error queue, and when `in_row` has reached
/// `failures_before_clear`, send `clear_command`.
///
/// The three answers mean three different things, and the reason says which:
/// - the queue holds entries — the instrument is alive and REFUSED this
///   command; the entries are why (`-113,"Undefined header"`);
/// - the queue is empty — alive, answered the error query, said nothing
///   about this one (slow measurement, a query that needs another mode);
/// - the error query timed out too — the instrument, or its link, is not
///   answering anything. The clear is still tried: it is the only thing left.
///
/// The error query itself failing is not diagnosed again (no drain of a drain).
/// The count in a row is NOT in `reason`: it rides as `failures_in_row`, so a
/// page tallying errors by message keeps one row per cause, not one per count.
fn diagnose_failure(resource: &str, command: &str, in_row: u32, s: &apkaudio_visa::settings::Settings) -> Diagnosis {
    let asking_errors = command.trim().eq_ignore_ascii_case(s.error_query.trim());
    let queue = if asking_errors {
        Err("the failed command was the error query".to_string())
    } else {
        apkaudio_visa::instrument::read_error_queue(resource, s)
    };
    let mut reason = match &queue {
        Ok(q) if !q.is_empty() => format!("instrument says: {}", q.join(" | ")),
        Ok(_) => "error queue empty — the instrument is answering, just not this".to_string(),
        Err(why) => format!("{} did not answer either ({why}) — the instrument is not answering", s.error_query),
    };
    let mut cleared = false;
    if s.failures_before_clear > 0 && in_row >= s.failures_before_clear {
        match apkaudio_visa::instrument::write_bytes_within(resource, &s.clear_command, s.error_query_timeout, s) {
            Ok(_) => {
                cleared = true;
                reason.push_str(&format!(" · sent {}", s.clear_command));
            }
            Err(why) => reason.push_str(&format!(" · {} failed too ({why})", s.clear_command)),
        }
    }
    Diagnosis { reason, queue, in_row, cleared }
}

/// One exchange's outcome on `<device>/Reply` — the reply, the binary block
/// (base64, with its size and format), `done` for a set, or the error.
fn publish_reply(client: &rumqttc::Client, topic_prefix: &str, resource: &str, command: &str,
                 outcome: Result<Answer<'_>, &str>) {
    publish_reply_with(client, topic_prefix, resource, command, outcome, &[]);
}

/// [`publish_reply`], with `extra` fields beside the outcome — a failure's
/// diagnosis (`instrument_errors`, `failures_in_row`, `cleared`).
fn publish_reply_with(client: &rumqttc::Client, topic_prefix: &str, resource: &str, command: &str,
                      outcome: Result<Answer<'_>, &str>, extra: &[(&str, serde_json::Value)]) {
    let mut envelope = serde_json::json!({ "command": command, "resource": resource });
    for (k, v) in extra {
        envelope[*k] = v.clone();
    }
    match outcome {
        Ok(Answer::Text(raw)) => { envelope["raw"] = raw.into(); }
        Ok(Answer::Block(bytes)) => {
            let header = apkaudio_visa::instrument::block_len(bytes)
                .map(|total| total - payload_len(bytes)).unwrap_or(0);
            let payload = &bytes[header..];
            envelope["block"] = serde_json::json!({
                "bytes": payload.len(),
                "format": sniff_format(payload),
                "base64": base64(payload),
            });
        }
        Ok(Answer::Done) => { envelope["done"] = true.into(); }
        Err(why) => { envelope["error"] = why.into(); }
    }
    let _ = client.publish(format!("{topic_prefix}/Reply"), rumqttc::QoS::AtLeastOnce, false,
                           envelope.to_string().into_bytes());
}

/// The payload length a definite-length block's header declares.
fn payload_len(block: &[u8]) -> usize {
    let digits = block.get(1).and_then(|d| (*d as char).to_digit(10)).unwrap_or(0) as usize;
    block.get(2..2 + digits).and_then(|n| std::str::from_utf8(n).ok()?.parse().ok()).unwrap_or(0)
}

/// What a block's bytes are, by their own magic number — so a screen dump can
/// be shown as the picture it is.
fn sniff_format(payload: &[u8]) -> &'static str {
    match payload {
        [b'B', b'M', ..] => "bmp",
        [0x89, b'P', b'N', b'G', ..] => "png",
        [b'I', b'I', 42, 0, ..] | [b'M', b'M', 0, 42, ..] => "tiff",
        [0xFF, 0xD8, ..] => "jpeg",
        [b'G', b'I', b'F', ..] => "gif",
        _ => "binary",
    }
}

/// Standard base64 with padding. Twenty lines rather than a crate for one call.
fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod reply_tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn a_block_is_whole_only_when_its_declared_bytes_are_in() {
        use apkaudio_visa::instrument::{block_len, reply_complete};
        assert_eq!(block_len(b"#15hello"), Some(8));
        assert!(reply_complete(b"#15he\nlo"));      // a newline inside is payload
        assert!(!reply_complete(b"#15he\n"));
        assert!(!reply_complete(b"#"));              // header still arriving
        assert!(reply_complete(b"+1.0E+00\n"));
        assert_eq!(payload_len(b"#15hello"), 5);
        assert_eq!(sniff_format(b"BM\x00"), "bmp");
    }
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
        let ceiling_secs = probe_ceiling().as_secs_f64().ceil() as u64;
        for devices in 1..=((ttl / (ceiling_secs + 1)) as usize) {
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
