// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The handles the scan loop shares with its two daemons, and the daemons —
//! the Write daemon and the heartbeat — started on them.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use crate::visa::{spawn_visa_heartbeat, spawn_visa_write_daemon};

/// What the scan loop, the Write daemon and the heartbeat share.
pub(in crate::visa_scan) struct Shared {
    /// The Write daemon and the scan loop share the topic→resource map:
    /// every rescan swaps in a fresh mapping.
    pub(in crate::visa_scan) topic_to_resource: Arc<Mutex<HashMap<String, String>>>,
    /// Resources that must never be sent a query.
    ///
    /// The heartbeat re-verifies one instrument a minute with `*IDN?`. A
    /// listen-only unit cannot answer that, so it would be marked
    /// unreachable for ever, and every rotation would spend the probe
    /// timeout holding a GPIB gateway that other instruments are queued
    /// behind. Declared devices name themselves here and the heartbeat
    /// steps over them.
    pub(in crate::visa_scan) listen_only: Arc<Mutex<HashSet<String>>>,
    /// Raised for the duration of a scan so the heartbeat stands aside: a
    /// GPIB gateway serves one link at a time, and two probers competing for
    /// it is how a healthy instrument reports as missing.
    pub(in crate::visa_scan) scanning_flag: Arc<AtomicBool>,
}

/// Build the shared handles and start the Write daemon, then the heartbeat.
///
/// Returns them with the rescan receiver. Rescan trigger: the Discovered
/// tab's Scan panel publishes value=1 (non-retained) to .../visa/Device/Rescan;
/// the daemon thread signals this loop. Capacity 1: triggers during a running
/// scan coalesce.
pub(in crate::visa_scan) fn start(host: &str, port: u16) -> (Shared, tokio::sync::mpsc::Receiver<()>) {
    let topic_to_resource: Arc<Mutex<HashMap<String, String>>> = Default::default();
    let (rescan_tx, rescan_rx) = tokio::sync::mpsc::channel::<()>(1);
    let listen_only: Arc<Mutex<HashSet<String>>> = Default::default();

    spawn_visa_write_daemon(topic_to_resource.clone(), rescan_tx, host.to_string(), port);
    let scanning_flag = Arc::new(AtomicBool::new(false));
    spawn_visa_heartbeat(topic_to_resource.clone(), scanning_flag.clone(),
                         listen_only.clone(), host.to_string(), port);

    (Shared { topic_to_resource, listen_only, scanning_flag }, rescan_rx)
}
