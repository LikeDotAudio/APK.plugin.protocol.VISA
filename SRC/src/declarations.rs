// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! `declarations` — the Rosetta Stone OVERRIDE: what a PERSON says is at a place.
//!
//! `knownDevices.json` says what a model is. `INSTRUMENTS/_komand/declared.json`
//! says what the instrument AT A LOCATOR is, for a box that cannot say so
//! itself. Owner, 2026-11-05, of the silent row at GPIB 10: "with 100% certainty
//! this is 10 … the declaration of GPIB 10 is a switcher … it should be in the
//! rosetta stone or a rosetta stone overwrite — that is a hard written thing".
//!
//! One entry, one locator (the same four kinds `asset_tags` reads: a USB
//! adapter's serial, a USB port path, a tty name, or the VISA resource):
//!
//! ```json
//! "TCPIP::44.44.44.222::gpib7,10::INSTR": {
//!   "model": "3235", "tag": "BENCH-MATRIX-1",
//!   "declared_by": "Anthony Kuzub", "declared_at": "2026-11-05", "note": "…",
//!   "confirmed_by": "…", "confirmed_at": "…"
//! }
//! ```
//!
//! WHAT IT DOES, and what it never does:
//!
//! * A silent instrument at a declared locator is filed AS the declared model
//!   (manufacturer and type from `knownDevices.json`), its document carrying
//!   `declared: true` and the declaration — so its panel, its commands and the
//!   hourly self-test apply. It is still NOT verified: nothing answered.
//! * `tag` is its asset tag (`asset_tags`' role, folded in here: one file says
//!   who a serial-less box is). `[visa] asset_tags` still layers on top for a
//!   bench running without this checkout.
//! * An instrument that DOES answer is believed. If its `*IDN?` names another
//!   model the declaration is wrong, and that is said loudly
//!   (`declaration_mismatch`, contracts/problems), never papered over.
//!
//! WHERE IT IS READ FROM: `APK_DECLARATIONS` when set, else the first of
//! `[visa] declarations` that reads (an absolute path as is, a relative one at
//! every ancestor of the working directory), else the copy compiled in from the
//! `apkaudio-known-devices` crate, so a bare image has it. Re-read when the
//! file changes, so a declaration made on the Discovery page counts on the next
//! pass.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use serde_json::{json, Map, Value};

use crate::asset_tags::Locators;

/// The problems-catalogue code for a declaration the instrument contradicts.
pub const MISMATCH_CODE: &str = "declaration_mismatch";

/// One person's word about one place.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Declaration {
    pub locator: String,
    /// A key of `knownDevices.json`; `None` for a tag-only declaration.
    pub model: Option<String>,
    pub tag: Option<String>,
    pub declared_by: String,
    pub declared_at: String,
    pub note: String,
    pub confirmed_by: Option<String>,
    pub confirmed_at: Option<String>,
}

impl Declaration {
    /// The declaration as the device document carries it.
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("locator".into(), json!(self.locator));
        for (k, v) in [("model", &self.model), ("tag", &self.tag),
                       ("confirmed_by", &self.confirmed_by), ("confirmed_at", &self.confirmed_at)] {
            if let Some(v) = v {
                m.insert(k.into(), json!(v));
            }
        }
        m.insert("declared_by".into(), json!(self.declared_by));
        m.insert("declared_at".into(), json!(self.declared_at));
        if !self.note.is_empty() {
            m.insert("note".into(), json!(self.note));
        }
        Value::Object(m)
    }

    /// Is the locator a VISA resource (rather than a USB/tty locator)?
    pub fn is_resource(&self) -> bool {
        self.locator.contains("::")
    }

    /// When an instrument at this locator answered `*IDN?` as `idn_model`:
    /// `Some(detail)` if that contradicts the declared model.
    pub fn mismatch(&self, idn_model: &str) -> Option<String> {
        let declared = self.model.as_deref()?;
        let said = idn_model.trim();
        if said.is_empty() || said.eq_ignore_ascii_case("Unknown") || said.eq_ignore_ascii_case(declared.trim()) {
            return None;
        }
        Some(format!(
            "{} is declared a {declared} (by {}, {}), and the instrument there answers *IDN? as {said}. \
             The instrument is believed; fix or withdraw the declaration in INSTRUMENTS/_komand/declared.json.",
            self.locator, self.declared_by, self.declared_at))
    }
}

/// Two VISA resources name the same place: case-blind, and `TCPIP0::` is
/// `TCPIP::` (board 0 is the default board).
pub fn same_resource(a: &str, b: &str) -> bool {
    fn norm(r: &str) -> String {
        let r = r.trim().to_ascii_lowercase();
        match r.strip_prefix("tcpip0::") {
            Some(rest) => format!("tcpip::{rest}"),
            None => r,
        }
    }
    !a.trim().is_empty() && norm(a) == norm(b)
}

