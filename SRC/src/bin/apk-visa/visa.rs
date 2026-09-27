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

use apkaudio_visa::settings::settings;

mod harvest;
mod narration;
mod probe;
mod publish;
mod sighting;
#[cfg(test)]
mod test_support;
mod write_daemon;

pub(crate) use harvest::harvest_retained_documents;
pub(crate) use narration::{scan_log, set_scan_state};
pub(crate) use probe::probe_idn_by_host;
use probe::run_visa_probe;
use publish::publish_patch;
pub(crate) use publish::{send_state, wipe_device, wipe_legacy_leaves};
pub(crate) use sighting::visa_sighting;
pub(crate) use write_daemon::spawn_visa_write_daemon;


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
