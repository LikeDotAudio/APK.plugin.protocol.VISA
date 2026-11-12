// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The person's answer on `<device>/EarProof`, taken: the unit's document says
//! what was heard (`visa::ear_proof`), and the scan log says so.

use crate::visa::publish::publish_patch;

pub(super) fn take_answer(client: &rumqttc::Client, prefix: &str, payload: &[u8], retained: bool) {
    match crate::visa::ear_proof::answer(prefix, payload, retained, apkaudio_bench::device_doc::now_secs()) {
        Ok(fields) => {
            let heard = crate::visa::ear_proof::proven_at(prefix).is_some();
            publish_patch(client, prefix, &fields);
            crate::visa::scan_log(client, if heard { "ok" } else { "warn" }, format!(
                "{prefix}: {}", if heard { "proven by ear — a person heard every relay click" }
                                else { "not heard — stays declared, not answering" }));
        }
        Err(why) => println!("   🔇 [VISA MQTT] {prefix}/EarProof ignored — {why}"),
    }
}
