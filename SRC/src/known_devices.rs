// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
use serde::Deserialize;
use std::collections::HashMap;
use std::fs;

#[derive(Deserialize)]
struct DeviceInfo {
    #[serde(rename = "type")]
    device_type: String,
    notes: String,
}

/// The knowledge base compiled into the binary — the guaranteed fallback.
/// The on-disk copy wins when found, so devices can be added without
/// recompiling.
///
/// The source file is `APK:BareMetal/Instruments:VISA/_komand/knownDevices.json`, and
/// it is the ONE copy: a second one beside this crate is one edit away from a
/// discovery table and a command table disagreeing about what an instrument is.
///
/// Staged into `OUT_DIR` by `build.rs` rather than reached with a literal chain
/// of `..`. The distance from this crate to that file is a fact about the
/// surrounding layout, not about this crate, and it differs between a checkout
/// and the container image — so it is discovered at build time. See `build.rs`.
const EMBEDDED_KB: &str = include_str!(concat!(env!("OUT_DIR"), "/knownDevices.json"));

fn load_kb() -> HashMap<String, DeviceInfo> {
    // An on-disk copy overrides the compiled-in one, so a device can be added
    // without a rebuild. Found by walking UP from cwd rather than by a fixed
    // relative path: this runs from the crate directory, the repository root and
    // `/app` in the container, and no one chain of `..` is right in all three.
    //
    // Every layout is tried at every ancestor — a checkout keeps the file in its
    // own stack, `APK:PODS/POD:APK/APK:data:INSTRUMENTS/SRC/` since 2026-09-17,
    // the image stages it at the top of the build context, and the older
    // BareMetal spelling is kept. Missing everywhere is not an error here:
    // EMBEDDED_KB is the fallback, and it is always present.
    const ON_DISK: [&str; 5] = [
        "APK:PODS/POD:APK_THICK/APK:INSTRUMENTS/_komand/knownDevices.json",
        "APK:INSTRUMENTS/_komand/knownDevices.json",
        "Instruments:VISA/_komand/knownDevices.json",
        "APK:PODS/POD:APK/APK:data:INSTRUMENTS/SRC/_komand/knownDevices.json",
        "APK:PODS/APK:BareMetal/SRC/Instruments:VISA/_komand/knownDevices.json",
    ];
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(mut dir) = std::env::current_dir() {
        loop {
            for suffix in ON_DISK {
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