/// Every declaration in one file, in the file's order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Declarations {
    pub list: Vec<Declaration>,
    /// Where they came from — a path, or "compiled-in".
    pub source: String,
}

impl Declarations {
    /// Parse `declared.json`. An entry that does not read is refused by name;
    /// the whole file failing to parse is an error.
    pub fn parse(text: &str, source: &str) -> Result<Declarations, String> {
        let file: Value = serde_json::from_str(text).map_err(|e| format!("{source}: not JSON ({e})"))?;
        let Some(entries) = file.get("declarations").and_then(Value::as_object) else {
            return Err(format!("{source}: no `declarations` object"));
        };
        let text_of = |d: &Value, k: &str| d.get(k).and_then(Value::as_str).map(str::trim)
            .filter(|s| !s.is_empty()).map(str::to_string);
        let mut list = Vec::new();
        for (locator, d) in entries {
            let decl = Declaration {
                locator: locator.trim().trim_start_matches("/dev/").to_string(),
                model: text_of(d, "model"),
                tag: text_of(d, "tag").filter(|t| crate::device_doc::usable_serial(t).is_some()
                    && !t.contains(char::is_whitespace)),
                declared_by: text_of(d, "declared_by").unwrap_or_default(),
                declared_at: text_of(d, "declared_at").unwrap_or_default(),
                note: text_of(d, "note").unwrap_or_default(),
                confirmed_by: text_of(d, "confirmed_by"),
                confirmed_at: text_of(d, "confirmed_at"),
            };
            if decl.locator.is_empty() || (decl.model.is_none() && decl.tag.is_none()) {
                apk_plugin_runner::elog!(error, "   🛑 [VISA] {source}: declaration `{locator}` names neither a model nor a usable tag — ignored");
                continue;
            }
            list.push(decl);
        }
        Ok(Declarations { list, source: source.to_string() })
    }

    /// The declaration for an instrument at these locators, most specific first.
    pub fn at(&self, at: &Locators) -> Option<&Declaration> {
        let tty = at.tty.trim_start_matches("/dev/");
        for l in [at.usb_serial.as_str(), at.port_path.as_str(), tty] {
            if l.is_empty() {
                continue;
            }
            if let Some(d) = self.list.iter().find(|d| !d.is_resource() && d.locator == l) {
                return Some(d);
            }
        }
        self.at_resource(&at.resource)
    }

    /// The declaration whose locator is this VISA resource.
    pub fn at_resource(&self, resource: &str) -> Option<&Declaration> {
        self.list.iter().find(|d| d.is_resource() && same_resource(&d.locator, resource))
    }

    /// Declarations that name a model at a VISA resource — the ones a scan
    /// publishes even when nothing answers there.
    pub fn modelled_resources(&self) -> impl Iterator<Item = &Declaration> {
        self.list.iter().filter(|d| d.is_resource() && d.model.is_some())
    }

    /// `(locator, tag)` for every declaration carrying a tag.
    pub fn asset_tags(&self) -> Vec<(String, String)> {
        self.list.iter()
            .filter_map(|d| d.tag.clone().map(|t| (d.locator.clone(), t)))
            .collect()
    }
}

/// The compiled-in copy, which a bare image always has.
fn compiled_in() -> Declarations {
    Declarations::parse(apkaudio_known_devices::DECLARED_JSON, "compiled-in")
        .unwrap_or_else(|e| {
            apk_plugin_runner::elog!(error, "   🛑 [VISA] the compiled-in declared.json does not read: {e}");
            Declarations { source: "compiled-in".into(), ..Default::default() }
        })
}

/// Where an on-disk declared.json may be, in order.
fn candidates() -> Vec<PathBuf> {
    if let Some(p) = std::env::var("APK_DECLARATIONS").ok().filter(|s| !s.trim().is_empty()) {
        return vec![PathBuf::from(p)];
    }
    let mut out = Vec::new();
    let cwd = std::env::current_dir().ok();
    for entry in &crate::settings::settings().declarations {
        let path = Path::new(entry);
        if path.is_absolute() {
            out.push(path.to_path_buf());
        } else if let Some(mut dir) = cwd.clone() {
            loop {
                out.push(dir.join(path));
                if !dir.pop() {
                    break;
                }
            }
        }
    }
    out
}

