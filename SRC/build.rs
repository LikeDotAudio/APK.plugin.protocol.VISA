// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Locates the instrument knowledge base and stages it for `include_str!`.
//!
//! `knownDevices.json` lives outside this crate, and the number of `..` between
//! the two differs per layout: in a checkout it is one level up, in
//! `APK:BareMetal/Instruments:VISA/`, while the container image flattens the
//! backend and stages the file at a different depth. A literal relative path in
//! the source is therefore correct in at most one of them, and wrong at COMPILE
//! time in the other.
//!
//! So the path is discovered instead of counted: walk up from this crate and
//! take the first ancestor holding the file under either known prefix, then copy
//! it to `OUT_DIR` where `known_devices.rs` includes it by a fixed name.
//!
//! A missing file is a hard build error naming every directory searched — the
//! failure this replaces reported a path nobody had written.

use std::path::PathBuf;

const SUFFIXES: [&str; 10] = [
    "PODS/POD.THICK/INSTRUMENTS/_komand/knownDevices.json",
    "INSTRUMENTS/_komand/knownDevices.json",
    "APK:PODS/POD:APK_THICK/APK:INSTRUMENTS/_komand/knownDevices.json",
    "APK:INSTRUMENTS/_komand/knownDevices.json",
    "APK:DATA/APK:data:INSTRUMENTS/SRC/_komand/knownDevices.json",
    "APK:data:INSTRUMENTS/SRC/_komand/knownDevices.json",
    "PLUGIN:instruments:VISA/_komand/knownDevices.json",
    "instruments:VISA/_komand/knownDevices.json",
    "APK:PODS/POD:APK_THICK/APK:BareMetal/PLUGINS/PLUGIN:instruments:VISA/_komand/knownDevices.json",
    "APK:PODS/APK:BareMetal/SRC/instruments:VISA/_komand/knownDevices.json",
];

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("knownDevices.json");

    let mut searched = Vec::new();
    let mut directory = Some(manifest.as_path());
    while let Some(here) = directory {
        for suffix in SUFFIXES {
            let candidate = here.join(suffix);
            if candidate.is_file() {
                println!("cargo:rerun-if-changed={}", candidate.display());
                std::fs::copy(&candidate, &out).unwrap_or_else(|e| {
                    panic!("could not stage {}: {e}", candidate.display())
                });
                return;
            }
            searched.push(candidate);
        }
        directory = here.parent();
    }

    panic!(
        "knownDevices.json not found. Searched:\n  {}",
        searched
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join("\n  ")
    );
}
