// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! `asset_tags` — the operator's name for an instrument that has none of its own.
//!
//! IDENTITY IS A SERIAL OR A MAC, NEVER AN ADDRESS OR A PORT. Four HP 34401A
//! meters on this bench answer `*IDN?` with serial "0", and over RS-232 they
//! have no MAC; the HP 3235 matrix answers nothing at all. With no identity of
//! their own the contract (`apkaudio_contracts::identity::device_id_for`) falls
//! back to the address — `visa:ASRL-dev-ttyUSB0::INSTR` — which is the PORT:
//! replug a meter and it becomes another device, swap two and they trade
//! names. The owner's decision (2026-10-25): the operator DECLARES each one.
//!
//! A declaration maps a LOCATOR — where the plugin can see the instrument — to
//! an ASSET TAG, and the instrument is filed under that tag as its serial. The
//! contract is unchanged: a usable serial is a usable serial, whoever said it.
//! The tag rides in the device document as `asset_tag`, beside the instrument's
//! own `serial`, which stays what the instrument said — the heartbeat still
//! checks `*IDN?` against THAT (`device_doc::same_instrument`).
//!
//! ```text
//! [visa]
//! asset_tags = BGA5b2A8J14=BENCH-DMM-1; 1-6.2=BENCH-DMM-2; ttyUSB2=BENCH-DMM-3;
//!              TCPIP::44.44.44.222::gpib7,10::INSTR=BENCH-MATRIX-1
//! ```
//!
//! Locators, most specific first (the first one that matches wins):
//!
//!   1. the USB adapter's serial (sysfs `serial`) — follows the cable;
//!   2. the USB port path (`1-6.2`, the sysfs device name) — the socket;
//!   3. the tty name (`ttyUSB0`, `/dev/` optional) — the node, which moves
//!      when the kernel enumerates in another order;
//!   4. the VISA resource exactly as published — the only locator a GPIB or
//!      LAN instrument has (the 3235 behind its E5810).
//!
//! `;` SEPARATES ENTRIES, not `,` as in `APK_SERIAL_SETTINGS`: a GPIB resource
//! carries a comma (`gpib7,10`). The key is `asset_tags` in `config.ini`
//! (layered by `APK_PLUGIN_CONFIG` like every tunable), and `APK_ASSET_TAGS`,
//! when set and not empty, replaces it — the same override shape
//! `APK_SERIAL_SETTINGS` has.
//!
//! An instrument that reports a REAL serial keeps it: a declaration never
//! overrules the instrument, and saying so is logged once.

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

/// Where the plugin can see one instrument. Empty fields are unknown.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Locators {
    pub usb_serial: String,
    pub port_path: String,
    pub tty: String,
    pub resource: String,
}

impl Locators {
    /// A LAN or GPIB instrument: the resource is all there is.
    pub fn of_resource(resource: &str) -> Self {
        Locators { resource: resource.to_string(), ..Default::default() }
    }

    /// How to declare this instrument, best locator first — for the log line.
    fn how_to_declare(&self) -> String {
        [&self.usb_serial, &self.port_path, &self.tty, &self.resource]
            .into_iter()
            .find(|l| !l.is_empty())
            .map(|l| format!("asset_tags = {l}=<TAG>"))
            .unwrap_or_else(|| "asset_tags = <locator>=<TAG>".to_string())
    }
}

/// The declarations, parsed: `(locator, tag)` in the order written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssetTags(Vec<(String, String)>);

impl AssetTags {
    /// Parse `locator=TAG; locator=TAG`. An entry that does not read is
    /// reported and skipped; a tag that is a placeholder serial ("0", "n/a")
    /// would be no identity at all and is refused the same way.
    pub fn parse(spec: &str) -> Self {
        let mut out = Vec::new();
        for entry in spec.split(';').map(str::trim).filter(|e| !e.is_empty()) {
            // The LAST `=` splits: a locator never holds one, a resource may
            // hold `::` but not `=`, and a tag is a plain word.
            match entry.rsplit_once('=') {
                Some((locator, tag))
                    if !locator.trim().is_empty()
                        && apkaudio_bench::device_doc::usable_serial(tag).is_some()
                        && !tag.trim().contains(char::is_whitespace) =>
                {
                    out.push((locator.trim().trim_start_matches("/dev/").to_string(), tag.trim().to_string()));
                }
                _ => apk_plugin_runner::elog!(error, "   🛑 [VISA] asset_tags: cannot read `{entry}` — ignored"),
            }
        }
        AssetTags(out)
    }

