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
    let mut envelope = serde_json::json!({ "command": command, "resource": resource });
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
    let _ = client.publish(format!("{topic_prefix}/{leaf}"), rumqttc::QoS::AtLeastOnce, false,
                           envelope.to_string().into_bytes());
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
}
