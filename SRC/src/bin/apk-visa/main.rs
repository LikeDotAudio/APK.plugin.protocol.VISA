// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! `apk-visa` — the VISA instrument agent as its own container.
//!
//! THE AGENT THAT WAS THE ORCHESTRATOR'S `services/visa.rs`, `visa_scan.rs` and
//! `visa_constants.rs`, moved into the crate that speaks the protocol by
//! PLAN-3316.01 step 6.6 — the last plugin the orchestrator ran in-process. The
//! scan loop, the heartbeat, the Write daemon (SCPI in, `/Read` + `/Reply` out)
//! and the Rescan/Clear triggers are the ones that ran there, publishing the same
//! topics; the runner adds what the orchestrator did for it — the retained
//! config, the last will, the self test (`apkaudio_visa::self_test`), the
//! `incoming/api` self-description — and exits the process if the agent returns.
//!
//! THE PANEL BUILDER STAYED BEHIND, and the bus is the whole interface: every
//! live `…/visa/Scan/State` this agent announces is the orchestrator's cue to
//! redraw the Discovered tab (`services::discovered_panels` there).
//!
//! THE IMAGE IS THE PLAIN PLUGIN ONE. The probe and the write were `python3 -c`
//! programs over pyvisa, which is why this ran in `plugins-python`; they are
//! native now (`apkaudio_visa::vxi11`, `apkaudio_visa::instrument`), and every
//! number they run on is `config.ini`'s (`apkaudio_visa::settings`).
//!
//! THE SCAN TASK TICKS THE RUNNER (`apk_plugin_runner::tick`) at every stage
//! of a pass and every few seconds between passes, which arms the runner's
//! stall detection (`APK_PLUGIN_STALL_SECS`, 120 s): a pass wedged on one
//! probe is an exit and a restart, not a process that sits there "alive".
//! A pass measured 55–69 s over 3 003 passes (2026-10-30), so 120 s is margin.
//!
//! A STOP (a `docker stop`) CLOSES LINKS BEFORE IT EXITS. It used to be what
//! the agent sent a Python probe so the script's `finally` destroyed its link;
//! now the same promise is kept by `close_links`, a drain registered with the
//! runner's `at_stop` (PLAN-3428.01, RP-01). The runner owns SIGTERM, runs the
//! drain, and exits 143 like every plugin — this agent used to catch the
//! signal itself and exit 0.
//!
//! Environment:
//!   APK_INSTRUMENTS_DIR    the instrument library (declared sheets + KOMAND
//!                          tables); the image sets `/opt/apk/Instruments`
//!   APK_VISA_NO_SCAN=1     skip the first sweep and come up on what the bus
//!                          already holds (was the orchestrator's `--no-scan`)
//!   APKAUDIO_VISA_SCAN_INTERVAL_SECS / APKAUDIO_VISA_HEARTBEAT_SECS  as before

mod visa;
mod visa_scan;

use std::path::PathBuf;

const CONFIG_INI: &str = include_str!("../../../config.ini");

fn main() {
    // This crate's own name and version into `incoming/api` (PLAN-3407.01).
    apk_plugin_runner::stamp!();
    // The compiled-in agent.toml (ROAD-3478): loopback telemetry on
    // 127.0.0.1:8222 — `running` until an instrument replies, `serving` after.
    apk_plugin_runner::__declare_manifest!("agent.toml");
    apk_plugin_runner::serve(
        apk_plugin_runner::Plugin {
            token: "visa",
            config_ini: CONFIG_INI,
            self_test: apkaudio_visa::self_test::self_test_json,
        },
        vec![("run_visa_agent", Box::new(|host: String, port: u16| run_visa_agent(&host, port)))],
    )
}

/// The instrument library: `APK_INSTRUMENTS_DIR`, else config.ini
/// `instruments_dir`. It used to fall back to the checkout this was compiled
/// out of (`CARGO_MANIFEST_DIR/../../../INSTRUMENTS`, a sibling repo); now a
/// missing library is said, by name, at boot (audit 2026-10-30 #2).
fn library() -> PathBuf {
    let (dir, from) = match std::env::var_os("APK_INSTRUMENTS_DIR").filter(|d| !d.is_empty()) {
        Some(dir) => (PathBuf::from(dir), "APK_INSTRUMENTS_DIR"),
        None => (PathBuf::from(&apkaudio_visa::settings::settings().instruments_dir), "config.ini instruments_dir"),
    };
    if !dir.is_dir() {
        apk_plugin_runner::elog!(
            error,
            "🛑 [VISA] instrument library {} ({from}) is not a directory — no .komand table or panel template will be found. \
             Set APK_INSTRUMENTS_DIR to the INSTRUMENTS checkout.",
            dir.display()
        );
    }
    dir
}

