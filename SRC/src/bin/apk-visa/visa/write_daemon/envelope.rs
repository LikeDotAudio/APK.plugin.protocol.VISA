// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! WHO ASKED (ROAD-3616): a `/Write` may carry its asker's id, and its `/Reply`
//! carries it back.
//!
//! A `/Write` payload is the SCPI itself, and the `/Reply` names only the
//! `command`. So two askers sending the same query on one unit (a GUI
//! certificate's `*IDN?` beside a page Loop's) each took the first `/Reply`
//! whose command was theirs, and one of them got the other's answer or its
//! timeout. Now an asker that wants its own answer writes
//!
//!   {"command": "*IDN?", "correlation_id": "gui-certificate-41-7"}
//!
//! (the field name is the one `apkaudio-visa`'s dormant `logic_mqtt_listen`
//! already reads), only the command goes to the unit, and the `/Reply` says
//! `"correlation_id": "gui-certificate-41-7"` beside `command`. A bare SCPI
//! payload is what it always was: no SCPI command starts with `{`.
//!
//! The queue keeps the envelope whole, so its de-duplication of a
//! byte-identical pending query is per asker: two askers' `*IDN?` are two
//! jobs, two answers.

/// (the SCPI to send, the asker's id) of one `/Write` payload.
pub(super) fn split(payload: &str) -> (String, Option<String>) {
    let trimmed = payload.trim_start();
    if trimmed.starts_with('{') {
        if let Ok(serde_json::Value::Object(doc)) = serde_json::from_str::<serde_json::Value>(trimmed) {
            if let Some(command) = doc.get("command").and_then(serde_json::Value::as_str) {
                let id = match doc.get("correlation_id") {
                    Some(serde_json::Value::String(s)) if !s.is_empty() => Some(s.clone()),
                    Some(v @ serde_json::Value::Number(_)) => Some(v.to_string()),
                    _ => None,
                };
                return (command.trim().to_string(), id);
            }
        }
    }
    (payload.to_string(), None)
}

/// The SCPI of one `/Write` payload.
pub(super) fn command(payload: &str) -> String {
    split(payload).0
}

/// DEBUG (owner, 2026-11-11, "🐞 Retry with debug"): does this `/Write` ask for
/// its exchange to be traced, step by step (`apkaudio_visa::trace`)? Only an
/// envelope with an asker's id and `"trace": true` — the steps are said under
/// that id, so a trace nobody can match is never published. A bare SCPI
/// payload never is.
pub(super) fn traced(payload: &str) -> Option<String> {
    let trimmed = payload.trim_start();
    if !trimmed.starts_with('{') {
        return None;
    }
    let doc: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    if doc.get("trace").and_then(serde_json::Value::as_bool) != Some(true) {
        return None;
    }
    split(payload).1
}

/// The topic one traced job's steps are said on: `<device>/Trace/<asker id>`,
/// the id cut to what a topic level may hold (no `/`, `+`, `#`).
pub(super) fn trace_topic(topic_prefix: &str, id: &str) -> String {
    let level: String = id.chars().map(|c| if matches!(c, '/' | '+' | '#') || c.is_control() { '_' } else { c }).collect();
    format!("{topic_prefix}/{TRACE_LEAF}/{level}")
}

/// The leaf a device's traced exchanges are said under (beside `Reply`).
pub(super) const TRACE_LEAF: &str = "Trace";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_command_is_itself_with_no_asker() {
        assert_eq!(split("*IDN?"), ("*IDN?".to_string(), None));
        assert_eq!(split(":DISP:TEXT \"{x}\""), (":DISP:TEXT \"{x}\"".to_string(), None));
    }

    #[test]
    fn an_envelope_gives_the_command_and_its_asker() {
        assert_eq!(split(r#"{"command": " *IDN? ", "correlation_id": "cert-1"}"#),
                   ("*IDN?".to_string(), Some("cert-1".to_string())));
        assert_eq!(split(r#"{"command": "*IDN?", "correlation_id": 7}"#).1.as_deref(), Some("7"));
        assert_eq!(split(r#"{"command": "*IDN?"}"#), ("*IDN?".to_string(), None));
    }

    #[test]
    fn only_an_envelope_with_an_id_and_trace_true_is_traced() {
        assert_eq!(traced(r#"{"command": "*IDN?", "correlation_id": "retry-1", "trace": true}"#).as_deref(), Some("retry-1"));
        assert_eq!(traced(r#"{"command": "*IDN?", "correlation_id": "retry-1"}"#), None, "never on by default");
        assert_eq!(traced(r#"{"command": "*IDN?", "correlation_id": "retry-1", "trace": "yes"}"#), None);
        assert_eq!(traced(r#"{"command": "*IDN?", "trace": true}"#), None, "no id, nobody to say it to");
        assert_eq!(traced("*IDN?"), None);
        assert_eq!(split(r#"{"command": "OPEN 000-999", "correlation_id": "r", "trace": true}"#).0, "OPEN 000-999");
        assert_eq!(trace_topic("p/Dev7", "a/b+#c"), "p/Dev7/Trace/a_b__c");
    }

    #[test]
    fn a_brace_that_is_not_an_envelope_is_sent_as_it_came() {
        assert_eq!(split("{not json"), ("{not json".to_string(), None));
        assert_eq!(split(r#"{"cmd": "*IDN?"}"#).0, r#"{"cmd": "*IDN?"}"#);
    }
}
