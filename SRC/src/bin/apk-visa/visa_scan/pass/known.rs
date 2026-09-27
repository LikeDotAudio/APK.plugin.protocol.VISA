// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Where the instruments were last time — read before anything is wiped.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// WHERE THE INSTRUMENTS WERE LAST TIME — read before anything is wiped.
///
/// On the first pass these are the addresses harvested off the retained
/// tree at boot; on a rescan they are what the previous pass found. Both
/// answer the same question, which is the only question worth asking
/// before a subnet sweep: has anything actually moved?
///
/// Taken here, at the top of the pass, before this pass swaps the map.
/// They are HINTS of where to look first and nothing more: each must
/// answer `*IDN?` again before anything is published from it.
pub(super) fn known_resources(topic_to_resource: &Arc<Mutex<HashMap<String, String>>>) -> Vec<String> {
    let map = topic_to_resource.lock().unwrap();
    let mut seen = std::collections::HashSet::new();
    map.values()
        .filter(|r| !r.trim().is_empty())
        .filter(|r| seen.insert((*r).clone()))
        .cloned()
        .collect()
}
