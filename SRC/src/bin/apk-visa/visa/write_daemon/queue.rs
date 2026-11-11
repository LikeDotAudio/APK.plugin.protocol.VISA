// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The write queue: arrival order, superseded sets dropped, duplicate pending
//! queries dropped.

// Instrument writes run on their OWN thread, and a superseded one is dropped.
//
// Each write costs a fresh VXI-11 link — portmapper, create, write, destroy,
// over a gateway — and it used to cost a `python3` + pyvisa import on top.
// Running that inline on the event loop meant the whole consumer stalled for
// the duration, so a fader drag emitting eight values queued eight
// exchanges back to back: KOMAND had already reached 535 MHz
// while the instrument was still being told 476. The panel led the hardware
// by seconds and every other subscription waited behind it.
//
// Queued as (topic_prefix, resource, payload) in arrival order. Pushing a
// non-query write DISCARDS any pending non-query write for the same topic,
// because an intermediate point of a drag that has already moved on is a
// value nobody wants the instrument to stop at. Queries are never discarded:
// something is waiting for each reply, and dropping one strands that reader.
pub(super) type WriteJob = (String, String, String);

/// The queue the router fills and the worker drains, with the worker's wake-up.
pub(super) type WriteQueue = std::sync::Arc<(std::sync::Mutex<std::collections::VecDeque<WriteJob>>, std::sync::Condvar)>;

/// Push one job, first dropping what it makes pointless. The caller holds the
/// lock (and notifies the worker after).
pub(super) fn enqueue(
    q: &mut std::collections::VecDeque<WriteJob>,
    topic_prefix: &str,
    resource_name: String,
    payload: String,
) {
    let before = q.len();
    // The SCPI decides query-or-set; the whole payload (with its asker's id,
    // ROAD-3616) decides "identical", so only one asker's repeats fold.
    let asks = |p: &str| apkaudio_visa::settings::settings().wants_reply(&super::envelope::command(p));
    if asks(&payload) {
        // An IDENTICAL query still pending would return an
        // identical answer to the same uncorrelated /Read
        // topic, so running it twice buys nothing and costs
        // another link. This matters because every
        // readback-bearing control queues one query per
        // sample of a drag; without this, closing the loop
        // would reintroduce exactly the backlog that moving
        // writes off the event loop removed. Queries that
        // DIFFER are all kept — each has its own answer.
        q.retain(|(t, _, p)| t != topic_prefix || p != &payload);
    } else {
        // A superseded set: an intermediate point of a drag
        // that has already moved on is not a value anyone
        // wants the instrument to stop at.
        q.retain(|(t, _, p)| t != topic_prefix || asks(p));
    }
    let dropped = before - q.len();
    if dropped > 0 {
        println!("   ⏭️  [VISA MQTT] superseded {dropped} pending on {topic_prefix}");
    }
    q.push_back((topic_prefix.to_string(), resource_name, payload));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_askers_identical_queries_are_two_jobs_one_askers_repeat_is_one() {
        let mut q = std::collections::VecDeque::new();
        let a = r#"{"command": "*IDN?", "correlation_id": "cert-1"}"#;
        let b = r#"{"command": "*IDN?", "correlation_id": "page-1"}"#;
        enqueue(&mut q, "t", "R".into(), a.into());
        enqueue(&mut q, "t", "R".into(), b.into());
        enqueue(&mut q, "t", "R".into(), "*IDN?".into());
        enqueue(&mut q, "t", "R".into(), "*IDN?".into());
        let left: Vec<_> = q.iter().map(|j| j.2.clone()).collect();
        assert_eq!(left, vec![a.to_string(), b.to_string(), "*IDN?".to_string()]);
        // an enveloped set is still a set: a newer one supersedes it
        enqueue(&mut q, "t", "R".into(), r#"{"command": "VOLT 1", "correlation_id": "x"}"#.into());
        enqueue(&mut q, "t", "R".into(), "VOLT 2".into());
        assert_eq!(q.back().unwrap().2, "VOLT 2");
        assert_eq!(q.len(), 4, "the queries stay, the superseded set went");
    }
}
