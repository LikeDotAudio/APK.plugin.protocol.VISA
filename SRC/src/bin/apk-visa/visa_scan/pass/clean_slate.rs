// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! A sweep is a clean slate of trust: every document this process holds loses
//! its presence before the sweep, and earns it back only by answering.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Withdraw trust from every document in `prefixes` this process holds,
/// handing each changed payload to `publish`. Returns how many changed.
pub(super) fn distrust_all(prefixes: &[String], mut publish: impl FnMut(&str, String)) -> usize {
    let mut changed = 0;
    for prefix in prefixes {
        // Always on by its sheet (the 3235 router): a sweep never demotes it.
        if apkaudio_bench::device_doc::get(prefix).is_some_and(|d| crate::visa::doc_is_always_on(&d)) {
            continue;
        }
        if let Some(payload) = apkaudio_bench::device_doc::distrust(prefix) {
            publish(prefix, payload);
            changed += 1;
        }
    }
    changed
}

/// A SWEEP IS A CLEAN SLATE OF TRUST. On a pass a live Rescan asked
/// for (and the boot pass), every document published before loses its
/// presence NOW — connected 0, reachable 0, status `stale`, its
/// `verified_at` untouched — and gets it back only by answering `*IDN?`
/// as itself during this sweep. The remembered resources are
/// still tried first: as hints of where to look, never as evidence.
///
/// Nothing is wiped here any more. A document the sweep does not
/// republish is wiped when the sweep ends (see `settle`), so
/// devices that moved category or disappeared still do not linger —
/// they are just not deleted before anyone knows whether they are there.
pub(super) fn demote_before_sweep(
    mqtt_client: &rumqttc::Client,
    topic_to_resource: &Arc<Mutex<HashMap<String, String>>>,
    clean_slate: bool,
) {
    let old_prefixes: Vec<String> =
        topic_to_resource.lock().unwrap().keys().cloned().collect();
    if clean_slate {
        let demoted = distrust_all(&old_prefixes, |prefix, payload| {
            crate::visa::send_state(mqtt_client, prefix.to_string(), true, payload.into_bytes());
        });
        if demoted > 0 {
            println!("   ⏳ [VISA AGENT] sweep is a clean slate — {demoted} device(s) stale until they answer as themselves");
        }
    }
    // The Discovery documents do NOT go with them (PLAN-3318.01). They
    // used to be retracted here and rewritten by the sweep — a
    // clear-and-rewrite of every instrument every five minutes, which
    // the capture recorded as history. They are presence now: an
    // instrument that has been unplugged goes offline on the tracker's
    // clock, and one still there writes nothing.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rescan_leaves_nothing_trusted_until_it_answers_again() {
        use apkaudio_bench::device_doc::{from_pairs, parse, put, text};
        let a = "test/sweep/Generator/33210A/Dev0".to_string();
        let b = "test/sweep/DMM/34401A/Dev0".to_string();
        put(&a, from_pairs([("model", "33210A".into()), ("connected", "1".into()),
                            ("reachable", "1".into()), ("verified_at", "1000".into())]));
        put(&b, from_pairs([("model", "34401A".into()), ("connected", "1".into()),
                            ("reachable", "1".into()), ("verified_at", "2000".into())]));
        let mut published = Vec::new();
        let n = distrust_all(&[a.clone(), b.clone(), "test/sweep/never".into()],
                             |p, payload| published.push((p.to_string(), payload)));
        assert_eq!(n, 2);
        for (prefix, payload) in &published {
            let doc = parse(payload.as_bytes()).unwrap();
            assert_eq!(text(&doc, "connected"), "0", "{prefix}");
            assert_eq!(text(&doc, "reachable"), "0", "{prefix}");
            assert_eq!(text(&doc, "status"), "stale", "{prefix}");
        }
        let doc_a = parse(published[0].1.as_bytes()).unwrap();
        assert_eq!(text(&doc_a, "verified_at"), "1000", "the last proof's age stays visible");
    }
}
