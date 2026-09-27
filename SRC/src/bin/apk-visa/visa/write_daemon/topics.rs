// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The three trigger topics the write daemon listens on beside `…/Write`.

pub(super) const RESCAN_TOPIC: &str = "APK.audio/System/Protocols/visa/Device/Rescan";
/// Wipes every retained discovered-device topic. The Discovered tab's CLEAR
/// button publishes here.
pub(super) const CLEAR_TOPIC: &str = "APK.audio/System/Protocols/visa/Device/Clear";
/// Ask ONE serial instrument again, now. Payload: its resource
/// (`ASRL/dev/ttyUSB0::INSTR`). The Discovery Engine's per-row Refresh
/// publishes here. NOT a Rescan: a rescan is a clean slate, so every
/// instrument read stale until the pass ended, and four meters sat Offline
/// for over a minute per click.
pub(super) const REFRESH_TOPIC: &str = "APK.audio/System/Protocols/visa/Device/Refresh";
