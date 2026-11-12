// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Enumerate every VISA resource this machine can reach.
//!
//! Three independent sources, asked at the same time, merged once.
//!
//! Concurrent is the contract, not an optimisation: run serially, the whole of
//! network discovery queues behind the total of all three.

use crate::mdns_zeroconf;
use crate::usb_enumerator;
use crate::scanner;

/// Enumerate every VISA resource this machine can reach, from all sources.
///
/// Priority rule:
/// 1. New candidate resources / gateway scrapes are probed & processed FIRST.
/// 2. Active connected resources are re-checked LAST to preserve session integrity.
pub fn list_resources() -> Vec<String> {
    list_resources_prioritized(&[])
}

/// Enumerate VISA resources, prioritizing new/unconnected devices first and placing
/// active connected resources at the end of the probe queue.
///
/// THE THREE SOURCES RUN AT THE SAME TIME, AND THAT IS THE POINT OF THIS
/// FUNCTION'S SHAPE.
///
/// They used to run in sequence — USB, then mDNS, then the subnet hunt — and
/// the caller waited for the sum. It is a sum worth reading: the mDNS pass
/// alone spends a fixed budget per service type whether or not anything answers,
/// and the subnet hunt walks 254 addresses. Neither learns anything from the
/// other. A USB enumeration cannot tell an mDNS browse what to ask, and a
/// gateway scrape on TCP 80 has never once depended on what a `_lxi._tcp`
/// advertisement said.
///
/// So they are three threads and one join. The wall clock becomes the slowest
/// source rather than the total of all three, and — because nothing here shares
/// state until the join — there is no lock, no ordering and nothing to get
/// wrong. Order is restored deliberately after the join, because dedup order
/// IS a decision: the caller's "first sighting wins" rule reads USB before
/// mDNS before the sweep, most specific first.
pub fn list_resources_prioritized(active_resources: &[String]) -> Vec<String> {
    let usb = std::thread::spawn(usb_enumerator::discover_local_devices);
    let mdns = std::thread::spawn(mdns_zeroconf::discover_mdns_devices);
    let sweep = std::thread::spawn(scanner::hunt_for_devices);

    // Joined in source order, NOT completion order. A thread that finishes
    // first has not earned priority — the sequence below is the knowledge
    // ranking the caller depends on, and it must not become a race.
    let mut resources = Vec::new();
    for (name, handle) in [
        ("USB/local", usb),
        ("mDNS", mdns),
        ("subnet sweep", sweep),
    ] {
        match handle.join() {
            Ok(found) => resources.extend(found),
            // A panicking source is reported and skipped. It used to be able to
            // take the whole enumeration down with it; three threads mean two
            // good sources still answer.
            Err(_) => apk_plugin_runner::elog!(error, "   🛑 [VISA] the {name} source panicked — continuing without it"),
        }
    }

    // Deduplicate while maintaining first-sighting order
    let before = resources.len();
    let mut seen = std::collections::HashSet::new();
    resources.retain(|r| seen.insert(r.clone()));
    if before != resources.len() {
        println!(
            "   🧹 [VISA] {} duplicate resource(s) removed ({} sources overlap)",
            before - resources.len(),
            3
        );
    }

    // Sort order:
    // Primary: New/unconnected candidates first (0), active connected devices LAST (1)
    // Secondary: Prefer VXI-11 (`::INSTR`, 0) over raw sockets (`::SOCKET`, 1)
    let active_set: std::collections::HashSet<&String> = active_resources.iter().collect();
    resources.sort_by_key(|r| {
        let is_active = active_set.contains(r);
        let is_instr = r.ends_with("::INSTR");
        (is_active, if is_instr { 0 } else { 1 })
    });

    resources
}
