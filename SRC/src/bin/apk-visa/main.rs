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
//! THE IMAGE IS `plugins-python`: the probe and the write are `python3 -c`
//! programs over pyvisa (see `visa_constants`), exactly as they were on the node.
//!
//! Environment:
//!   APK_INSTRUMENTS_DIR    the instrument library (declared sheets + KOMAND
//!                          tables); the image sets `/opt/apk/Instruments`
//!   APK_VISA_NO_SCAN=1     skip the first sweep and come up on what the bus
//!                          already holds (was the orchestrator's `--no-scan`)
//!   APKAUDIO_VISA_SCAN_INTERVAL_SECS / APKAUDIO_VISA_HEARTBEAT_SECS  as before

mod visa;
mod visa_constants;
mod visa_scan;

use std::path::PathBuf;

const CONFIG_INI: &str = include_str!("../../../config.ini");

fn main() {
    apk_plugin_runner::serve(
        apk_plugin_runner::Plugin {
            token: "visa",
            config_ini: CONFIG_INI,
            self_test: apkaudio_visa::self_test::self_test_json,
        },
        vec![("run_visa_agent", Box::new(|host: String, port: u16| run_visa_agent(&host, port)))],
    )
}

/// The instrument library: `APK_INSTRUMENTS_DIR`, else the checkout this was
/// compiled out of (`PODS/POD:THICK/INSTRUMENTS`), else the image's copy.
fn library() -> PathBuf {
    if let Some(dir) = std::env::var_os("APK_INSTRUMENTS_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(dir);
    }
    let checkout = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../INSTRUMENTS"));
    if checkout.is_dir() {
        return checkout;
    }
    PathBuf::from("/opt/apk/Instruments")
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
            eprintln!("🛑 [VISA] no async runtime: {why}");
            return;
        }
    };
    let library = library();
    println!("📚 [VISA] instrument library: {}", library.display());
    runtime.block_on(async move {
        visa_scan::spawn(library, mqtt_host.to_string(), mqtt_port, no_scan());
        std::future::pending::<()>().await;
    });
}
