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
//!
//! One job per file: `narration` (what the scan says), `publish` (putting it on
//! the bus), `sighting`, `probe`, `harvest`, `heartbeat/` and `write_daemon/`.
//! This file only declares them and re-exports what `visa_scan` uses.

mod declared_registry;
pub(crate) mod ear_proof;
mod harvest;
mod heartbeat;
mod narration;
mod probe;
mod publish;
mod sighting;
#[cfg(test)]
mod test_support;
mod write_daemon;

pub(crate) use declared_registry::{Chime, ALWAYS_ON_FIELD};
pub(crate) use declared_registry::{doc_is_always_on, is_always_on, is_listen_only, replace as declare};
pub(crate) use harvest::harvest_retained_documents;
pub(crate) use heartbeat::spawn_visa_heartbeat;
pub(crate) use narration::{scan_log, set_scan_state};
pub(crate) use probe::probe_idn_by_host;
pub(crate) use publish::{send_state, wipe_device, wipe_legacy_leaves};
pub(crate) use sighting::claim_presence;
pub(crate) use write_daemon::spawn_visa_write_daemon;
