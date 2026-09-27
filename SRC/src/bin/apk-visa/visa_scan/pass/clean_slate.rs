// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! A sweep is a clean slate of trust: every document this process holds loses
//! its presence before the sweep, and earns it back only by answering.

/// Withdraw trust from every document in `prefixes` this process holds,
/// handing each changed payload to `publish`. Returns how many changed.
pub(crate) fn distrust_all(prefixes: &[String], mut publish: impl FnMut(&str, String)) -> usize {
    let mut changed = 0;
    for prefix in prefixes {
        if let Some(payload) = apkaudio_bench::device_doc::distrust(prefix) {
            publish(prefix, payload);
            changed += 1;
        }
    }
    changed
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
