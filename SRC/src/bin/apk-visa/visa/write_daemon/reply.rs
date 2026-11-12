// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The `/Reply` envelope: text, binary block (base64 + format), done, or error.

/// What one exchange produced, for [`publish_reply`].
pub(super) enum Answer<'a> {
    Text(&'a str),
    Block(&'a [u8]),
    Done,
}

/// One exchange's outcome on `<device>/Reply` — the reply, the binary block
/// (base64, with its size and format), `done` for a set, or the error.
pub(super) fn publish_reply(client: &rumqttc::Client, topic_prefix: &str, resource: &str, command: &str,
                 outcome: Result<Answer<'_>, &str>) {
    publish_reply_with(client, topic_prefix, resource, command, outcome, &[]);
}

/// [`publish_reply`], with `extra` fields beside the outcome — a failure's
/// diagnosis (`instrument_errors`, `failures_in_row`, `cleared`).
pub(super) fn publish_reply_with(client: &rumqttc::Client, topic_prefix: &str, resource: &str, command: &str,
                      outcome: Result<Answer<'_>, &str>, extra: &[(&str, serde_json::Value)]) {
    let traced = traced_steps(command, &outcome, extra);
    let mut extra: Vec<(&str, serde_json::Value)> = extra.to_vec();
    if let Some(steps) = traced {
        extra.push(("trace", steps));
    }
    let (topic, bytes) = reply_message(topic_prefix, resource, command, outcome, &extra);
    // A refused publish is counted, not discarded (ROAD-3478).
    apk_plugin_runner::loopback::published(
        client.publish(topic, rumqttc::QoS::AtLeastOnce, false, bytes).is_ok());
}

/// [`publish_reply`] FROM THE READER THREAD — the one driving the client's
/// `Connection`, the only thing that empties its queue of 10.
///
/// A blocking `publish` there is a deadlock, not a wait: on 2026-11-07 the
/// recorder's first round after a restart wrote 13 units with no connected
/// resource in one burst, each bounce's `/Reply` was a blocking send from this
/// thread, the eleventh found the queue full, and the daemon never read the
/// socket again — every `/Write` after that (a 33210A's GUI certificate, every
/// *IDN?) went unanswered until the container was restarted. So: `try_publish`,
/// and a full queue hands the blocking send to a thread of its own. The reply
/// is never dropped — whoever sent the write is waiting for it.
pub(super) fn publish_reply_from_reader(client: &rumqttc::Client, topic_prefix: &str, command: &str, why: &str) {
    // A TRACED write bounced here never reached a worker: its trace is these
    // two steps, said on the `/Reply` itself (nothing else is published).
    let extra: Vec<(&str, serde_json::Value)> = match super::envelope::traced(command) {
        Some(_) => vec![("trace", bounce_trace(topic_prefix, command, why))],
        None => Vec::new(),
    };
    let (topic, bytes) = reply_message(topic_prefix, "", command, Err(why), &extra);
    match client.try_publish(topic.clone(), rumqttc::QoS::AtLeastOnce, false, bytes.clone()) {
        Ok(()) => { apk_plugin_runner::loopback::published(true); }
        Err(_full_or_gone) => {
            let client = client.clone();
            std::thread::spawn(move || {
                apk_plugin_runner::loopback::published(
                    client.publish(topic, rumqttc::QoS::AtLeastOnce, false, bytes).is_ok());
            });
        }
    }
}

/// The whole trace of a job traced on this thread (`apkaudio_visa::trace`),
/// its verdict the last step — when `payload` IS that job. An answer said
/// for another job meanwhile (a held unit's queue) carries nothing.
fn traced_steps(payload: &str, outcome: &Result<Answer<'_>, &str>, extra: &[(&str, serde_json::Value)]) -> Option<serde_json::Value> {
    let label = apkaudio_visa::trace::label()?;
    if super::envelope::split(payload).1.as_deref() != Some(label.as_str()) {
        return None;
    }
    apkaudio_visa::trace::step("verdict", || verdict(outcome, extra));
    Some(serde_json::Value::Array(apkaudio_visa::trace::steps()))
}

/// The last step of a trace: how the job ended, with every field its `/Reply` carries beside.
fn verdict(outcome: &Result<Answer<'_>, &str>, extra: &[(&str, serde_json::Value)]) -> serde_json::Value {
    let mut doc = match outcome {
        Ok(Answer::Text(raw)) => serde_json::json!({"ok": true, "raw": raw}),
        Ok(Answer::Block(bytes)) => serde_json::json!({"ok": true, "block_bytes": bytes.len()}),
        Ok(Answer::Done) => serde_json::json!({"ok": true, "done": true}),
        Err(why) => serde_json::json!({"ok": false, "error": why}),
    };
    for (k, v) in extra {
        if *k != "trace" {
            doc[*k] = v.clone();
        }
    }
    doc
}

/// The trace of a traced write the router answered itself (no connected
/// resource, the hour): where it stopped, and the verdict.
fn bounce_trace(topic_prefix: &str, payload: &str, why: &str) -> serde_json::Value {
    let command = super::envelope::command(payload);
    serde_json::json!([
        {"seq": 1, "t_ms": 0.0, "step": "routed", "device": topic_prefix, "command": command,
         "sent": false, "why": "answered by the router — never queued, never on a link"},
        {"seq": 2, "t_ms": 0.0, "step": "verdict", "ok": false, "error": why},
    ])
}

/// The `/Reply` topic and envelope for one exchange's outcome.
fn reply_message(topic_prefix: &str, resource: &str, command: &str,
                 outcome: Result<Answer<'_>, &str>, extra: &[(&str, serde_json::Value)]) -> (String, Vec<u8>) {
    // WHO ASKED (ROAD-3616): an enveloped write's id comes back beside its command.
    let (command, asker) = super::envelope::split(command);
    let mut envelope = serde_json::json!({ "command": command, "resource": resource });
    if let Some(id) = asker {
        envelope["correlation_id"] = id.into();
    }
    for (k, v) in extra {
        envelope[*k] = v.clone();
    }
    match outcome {
        Ok(Answer::Text(raw)) => { envelope["raw"] = raw.into(); }
        Ok(Answer::Block(bytes)) => {
            let header = apkaudio_visa::instrument::block_len(bytes)
                .map(|total| total - payload_len(bytes)).unwrap_or(0);
            let payload = &bytes[header..];
            envelope["block"] = serde_json::json!({
                "bytes": payload.len(),
                "format": sniff_format(payload),
                "base64": base64(payload),
            });
        }
        Ok(Answer::Done) => { envelope["done"] = true.into(); }
        Err(why) => { envelope["error"] = why.into(); }
    }
    // The leaf is the contract's, the one KOMAND's `visa_reply_wildcard()` hears.
    let leaf = apkaudio_contracts::topics::DEVICE_REPLY_LEAF;
    (format!("{topic_prefix}/{leaf}"), envelope.to_string().into_bytes())
}

/// The payload length a definite-length block's header declares.
fn payload_len(block: &[u8]) -> usize {
    let digits = block.get(1).and_then(|d| (*d as char).to_digit(10)).unwrap_or(0) as usize;
    block.get(2..2 + digits).and_then(|n| std::str::from_utf8(n).ok()?.parse().ok()).unwrap_or(0)
}

/// What a block's bytes are, by their own magic number — so a screen dump can
/// be shown as the picture it is.
fn sniff_format(payload: &[u8]) -> &'static str {
    match payload {
        [b'B', b'M', ..] => "bmp",
        [0x89, b'P', b'N', b'G', ..] => "png",
        [b'I', b'I', 42, 0, ..] | [b'M', b'M', 0, 42, ..] => "tiff",
        [0xFF, 0xD8, ..] => "jpeg",
        [b'G', b'I', b'F', ..] => "gif",
        // The N9340B debug channel's frame (instrument::hoyi_len), whole —
        // its header (function code, frame state, counter) is the meaning.
        [b'H', b'O', b'Y', b'I', ..] => "hoyi",
        _ => "binary",
    }
}

