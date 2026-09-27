// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The liveness heartbeat: the task, its pacing, and its verdict on one answer.

mod daemon;
mod pacing;
mod verdict;

pub(crate) use daemon::spawn_visa_heartbeat;
