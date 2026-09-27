// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The ladder cache — the last-known-good rung per adapter.

use std::fs;
use std::path::PathBuf;

use super::usb::usb_identity_for;
use super::{pinned_settings, LineSettings};

/// Where the last-known-good rung per adapter is remembered.
///
/// Runtime state, so it lives in the user cache and not in the repository: it
/// is machine-specific, it changes every scan, and thirteen agent sessions
/// share this checkout. A file here cannot collide with a commit.
pub(super) fn cache_path() -> PathBuf {
    let base = std::env::var("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into())).join(".cache")
        });
    base.join("apkaudio").join("serial_ladder.json")
}

pub(super) fn load_cache() -> std::collections::HashMap<String, LineSettings> {
    fs::read_to_string(cache_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub(super) fn save_cache(cache: &std::collections::HashMap<String, LineSettings>) {
    let path = cache_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(cache) {
        let _ = fs::write(path, text);
    }
}

/// The line settings a previous scan proved work for the instrument on `path`.
///
/// Exists so `open_resource` does not have to re-run the ladder every time
/// somebody sends a command. Discovery negotiates once and writes it down; the
/// connect path reads it back.
///
/// Declared settings ([`pinned_settings`]) outrank the cache: the operator's
/// word is not something a scan gets to overrule.
pub fn cached_settings_for_path(path: &str) -> Option<LineSettings> {
    let name = path.trim_start_matches("/dev/");
    let usb = usb_identity_for(name);
    if let Some(p) = pinned_settings(name, usb.as_ref()) {
        return Some(p);
    }
    let key = usb?.cache_key()?;
    load_cache().get(&key).copied()
}
