// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
use serde::Deserialize;
use std::collections::HashMap;
use std::fs;

#[derive(Deserialize)]
struct DeviceInfo {
    #[serde(default)]
    manufacturer: String,
    #[serde(rename = "type")]
    device_type: String,
    notes: String,
    /// The model's LAN CONTROL CONNECTION port (ROAD-3673): the second socket
    /// a Keysight LAN unit listens on beside its SCPI socket, where `DCL`
    /// clears its output queue. DECLARED from the model's manual
    /// (`SYSTem:COMMunicate:LAN:CONTrol?` names it), never discovered: a model
    /// without that query answers -113 and beeps. Absent = no control
    /// connection, and a socket query that gives up keeps grace + flush only.
    #[serde(default)]
    lan_control_port: Option<u16>,
}

/// The knowledge base compiled into the binary — the guaranteed fallback.
/// The on-disk copy wins when found, so devices can be added without
/// recompiling.
///
/// The source file is `PODS/POD.THICK/INSTRUMENTS/_komand/knownDevices.json`, and
/// it is the ONE copy: a second one beside this crate is one edit away from a
/// discovery table and a command table disagreeing about what an instrument is.
///
/// It arrives through the `apkaudio-known-devices` crate (`_komand/Cargo.toml`
/// in the INSTRUMENTS repository), named by git rev, so this plugin builds from
/// its own repository; inside the monorepo a [patch] points it at the local file.
const EMBEDDED_KB: &str = apkaudio_known_devices::KNOWN_DEVICES_JSON;

fn load_kb() -> HashMap<String, DeviceInfo> {
    // An on-disk copy overrides the compiled-in one, so a device can be added
    // without a rebuild. Found by walking UP from cwd rather than by a fixed
    // relative path: this runs from the crate directory, the repository root and
    // `/app` in the container, and no one chain of `..` is right in all three.
    //
    // Every layout is tried at every ancestor: the checkout's own spelling from
    // the repository root and from PODS/POD.THICK. Missing everywhere is not an
    // error here: EMBEDDED_KB is the fallback, and it is always present.
    // The suffixes are config (`known_devices` in config.ini, RP-14), not code.
    let on_disk = &crate::settings::settings().known_devices;
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(mut dir) = std::env::current_dir() {
        loop {
            for suffix in on_disk {
                candidates.push(dir.join(suffix));
            }
            if !dir.pop() {
                break;
            }
        }
    }
    for path in candidates {
        if let Ok(content) = fs::read_to_string(&path) {
            if let Ok(parsed) = serde_json::from_str::<HashMap<String, DeviceInfo>>(&content) {
                return parsed;
            }
        }
    }
    serde_json::from_str(EMBEDDED_KB).unwrap_or_default()
}

/// What an instrument is, by model string: `(type, notes)`.
/// Unknown models answer `("Unknown Instrument", "Not in Knowledge Base")`
/// rather than failing — an unrecognised box is still a discovered box.
pub fn get_device_info(model: &str) -> (String, String) {
    let known_devices = load_kb();
    if let Some(info) = known_devices.get(model) {
        (info.device_type.clone(), info.notes.clone())
    } else {
        ("Unknown Instrument".to_string(), "Not in Knowledge Base".to_string())
    }
}

/// The manufacturer `knownDevices.json` names for a model, when it holds it.
pub fn get_manufacturer(model: &str) -> Option<String> {
    load_kb().get(model).map(|info| info.manufacturer.clone()).filter(|m| !m.is_empty())
}

/// The LAN control-connection port `knownDevices.json` declares for a model,
/// when its manual gives one (`lan_control_port`, ROAD-3673).
pub fn lan_control_port(model: &str) -> Option<u16> {
    load_kb().get(model).and_then(|info| info.lan_control_port).filter(|p| *p != 0)
}
