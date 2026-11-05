// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! One scan pass, one stage per file, run in this order by `run_pass`:
//! `known` → `clean_slate` → `warm` → `sweep` → `serial` → `declared` →
//! `unknown` → `settle`. `attribute` (with the pure `identified`) is what the
//! warm start and the sweep hand their probe results to.

mod attribute;
mod clean_slate;
mod declared;
mod declared_presence;
mod identified;
mod known;
mod serial;
mod settle;
mod sweep;
mod unknown;
mod warm;

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::visa::{scan_log, set_scan_state};

use super::boot::services::Shared;

pub(crate) use declared_presence::{declared_fields, declared_presence, DeclaredPresence};

/// What one pass accumulates while it attributes probe results.
///
/// No counter: `Dev<id>` is read off each instrument's own address (or
/// LAN serial) — `apkaudio_bench::dev_id` — so the order a pass hears
/// instruments in can never swap two of them.
#[derive(Default)]
pub(super) struct Pass {
    /// One physical instrument can be reachable by more than one transport —
    /// a Rigol scope answers BOTH `TCPIP::<ip>::INSTR` (VXI-11) and
    /// `TCPIP::<ip>::5555::SOCKET`, and showed up as two identical rows.
    /// After *IDN? we know the real identity, so publish each instrument once.
    ///
    /// Keyed on the SERIAL, and only when the serial is actually meaningful.
    /// This bench has four HP 34401A DMMs that all report serial "0"; keying
    /// on (model, serial) alone would silently merge four real instruments
    /// into one. When a device gives us nothing to identify itself with, every
    /// resource is kept — a duplicate row is a far smaller error than a
    /// disappeared instrument.
    seen_identities: HashSet<(String, String)>,
    /// Fresh map per scan; swapped into the shared handle when it settles.
    scan_topic_to_resource: HashMap<String, String>,
    /// Every candidate that gave no identity this pass. The ones a gateway
    /// LISTS are published as Unknown after the probes — see `unknown`.
    silent: Vec<String>,
}

/// Run one pass, start to settled.
///
/// `clean_slate`: whether the pass starts from a clean slate of trust — the
/// boot pass and any pass a live Rescan asked for.
pub(super) async fn run_pass(
    mqtt_client: &rumqttc::Client,
    shared: &Shared,
    root: &Path,
    clean_slate: bool,
) {
    // Every stage boundary is a tick: the runner's stall window (120 s) is
    // held against the slowest single stage, not against the whole pass.
    apk_plugin_runner::tick();
    let known_resources = known::known_resources(&shared.topic_to_resource);
    clean_slate::demote_before_sweep(mqtt_client, &shared.topic_to_resource, clean_slate);

    shared.scanning_flag.store(true, std::sync::atomic::Ordering::Relaxed);
    set_scan_state(mqtt_client, "scanning");
    scan_log(mqtt_client, "info", "Scan started — hunting for VXI-11/LAN gateways and instruments…");
    // The `scanning` above is also the panel builder's cue: it redraws the
    // tables as "scanning" rather than last scan's results while this one
    // runs, and it does so on receipt, so it cannot draw them green first.

    let mut pass = Pass::default();
    let (warm, gateway_listings) = warm::warm_start(mqtt_client, &mut pass, &known_resources).await;
    apk_plugin_runner::tick();
    let (serial, mut gateway_listings) =
        sweep::sweep(mqtt_client, &mut pass, &warm, gateway_listings).await;
    apk_plugin_runner::tick();
    serial::publish_serial(mqtt_client, &mut pass.scan_topic_to_resource, &shared.topic_to_resource, &serial).await;
    apk_plugin_runner::tick();
    declared::publish_declared(mqtt_client, root, &mut gateway_listings,
                               &mut pass.scan_topic_to_resource, &shared.listen_only).await;
    apk_plugin_runner::tick();
    unknown::publish_unknown(mqtt_client, pass.silent, &mut pass.scan_topic_to_resource,
                             &shared.topic_to_resource, &gateway_listings);
    settle::settle(mqtt_client, pass.scan_topic_to_resource, &shared.topic_to_resource,
                   &shared.scanning_flag);
    apk_plugin_runner::tick();
}