    /// The tag declared for an instrument at these locators, most specific
    /// locator first.
    pub fn tag_for(&self, at: &Locators) -> Option<String> {
        let tty = at.tty.trim_start_matches("/dev/");
        [at.usb_serial.as_str(), at.port_path.as_str(), tty, at.resource.as_str()]
            .into_iter()
            .filter(|l| !l.is_empty())
            .find_map(|l| self.0.iter()
                .find(|(k, _)| k == l || (l == at.resource && crate::declarations::same_resource(k, l)))
                .map(|(_, tag)| tag.clone()))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// The process's declarations: every `tag` in the Rosetta Stone override
/// (`declarations::current`, INSTRUMENTS/_komand/declared.json) first, then
/// `APK_ASSET_TAGS` when set and not empty, else `asset_tags` from the
/// settings (compiled-in `config.ini` + `APK_PLUGIN_CONFIG`). The first
/// declaration for a locator wins, so the file does.
pub fn declared() -> AssetTags {
    static CONFIGURED: OnceLock<AssetTags> = OnceLock::new();
    let configured = CONFIGURED.get_or_init(|| {
        let spec = std::env::var("APK_ASSET_TAGS")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| crate::settings::settings().asset_tags.clone());
        AssetTags::parse(&spec)
    });
    let mut tags = crate::declarations::current().asset_tags();
    tags.extend(configured.0.iter().cloned());
    AssetTags(tags)
}

/// What an instrument is filed under, given what it said its serial was.
///
/// `Some(tag)` only for an instrument with NO usable serial of its own and a
/// declaration at one of its locators. Otherwise `None`, and once per locator
/// the log says why: undeclared (and how to declare it), or a declaration the
/// instrument's own serial overrules.
pub fn asset_tag(tags: &AssetTags, model: &str, own_serial: &str, at: &Locators) -> Option<String> {
    let declared = tags.tag_for(at);
    let has_own = apkaudio_bench::device_doc::usable_serial(own_serial).is_some();
    match (&declared, has_own) {
        (Some(_), false) => declared,
        (Some(tag), true) => {
            once(at, || format!(
                "   🏷️  [VISA] {model} at {} reports serial {own_serial}; the declared asset tag {tag} is ignored",
                at.resource));
            None
        }
        (None, true) => None,
        (None, false) => {
            once(at, || format!(
                "   🏷️  [VISA] {model} at {} has no serial of its own, so it is filed by where it is \
                 plugged in. Declare it: {} in config.ini [visa] (or APK_ASSET_TAGS)",
                at.resource, at.how_to_declare()));
            None
        }
    }
}

/// Say `line` once per resource for the life of the process.
fn once(at: &Locators, line: impl FnOnce() -> String) {
    static SAID: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let first = SAID
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(at.resource.clone());
    if first {
        println!("{}", line());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meter() -> Locators {
        Locators {
            usb_serial: "BGA5b2A8J14".into(),
            port_path: "1-6.2".into(),
            tty: "ttyUSB0".into(),
            resource: "ASRL/dev/ttyUSB0::INSTR".into(),
        }
    }

    #[test]
    fn each_locator_kind_declares() {
        for (spec, why) in [
            ("BGA5b2A8J14=DMM-1", "adapter serial"),
            ("1-6.2=DMM-1", "USB port path"),
            ("ttyUSB0=DMM-1", "tty name"),
            ("/dev/ttyUSB0=DMM-1", "tty with /dev/"),
            ("ASRL/dev/ttyUSB0::INSTR=DMM-1", "VISA resource"),
        ] {
            assert_eq!(AssetTags::parse(spec).tag_for(&meter()).as_deref(), Some("DMM-1"), "{why}");
        }
        // The declared 3235: a GPIB resource, comma and all.
        let tags = AssetTags::parse("TCPIP::44.44.44.222::gpib7,10::INSTR=MATRIX-1");
        assert_eq!(tags.tag_for(&Locators::of_resource("TCPIP::44.44.44.222::gpib7,10::INSTR")).as_deref(),
                   Some("MATRIX-1"));
    }

    #[test]
    fn the_most_specific_locator_wins() {
        let tags = AssetTags::parse("ttyUSB0=BY-TTY; 1-6.2=BY-PORT; BGA5b2A8J14=BY-ADAPTER");
        assert_eq!(tags.tag_for(&meter()).as_deref(), Some("BY-ADAPTER"));
        let moved = Locators { usb_serial: String::new(), ..meter() };
        assert_eq!(tags.tag_for(&moved).as_deref(), Some("BY-PORT"));
        assert_eq!(tags.tag_for(&Locators { tty: "ttyUSB3".into(), ..Default::default() }), None);
    }

    #[test]
    fn a_tag_is_used_only_when_the_instrument_has_no_serial() {
        let tags = AssetTags::parse("BGA5b2A8J14=DMM-1");
        assert_eq!(asset_tag(&tags, "34401A", "0", &meter()).as_deref(), Some("DMM-1"));
        assert_eq!(asset_tag(&tags, "33210A", "MY48000299", &meter()), None, "a real serial is kept");
        assert_eq!(asset_tag(&AssetTags::default(), "34401A", "0", &meter()), None, "undeclared");
    }

    #[test]
    fn an_unreadable_entry_is_skipped_not_guessed() {
        let tags = AssetTags::parse("ttyUSB0; =X; ttyUSB1=0; ttyUSB2=two words; ttyUSB3=OK-3;;");
        assert_eq!(tags.0, vec![("ttyUSB3".to_string(), "OK-3".to_string())]);
    }
}
