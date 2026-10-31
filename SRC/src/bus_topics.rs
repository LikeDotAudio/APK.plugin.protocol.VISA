// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Every topic `apk-visa` names, built by the contract (`apkaudio_contracts::topics`).
//!
//! ONE PLACE, AND NO LITERAL IN IT. The device prefix, the three triggers, the
//! write filter, the scan narration and state, and the boot harvest's marker
//! were each a `"APK.audio/System/Protocols/visa/…"` string at its call site
//! (RP-07). They are built here from `topics::{visa_device, protocols,
//! protocols_scan_log, visa_write_wildcard}` so the root and the segment rule
//! live in the contract and nowhere else.
//!
//! A FREE-TEXT SEGMENT IS SANITISED, NOT TRUSTED. A family and a model come off
//! an instrument's `*IDN?` and a sheet; the house sanitiser
//! (`topics::sanitize_segment`) makes each a legal level — a space becomes `_`,
//! as it always did here — so the builder cannot fail on what an instrument
//! said about itself.

use apkaudio_contracts::topics::{self, sanitize_segment};

/// The bus token.
pub const PROTO: &str = "visa";

/// Segments the contract builds with no free text in them: they cannot fail.
fn fixed(path: &[&str]) -> String {
    topics::protocols(PROTO, path).expect("fixed segments are legal topic levels")
}

/// `APK.audio/System/Protocols/visa/Device` — the root of the device tree.
pub fn device_root() -> String {
    fixed(&["Device"])
}

/// `…/visa/Device/#` — every retained device document and leaf.
pub fn device_tree() -> String {
    format!("{}/#", device_root())
}

/// `…/visa/Device/{family}/{model}/{dev}` — one instrument's prefix, the one
/// every field, `Write`, `Read` and `Reply` hang off.
pub fn device_prefix(family: &str, model: &str, dev: &str) -> String {
    topics::visa_device(&sanitize_segment(family), &sanitize_segment(model), &sanitize_segment(dev))
        .expect("sanitised segments are legal topic levels")
}

/// `…/visa/Device/+/+/+/Write` — the write daemon's subscription.
pub fn write_wildcard() -> String {
    topics::visa_write_wildcard()
}

/// `…/visa/Device/Rescan` — a live truthy press starts a clean-slate pass.
pub fn rescan() -> String {
    fixed(&["Device", "Rescan"])
}

/// `…/visa/Device/Clear` — wipes every retained discovered-device topic.
pub fn clear() -> String {
    fixed(&["Device", "Clear"])
}

/// `…/visa/Device/Refresh` — ask ONE serial instrument again (payload: its
/// resource).
pub fn refresh() -> String {
    fixed(&["Device", "Refresh"])
}

/// `…/visa/Scan/Log` — the scan's narration (its own family for its retain
/// class: never retained).
pub fn scan_log() -> String {
    topics::protocols_scan_log(PROTO).expect("the token is a legal topic level")
}

/// `…/visa/Scan/State` — `scanning` | `idle`, retained.
pub fn scan_state() -> String {
    fixed(&["Scan", "State"])
}

/// `…/visa/Harvest/{nonce}` — the marker the boot harvest publishes after its
/// subscribe, so it knows every retained document has arrived.
pub fn harvest_marker(nonce: &str) -> String {
    topics::protocols(PROTO, &["Harvest", &sanitize_segment(nonce)])
        .expect("a sanitised nonce is a legal topic level")
}

#[cfg(test)]
mod tests {
    use super::*;
    use apkaudio_contracts::topics::{parse, ParsedTopic};

    /// The strings these replace, held so a builder change is a visible one.
    #[test]
    fn the_builders_spell_what_the_literals_did() {
        assert_eq!(device_root(), "APK.audio/System/Protocols/visa/Device");
        assert_eq!(device_tree(), "APK.audio/System/Protocols/visa/Device/#");
        assert_eq!(write_wildcard(), "APK.audio/System/Protocols/visa/Device/+/+/+/Write");
        assert_eq!(rescan(), "APK.audio/System/Protocols/visa/Device/Rescan");
        assert_eq!(clear(), "APK.audio/System/Protocols/visa/Device/Clear");
        assert_eq!(refresh(), "APK.audio/System/Protocols/visa/Device/Refresh");
        assert_eq!(scan_log(), "APK.audio/System/Protocols/visa/Scan/Log");
        assert_eq!(scan_state(), "APK.audio/System/Protocols/visa/Scan/State");
        assert_eq!(harvest_marker("12-34"), "APK.audio/System/Protocols/visa/Harvest/12-34");
    }

    /// A space in a family or model becomes `_`, as `replace(' ', "_")` did.
    #[test]
    fn a_device_prefix_keeps_the_old_spelling() {
        assert_eq!(
            device_prefix("Power Supply", "E3631A", "Dev730-4"),
            "APK.audio/System/Protocols/visa/Device/Power_Supply/E3631A/Dev730-4"
        );
        // And what an instrument says about itself cannot build a deeper topic.
        let odd = device_prefix("DMM", "34401A/x+#", "Dev0");
        assert_eq!(odd.split('/').count(), 8, "{odd}");
    }

    /// Every topic built here is one the contract's parser knows.
    #[test]
    fn every_built_topic_parses_as_a_declared_family() {
        for topic in [device_root(), rescan(), clear(), refresh(), scan_log(), scan_state(),
                      harvest_marker("1-2"), device_prefix("DMM", "34401A", "Dev0")] {
            assert!(!matches!(parse(&topic), ParsedTopic::Unknown { .. }), "{topic} parses as no family");
        }
    }
}
