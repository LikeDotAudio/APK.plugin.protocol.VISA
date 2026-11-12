// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The three trigger topics the write daemon listens on beside `…/Write`,
//! built by the contract (`apkaudio_visa::bus_topics`), plus the list of what
//! the daemon subscribes to.

pub(super) use apkaudio_visa::bus_topics::rescan as rescan_topic;
/// Wipes every retained discovered-device topic. The Discovered tab's CLEAR
/// button publishes here.
pub(super) use apkaudio_visa::bus_topics::clear as clear_topic;
/// Ask ONE serial instrument again, now. Payload: its resource
/// (`ASRL/dev/ttyUSB0::INSTR`). The Discovery Engine's per-row Refresh
/// publishes here. NOT a Rescan: a rescan is a clean slate, so every
/// instrument read stale until the pass ended, and four meters sat Offline
/// for over a minute per click.
pub(super) use apkaudio_visa::bus_topics::refresh as refresh_topic;

/// Everything the daemon subscribes to, asked again on every ConnAck: a clean
/// session does not keep a subscription across a reconnect.
///
/// The fifth is THE HOUR's retained document (`apkaudio_visa::the_hour`):
/// `boom`/`reconnecting` hold every write and run the shut-down and reconnect.
///
/// The sixth is the person's answer to a listen-only unit's ear check
/// (`visa::ear_proof`): `…/+/+/+/EarProof`, live only.
pub(super) fn subscriptions() -> [String; 6] {
    [apkaudio_visa::bus_topics::write_wildcard(), rescan_topic(), clear_topic(), refresh_topic(),
     apkaudio_visa::the_hour::TOPIC.to_string(), crate::visa::ear_proof::wildcard()]
}
