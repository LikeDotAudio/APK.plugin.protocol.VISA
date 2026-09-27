// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The VISA instrument scan: one background task that owns the whole discovery
//! pass, from the retained warm start through the subnet sweep to the declared
//! instruments a probe can never find.
//!
//! Was the orchestrator's `services/visa_scan.rs` (split out of its `main.rs`
//! by WP-18 / PLAN-45.02); lives in `apk-visa` since PLAN-3316.01 step 6.6.
//!
//! Does NOT own the Discovered tab's panel builder: the orchestrator's
//! `services::discovered_panels` does, and rebuilds on every live announcement
//! this loop makes on `…/visa/Scan/State` — `scanning` at the top of a pass and
//! again after the warm start, `idle` once the pass has settled its rows. The
//! bus is the only thing between the two processes.
//!
//! `root` below is the INSTRUMENT LIBRARY (the declared sheets), not a
//! repository root: this process reads nothing else from disk.
//!
//! One job per file: `spawn` (the presence tracker and the task), `agent` (the
//! task body), `boot/` (client, shared handles and daemons, retained
//! adoption), `pass/` (one stage of a pass per file) and `wait` (between
//! passes). This file only declares them and re-exports what `main.rs` and
//! the heartbeat use.

mod agent;
mod boot;
mod pass;
mod spawn;
mod wait;

pub(crate) use pass::{declared_fields, declared_presence, DeclaredPresence};
pub(crate) use spawn::spawn;