/// The declarations now in force. Re-read when the file found (or its mtime)
/// changes; the compiled-in copy when no file is found.
pub fn current() -> Arc<Declarations> {
    type Key = Option<(PathBuf, Option<SystemTime>)>;
    static CACHE: Mutex<Option<(Key, Arc<Declarations>)>> = Mutex::new(None);
    let found: Key = candidates().into_iter().find(|p| p.is_file())
        .map(|p| { let m = std::fs::metadata(&p).and_then(|m| m.modified()).ok(); (p, m) });
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((key, decls)) = cache.as_ref() {
        if *key == found {
            return decls.clone();
        }
    }
    let decls = match &found {
        Some((path, _)) => {
            let source = path.display().to_string();
            match std::fs::read_to_string(path).map_err(|e| format!("{source}: {e}"))
                .and_then(|t| Declarations::parse(&t, &source))
            {
                Ok(d) => {
                    println!("   📜 [VISA] {} declaration(s) from {source}", d.list.len());
                    d
                }
                Err(e) => {
                    // config_invalid: said loudly, and the compiled-in copy is
                    // what is believed — never a half-read file.
                    apk_plugin_runner::elog!(error, "   🛑 [VISA] config_invalid — {e}; using the compiled-in declarations");
                    compiled_in()
                }
            }
        }
        None => compiled_in(),
    };
    let decls = Arc::new(decls);
    *cache = Some((found, decls.clone()));
    decls
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = r#"{"schemaVersion":1,"declarations":{
        "TCPIP::44.44.44.222::gpib7,10::INSTR":{"model":"3235","tag":"BENCH-MATRIX-1",
            "declared_by":"Owner","declared_at":"2026-11-05","note":"the switcher"},
        "ttyUSB0":{"tag":"BENCH-DMM-1","declared_by":"Owner","declared_at":"2026-11-05"},
        "ttyUSB9":{"declared_by":"Owner","declared_at":"2026-11-05"}
    }}"#;

    #[test]
    fn the_owner_s_declaration_is_found_by_either_board_spelling() {
        let d = Declarations::parse(FILE, "t").unwrap();
        assert_eq!(d.list.len(), 2, "an entry with neither model nor tag is refused");
        for r in ["TCPIP::44.44.44.222::gpib7,10::INSTR", "TCPIP0::44.44.44.222::gpib7,10::INSTR",
                  "tcpip0::44.44.44.222::GPIB7,10::instr"] {
            assert_eq!(d.at_resource(r).and_then(|x| x.model.as_deref()), Some("3235"), "{r}");
        }
        assert!(d.at_resource("TCPIP0::44.44.44.222::gpib7,11::INSTR").is_none());
        assert_eq!(d.modelled_resources().count(), 1, "the tag-only meter is not published blind");
    }

    #[test]
    fn a_tty_declaration_is_a_tag_and_the_most_specific_locator_wins() {
        let d = Declarations::parse(FILE, "t").unwrap();
        let meter = Locators { tty: "/dev/ttyUSB0".into(), resource: "ASRL/dev/ttyUSB0::INSTR".into(), ..Default::default() };
        assert_eq!(d.at(&meter).and_then(|x| x.tag.as_deref()), Some("BENCH-DMM-1"));
        assert_eq!(d.asset_tags(), vec![
            ("TCPIP::44.44.44.222::gpib7,10::INSTR".to_string(), "BENCH-MATRIX-1".to_string()),
            ("ttyUSB0".to_string(), "BENCH-DMM-1".to_string())]);
    }

    #[test]
    fn an_instrument_that_answers_otherwise_is_a_mismatch_and_agreement_is_not() {
        let d = Declarations::parse(FILE, "t").unwrap();
        let sw = d.at_resource("TCPIP0::44.44.44.222::gpib7,10::INSTR").unwrap();
        assert!(sw.mismatch("3235").is_none());
        assert!(sw.mismatch("3235 ").is_none(), "spacing is not a disagreement");
        assert!(sw.mismatch("").is_none(), "silence is not a disagreement");
        let said = sw.mismatch("34401A").expect("another model is");
        assert!(said.contains("3235") && said.contains("34401A") && said.contains("believed"), "{said}");
    }

    #[test]
    fn the_shipped_file_reads_and_declares_gpib_10_the_3235() {
        let d = compiled_in();
        let sw = d.at_resource("TCPIP0::44.44.44.222::gpib7,10::INSTR").expect("the owner's declaration");
        assert_eq!(sw.model.as_deref(), Some("3235"));
        assert_eq!(sw.tag.as_deref(), Some("BENCH-MATRIX-1"));
        let doc = sw.to_json();
        assert_eq!(doc["declared_by"], "Anthony Kuzub");
        assert_eq!(crate::known_devices::get_device_info("3235").0, "Router",
                   "the declared model is a key of knownDevices.json");
    }

    #[test]
    fn a_broken_file_is_an_error_not_an_empty_bench() {
        assert!(Declarations::parse("{", "x").is_err());
        assert!(Declarations::parse("{}", "x").is_err());
    }
}
