// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! THE HOUR's shut-down and reconnect — what `boom` and `reconnecting` on the
//! retained `APK.audio/Time/Hour` mean to this plugin (`apkaudio_visa::the_hour`
//! reads the document; AUDIO.komand publishes it).
//!
//!   boom          every `…/Write` is bounced (`router`), the heartbeat stops
//!                 probing, the queue and every exchange in flight drain, and
//!                 every LAN/GPIB gateway is told to destroy the links it still
//!                 holds (`expire_gateway_locks`). This plugin keeps no session
//!                 open between exchanges — each one is create_link …
//!                 destroy_link, or a socket/tty opened and closed — so drained
//!                 plus gateways cleared IS every session shut.
//!   reconnecting  every connected instrument is opened again and asked
//!                 `*IDN?`, links in parallel and one question per link at a
//!                 time; each answer goes out on its `/Reply` like any other
//!                 (KOMAND files it as the reading), and the scan log says how
//!                 many came back.
//!
//! One cycle at a time: a second `boom` while a cycle runs is the same cycle.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use apkaudio_visa::instrument::{self, Resource};
use apkaudio_visa::settings::settings;
use apkaudio_visa::the_hour::{self as hour, Phase};

use super::queue::WriteQueue;
use super::reply::{publish_reply, Answer};
use crate::visa::narration::scan_log;

type Map = std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>;

static CYCLE: AtomicBool = AtomicBool::new(false);

/// Writes that arrived after the hold lifted but while the cycle was still
/// re-opening links (`self_test` begins on the hour whether or not every
/// `*IDN?` is back). Queued when the cycle ends, in arrival order, so a
/// `*TST?` never shares a link with a reconnect probe — the 2026-11-05
/// rehearsal showed what that does: "-440, Query UNTERMINATED".
static DEFERRED: std::sync::Mutex<Vec<(String, String, String)>> = std::sync::Mutex::new(Vec::new());

/// Is a cycle running? The router then hands writes to [`defer`].
pub(super) fn cycling() -> bool {
    CYCLE.load(Ordering::SeqCst)
}

/// Hold one write until the cycle ends. Returns false (caller queues it) when
/// the cycle ended in between.
pub(super) fn defer(prefix: &str, resource: &str, payload: &str) -> bool {
    let mut d = DEFERRED.lock().unwrap();
    if !cycling() {
        return false;
    }
    d.push((prefix.to_string(), resource.to_string(), payload.to_string()));
    true
}

fn release(queue: &WriteQueue) -> usize {
    let mut d = DEFERRED.lock().unwrap();
    CYCLE.store(false, Ordering::SeqCst);
    let jobs = std::mem::take(&mut *d);
    let n = jobs.len();
    if n > 0 {
        let (lock, cvar) = &**queue;
        let mut q = lock.lock().unwrap();
        for (prefix, resource, payload) in jobs {
            super::queue::enqueue(&mut q, &prefix, resource, payload);
        }
        cvar.notify_all();
    }
    n
}

/// The phase in force changed to `phase`. Starts the cycle on `boom` (or on
/// `reconnecting`, for a plugin that came up after the boom).
pub(super) fn on_phase(client: &rumqttc::Client, map: &Map, queue: &WriteQueue, phase: Phase) {
    println!("   🕐 [VISA HOUR] phase {phase:?}");
    if !matches!(phase, Phase::Boom | Phase::Reconnecting) {
        return;
    }
    if CYCLE.swap(true, Ordering::SeqCst) {
        return;
    }
    let (client, map, queue) = (client.clone(), map.clone(), queue.clone());
    std::thread::spawn(move || {
        cycle(&client, &map, &queue);
        let n = release(&queue);
        if n > 0 {
            println!("   🕐 [VISA HOUR] cycle done — {n} write(s) held for it are queued now");
        }
    });
}

