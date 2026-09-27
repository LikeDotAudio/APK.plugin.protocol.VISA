// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! One scan pass, one stage per file.

mod clean_slate;
mod declared_presence;

pub(crate) use clean_slate::distrust_all;
pub(crate) use declared_presence::{declared_fields, declared_presence, DeclaredPresence};
