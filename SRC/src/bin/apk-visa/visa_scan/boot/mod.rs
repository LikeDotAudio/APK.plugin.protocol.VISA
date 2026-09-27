// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The scan task's boot, in the order `agent::run` calls it: the bus client,
//! the shared handles and the two daemons, then the retained adoption.

pub(super) mod adopt;
pub(super) mod client;
pub(super) mod services;