fn cycle(client: &rumqttc::Client, map: &Map, queue: &WriteQueue) {
    // ── shut down ────────────────────────────────────────────────────────
    let started = Instant::now();
    let deadline = Instant::now() + Duration::from_secs(5);
    while (queue.0.lock().unwrap().len() > 0 || apkaudio_visa::vxi11::in_flight() > 0)
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(50));
    }
    let left = apkaudio_visa::vxi11::in_flight();
    let devices: Vec<(String, String)> = map
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, r)| !r.trim().is_empty())
        .map(|(p, r)| (p.clone(), r.clone()))
        .collect();
    let gateways = gateway_hosts(devices.iter().map(|(_, r)| r.as_str()));
    for host in &gateways {
        instrument::expire_gateway_locks(host, settings());
    }
    scan_log(client, "info", format!(
        "THE HOUR — boom: every write held, {} drained in {} ms{}, {} gateway(s) told to drop their links",
        if left == 0 { "every exchange" } else { "not every exchange" },
        started.elapsed().as_millis(),
        if left == 0 { String::new() } else { format!(" ({left} still in flight)") },
        gateways.len()));

    // ── wait for `reconnecting` (or the boom's own end) ─────────────────
    let wait_until = Instant::now() + Duration::from_secs(15);
    while hour::current() == Phase::Boom && Instant::now() < wait_until {
        std::thread::sleep(Duration::from_millis(50));
    }

    // ── reconnect: open each again and ask who it is ─────────────────────
    let mut by_link: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    // A listen-only box (the 3235 router) answers no `*IDN?`: asking costs its
    // gateway the whole timeout while every other instrument on it waits. Its
    // hour is its own chime at hh:00:00 (`declared_registry`).
    let devices: Vec<(String, String)> = devices.into_iter()
        .filter(|(_, r)| !crate::visa::is_listen_only(r) && !crate::visa::is_always_on(r))
        .collect();
    for (prefix, resource) in devices {
        by_link.entry(instrument::link_key(&resource)).or_default().push((prefix, resource));
    }
    let started = Instant::now();
    let handles: Vec<_> = by_link
        .into_values()
        .map(|group| {
            let client = client.clone();
            std::thread::spawn(move || {
                let mut silent = Vec::new();
                for (prefix, resource) in &group {
                    match instrument::write(resource, "*IDN?", settings()) {
                        Ok(raw) => publish_reply(&client, prefix, resource, "*IDN?", Ok(Answer::Text(raw.trim()))),
                        Err(why) => {
                            publish_reply(&client, prefix, resource, "*IDN?", Err(why.as_str()));
                            silent.push(prefix.rsplit('/').next().unwrap_or(prefix).to_string());
                        }
                    }
                }
                (group.len(), silent)
            })
        })
        .collect();
    let (mut asked, mut silent) = (0usize, Vec::new());
    for h in handles {
        if let Ok((n, s)) = h.join() {
            asked += n;
            silent.extend(s);
        }
    }
    scan_log(client, if silent.is_empty() { "info" } else { "warn" }, format!(
        "THE HOUR — reconnected: {} of {asked} instrument(s) re-opened and answered *IDN? in {} ms{}",
        asked - silent.len(),
        started.elapsed().as_millis(),
        if silent.is_empty() { String::new() } else { format!("; silent: {}", silent.join(", ")) }));
}

/// The distinct LAN/GPIB gateway hosts behind these resources — the VXI-11
/// ones; a socket, tty or USB device has no gateway holding links.
fn gateway_hosts<'a>(resources: impl Iterator<Item = &'a str>) -> BTreeSet<String> {
    resources
        .filter_map(|r| match instrument::parse_resource(r) {
            Resource::Vxi11 { host, .. } => Some(host.to_ascii_lowercase()),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::gateway_hosts;

    #[test]
    fn only_vxi11_resources_have_a_gateway_to_clear() {
        let hosts = gateway_hosts([
            "TCPIP::44.44.44.222::gpib7,22::INSTR",
            "TCPIP::44.44.44.222::gpib7,23::INSTR",
            "TCPIP::44.44.44.10::INSTR",
            "TCPIP::44.44.44.11::5025::SOCKET",
            "ASRL/dev/ttyUSB0::INSTR",
        ].into_iter());
        assert_eq!(hosts.into_iter().collect::<Vec<_>>(), ["44.44.44.10", "44.44.44.222"]);
    }
}