/// Standard base64 with padding. Twenty lines rather than a crate for one call.
fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_names_its_asker_when_the_write_did() {
        let (_t, bytes) = reply_message("p", "R", r#"{"command": "*IDN?", "correlation_id": "cert-9"}"#,
                                        Ok(Answer::Text("ACME,M1,0,1")), &[]);
        let env: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!((env["command"].as_str(), env["correlation_id"].as_str()), (Some("*IDN?"), Some("cert-9")));
        let (_t, bytes) = reply_message("p", "R", "*IDN?", Err("timed out"), &[]);
        let env: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(env["command"].as_str(), Some("*IDN?"));
        assert!(env.get("correlation_id").is_none());
    }

    #[test]
    fn a_traced_job_s_reply_carries_its_trace_and_another_job_s_does_not() {
        let mine = r#"{"command": "*IDN?", "correlation_id": "retry-1", "trace": true}"#;
        let theirs = r#"{"command": "*IDN?", "correlation_id": "page-3"}"#;
        assert!(traced_steps(mine, &Err("x"), &[]).is_none(), "no trace on: nothing");
        let t = apkaudio_visa::trace::start("retry-1", Box::new(|_| {}));
        apkaudio_visa::trace::step("exchange", || serde_json::json!({"command": "*IDN?"}));
        assert!(traced_steps(theirs, &Err("held"), &[]).is_none(), "a held unit's other job");
        let steps = traced_steps(mine, &Err("write error 15"), &[("cleared", true.into())]).unwrap();
        drop(t);
        let steps = steps.as_array().unwrap();
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[1]["step"], "verdict");
        assert_eq!((steps[1]["ok"].as_bool(), steps[1]["error"].as_str()), (Some(false), Some("write error 15")));
        assert_eq!(steps[1]["cleared"], true);
    }

    #[test]
    fn a_bounced_traced_write_says_where_it_stopped() {
        let t = bounce_trace("p/Dev7", r#"{"command": "OPEN 000-999", "correlation_id": "r", "trace": true}"#, "bounced: no resource");
        assert_eq!(t[0]["step"], "routed");
        assert_eq!(t[0]["command"], "OPEN 000-999");
        assert_eq!(t[1]["error"], "bounced: no resource");
    }

    #[test]
    fn base64_matches_the_standard_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn a_block_is_whole_only_when_its_declared_bytes_are_in() {
        use apkaudio_visa::instrument::{block_len, reply_complete};
        assert_eq!(block_len(b"#15hello"), Some(8));
        assert!(reply_complete(b"#15he\nlo"));      // a newline inside is payload
        assert!(!reply_complete(b"#15he\n"));
        assert!(!reply_complete(b"#"));              // header still arriving
        assert!(reply_complete(b"+1.0E+00\n"));
        assert_eq!(payload_len(b"#15hello"), 5);
        assert_eq!(sniff_format(b"BM\x00"), "bmp");
    }

    #[test]
    fn a_hoyi_frame_is_whole_at_its_declared_length_not_its_first_newline() {
        use apkaudio_visa::instrument::{frame_len, hoyi_len, reply_bytes, reply_complete};
        // An N9340B :DEBug:REMote TRACe1 frame: 10 bytes of trace header and
        // 461 x 14-byte points, all of it free to hold 0x0A.
        let data = 10 + 461 * 14;
        let mut frame = b"HOYI".to_vec();
        frame.extend([3, b'0']);
        frame.extend((data as u16).to_le_bytes());
        frame.extend([1, 7, 0, 0, 0]);
        frame.resize(29, 0);
        frame.extend(std::iter::repeat(b'\n').take(data));
        frame.push(b'\n');
        assert_eq!(frame.len(), 6494);
        assert_eq!(hoyi_len(&frame), Some(6494));
        assert_eq!(frame_len(&frame), Some(6494));
        assert!(!reply_complete(&frame[..6000]));      // the newlines inside are data
        assert!(reply_complete(&frame));
        let mut trailing = frame.clone();
        trailing.extend(b"junk\n");
        assert_eq!(reply_bytes(trailing), frame);
        assert!(!reply_complete(b"HOY"));               // magic still arriving
        assert!(!reply_complete(b"HOYI\x03\x30"));      // length still arriving
        assert_eq!(hoyi_len(b"HELLO\n"), None);         // text is text
        assert!(reply_complete(b"HELLO\n"));
        assert_eq!(sniff_format(&frame), "hoyi");
    }
}
