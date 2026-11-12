// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! ONE API (audit 2026-10-30 #3). The PyO3 `python` feature — `connect`,
//! `get_idn`, `reset`, `status`, `error_check`, `resource_manager`, `proxy`
//! and its own MQTT publisher/listener in `mqtt/` — was a second public surface
//! for oaRustCore's extension module, which no longer links this crate
//! (PLAN-3316.01 step 6.6). Nothing in the tree enabled it, so it is retired:
//! the crate is the `apk-visa` agent's library, with one MQTT client (the
//! agent's `rumqttc` session). Git history keeps the PyO3 surface.

pub mod known_devices;
pub mod scan_for_devices;
// The error-queue reader `self_test` asks (PLAN-645.01).
pub mod pyvisa_wrapper;
pub mod scanner;
// Every tunable below, from config.ini — see settings.rs for why no number
// lives in code.
pub mod settings;
pub mod bus_topics;
pub mod asset_tags;
// The Rosetta Stone override: what a person declared is at a locator.
pub mod declarations;
// The native VXI-11 client and the one-question exchange over it (or a raw
// SCPI socket, or a serial port) — what the `python3 -c` probe and write were.
pub mod vxi11;
pub mod activity;
pub mod instrument;
// The opt-in per-job exchange trace ("🐞 Retry with debug", 2026-11-11).
pub mod trace;
pub mod mdns_zeroconf;
pub mod usb_enumerator;
pub mod serial_hunter;
pub mod serial_publish;
pub mod usbtmc;
// Moved to LIB.BENCH (PLAN-3316.01 step 6.6) so the orchestrator's panel
// builder can read the document without linking this driver. Same path here.
pub use apkaudio_bench::device_doc;


/// This crate's own self test — what it can prove about itself with nothing
/// plugged in. Reached from the bus through `outgoing/selftest_run`; see
/// `apkaudio_contracts::self_test` for the two inputs and the withdrawal the
/// first of them performs. PLAN-459.01.
pub mod self_test;
/// THE HOUR — the retained `Time/Hour` document, read: which phase holds what.
pub mod the_hour;
#[cfg(test)]
mod test_hosts;
