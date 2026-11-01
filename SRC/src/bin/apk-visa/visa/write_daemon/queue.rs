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
    let asks = |p: &str| apkaudio_visa::settings::settings().wants_reply(p);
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