fn no_scan() -> bool {
    std::env::var("APK_VISA_NO_SCAN").is_ok_and(|v| apkaudio_bench::trigger::is_truthy(v.trim()))
}

/// Blocks for the life of the agent, which is what the runner expects of an
/// agent: returning is a death it reports and exits on.
fn run_visa_agent(mqtt_host: &str, mqtt_port: u16) {
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(why) => {
            apk_plugin_runner::elog!(error, "🛑 [VISA] no async runtime: {why}");
            apk_plugin_runner::loopback::fatal(format!("no async runtime: {why}"));
            return;
        }
    };
    let library = library();
    println!("📚 [VISA] instrument library: {}", library.display());
    // Read now, not on the first probe: a config.ini missing a key stops the
    // agent at boot, naming the key, rather than mid-scan.
    let _ = apkaudio_visa::settings::settings();
    apk_plugin_runner::at_stop("visa:close_links", close_links);
    runtime.block_on(async move {
        // THE SCAN TASK IS WATCHED, not just started. It used to be spawned and
        // forgotten while this blocked on SIGTERM, so a scan task that returned
        // or panicked left the process up, the runner's agent thread alive and
        // `state` reading online for an agent that scanned nothing. Now its end
        // is this function's end: a return is the runner's "agent returned"
        // (exit 70), a panic is re-raised into the runner's "agent panicked"
        // (exit 101), and the container restarts.
        let scan = visa_scan::spawn(library, mqtt_host.to_string(), mqtt_port, no_scan());
        match scan.await {
            Ok(()) => {
                apk_plugin_runner::elog!(error, "🛑 [VISA] the scan task ended — the agent is done");
                apk_plugin_runner::loopback::fatal("the scan task ended");
            }
            Err(why) if why.is_panic() => std::panic::resume_unwind(why.into_panic()),
            Err(why) => {
                apk_plugin_runner::elog!(error, "🛑 [VISA] the scan task was cancelled: {why}");
                apk_plugin_runner::loopback::fatal(format!("the scan task was cancelled: {why}"));
            }
        }
    });
}

/// On a stop, let every open link be destroyed before the runner exits.
///
/// A VXI-11 link abandoned mid-exchange stays OPEN on an E5810 for its 7200 s
/// keepalive, and a handful jam the gateway's bus. So a stop is not an exit:
/// new exchanges are refused, the ones in flight notice within `stop_poll_ms`
/// and go straight to DESTROY_LINK, and this returns when none are left or
/// `shutdown_grace_ms` has passed. The runner calls it on SIGTERM/SIGINT
/// (its `at_stop`), on a thread of its own, and exits 143 after it.
fn close_links() {
    apkaudio_visa::vxi11::request_stop();
    let grace = apkaudio_visa::settings::settings().shutdown_grace;
    let poll = apkaudio_visa::settings::settings().stop_poll;
    let until = std::time::Instant::now() + grace;
    while apkaudio_visa::vxi11::in_flight() > 0 && std::time::Instant::now() < until {
        std::thread::sleep(poll);
    }
    let left = apkaudio_visa::vxi11::in_flight();
    if left > 0 {
        apk_plugin_runner::elog!(error, "🛑 [VISA] stop: {left} exchange(s) still open after {grace:?} — exiting anyway");
    } else {
        println!("🛑 [VISA] stop: every link closed — exiting");
    }
}

#[cfg(test)]
mod manifest_tests {
    /// The manifest the binary compiles in parses, declares the loopback port
    /// and lists every key of config.ini's [visa] as read (ROAD-3478).
    #[test]
    fn the_compiled_in_manifest_parses_and_reads_every_config_key() {
        let manifest = apkaudio_contracts::embedded_manifest!().expect("agent.toml parses");
        assert_eq!(manifest.name, "visa");
        assert_eq!(manifest.telemetry_port, 8222);
        let config = apk_plugin_runner::ini_to_json(include_str!("../../../config.ini"));
        let keys: Vec<&str> = config["visa"].as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(manifest.unread_config_keys(keys), Some(0), "a [visa] key nothing reads");
    }
}
