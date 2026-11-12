// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The heartbeat task: one real `*IDN?` probe per tick, the stale sweep over
//! every device, and the verdict turned into a document patch.

use super::pacing::{heartbeat_pause, proof_period, rotation_fits, rotation_survives_a_miss};
use super::verdict::{heartbeat_verdict, HeartbeatVerdict};
use crate::visa::narration::scan_log;
use crate::visa::probe::run_visa_probe;
use crate::visa::publish::publish_patch;
use crate::visa::sighting::claim_presence;

/// Seconds between heartbeat probes. `APKAUDIO_VISA_HEARTBEAT_SECS=0` disables it.
///
/// ONE instrument is probed per tick, round-robin. This is the LONGEST pause:
/// `heartbeat_pause` shortens it whenever the bench is large enough that a
/// rotation would outrun ONE PROOF PERIOD (`VERIFIED_TTL_SECS` / 3 = 100 s), so
/// a missed probe costs a period, not the instrument (ROAD-3459); a bench too
/// big for that (above ~16 instruments at the probe ceiling) fits the whole
/// window instead, and says so.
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
        // The runner's session constructor (W02).
        let (client, mut connection) =
            apk_plugin_runner::session::Session::new("visa", "heartbeat").to(&mqtt_host, mqtt_port).capacity(10).connect();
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
        let mut warned_thin = false;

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
            } else if rotation_fits(pause, count) && !rotation_survives_a_miss(pause, count) && !warned_thin {
                // ROAD-3459: it fits the window but not one proof period, so a
                // single missed probe can bury an instrument that still answers.
                warned_thin = true;
                scan_log(&client, "warn", format!(
                    "{count} instruments: a rotation takes longer than one {}s proof period — \
                     one missed probe can bury a live instrument",
                    proof_period().as_secs()));
            }
            tokio::time::sleep(pause).await;

            // A scan is already talking to every instrument on the bench, and
            // GPIB gateways serve one link at a time. Probing across it would
            // contend for the resource the scan is mid-way through using.
            // THE HOUR holds probes too: through the boom and reconnect (the
            // write daemon re-identifies everything itself) and while an
            // instrument may be mid-`*TST?` — and a probe missed then must not
            // count as a miss.
            if scanning.load(std::sync::atomic::Ordering::Relaxed) || apkaudio_visa::the_hour::probes_held() {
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
                // Always on by its sheet (the 3235 router): no trust window.
                if crate::visa::doc_is_always_on(&doc) {
                    continue;
                }
                // A REAL ANSWER IS PROOF (ROAD-3743). A unit an open panel keeps
                // busy never idles for a heartbeat probe, so its last probe ages
                // out while it answers every two seconds. Its write daemon's last
                // real answer is banked as its verification, once the stamp is half
                // a window old — not on every tick — and before staleness is judged.
                if let Some(age) = apkaudio_visa::activity::last_answer_age(resource) {
                    let at = now.saturating_sub(age.as_secs());
                    let last = device_doc::text(&doc, VERIFIED_AT).parse::<u64>().unwrap_or(0);
                    if age.as_secs() < device_doc::VERIFIED_TTL_SECS
                        && at > last
                        && now.saturating_sub(last) >= device_doc::VERIFIED_TTL_SECS / 2
                        && device_doc::text(&doc, "connected") == "1"
                    {
                        // …and its presence, as a heartbeat's Verified does: a
                        // claim not renewed decays to "offline (not seen)".
                        let mut fields = vec![(VERIFIED_AT, json!(at))];
                        if let Some(link) = claim_presence(resource, &doc) {
                            fields.push(("presence_topic", json!(link)));
                        }
                        publish_patch(&client, prefix, &fields);
                        continue;
                    }
                }
                if let Some(fields) = device_doc::stale_fields(&doc, now) {
                    publish_patch(&client, prefix, &fields);
                    online_since.remove(prefix);
                    unreachable.insert(prefix.clone());
                    scan_log(&client, "warn", format!(
                        "{resource} not verified in {}s — stale", device_doc::VERIFIED_TTL_SECS));
                }
            }

            // STANDBY is said when it falls due (a unit nobody has used for
            // activity_standby_ms); busy and ready are said by the write daemon.
            for (prefix, resource) in &devices {
                crate::visa::write_daemon::say_activity(&client, prefix, resource);
            }

            // ONLY A UNIT DUE A WAKE IS ASKED (owner, 2026-11-06): never one a
            // real transaction is on, never one a real answer vouched for in
            // the last activity_ready_ms; a unit in standby once per
            // activity_wake_ms. The rotation moves to the next unit that is
            // due. The trust window still rules: a unit whose last proof is a
            // proof period old is asked at its next idle moment, so one used
            // all day does not go stale for being used.
            let clocks = apkaudio_visa::activity::Clocks::of(apkaudio_visa::settings::settings());
            let proof_due = |prefix: &str| {
                device_doc::get(prefix)
                    .map(|doc| device_doc::text(&doc, VERIFIED_AT).parse::<u64>().unwrap_or(0))
                    .is_none_or(|at| now.saturating_sub(at) >= proof_period().as_secs())
            };
            let pick = (0..devices.len()).map(|i| (cursor + i) % devices.len()).find(|&i| {
                let (prefix, resource) = &devices[i];
                let idle = apkaudio_visa::activity::state(resource, clocks) != apkaudio_visa::activity::State::Busy;
                apkaudio_visa::activity::due_wake(resource, clocks) || (idle && proof_due(prefix))
            });
            let Some(i) = pick else { continue };
            let (prefix, resource) = devices[i].clone();
            cursor = i.wrapping_add(1);
            if resource.trim().is_empty() {
                continue;
            }
            apkaudio_visa::activity::woke(&resource);

            // A declared listen-only instrument answers no query, so `*IDN?`
            // proves nothing and costs a gateway the whole timeout. Its gateway
            // is asked instead — see `declared_presence`.
            if listen_only.lock().unwrap().contains(&resource) {
                let probe_for = resource.clone();
                let always_on = crate::visa::is_always_on(&resource);
                let presence = if always_on {
                    // Nothing to ask: present on its sheet's word.
                    crate::visa_scan::DeclaredPresence::AlwaysOn
                } else { tokio::task::spawn_blocking(move || {
                    let hosts: Vec<String> = apkaudio_visa::scanner::gpib_behind_gateway(&probe_for)
                        .map(|(h, _)| vec![h])
                        .unwrap_or_default();
                    let listings = apkaudio_visa::scanner::gateway_listings(&hosts);
                    crate::visa_scan::declared_presence(&probe_for, &listings)
                })
                .await
                .unwrap_or(crate::visa_scan::DeclaredPresence::Absent) };
                let mut fields: Vec<(&str, serde_json::Value)> =
                    crate::visa_scan::declared_fields(presence, device_doc::now_secs())
                        .into_iter()
                        .map(|(k, v)| (k, if v.is_empty() { serde_json::Value::Null } else { json!(v) }))
                        .collect();
                // The gateway vouching for it is this instrument's
                // re-verification: keep its presence, and its link.
                if presence.is_present() {
                    if let Some(link) = device_doc::get(&prefix)
                        .and_then(|doc| claim_presence(&resource, &doc))
                    {
                        fields.push(("presence_topic", json!(link)));
                    }
                    // Proven by ear this connect: it keeps saying so.
                    crate::visa::ear_proof::overlay(&prefix, &mut fields);
                } else {
                    // Gone: the ear's word was for a connect that is over.
                    crate::visa::ear_proof::forget(&prefix);
                    fields.push(("ear_proven_at", serde_json::Value::Null));
                }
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
                    // The claim and its link in one patch: a document from
                    // the serial pass, or adopted from an earlier run, gets
                    // the link to the presence this re-verification keeps.
                    if let Some(link) = doc.as_ref().and_then(|doc| claim_presence(&resource, doc)) {
                        fields.push(("presence_topic", json!(link)));
                    }
                    publish_patch(&client, &prefix, &fields);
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
