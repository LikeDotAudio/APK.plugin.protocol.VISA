// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! After a Write fails: what the instrument was asked, what it said, and
//! whether it was cleared.

/// What the instrument was asked after a Write failed, and what it said.
pub(super) struct Diagnosis {
    /// One human sentence, appended to the error on `/Reply`.
    pub(super) reason: String,
    /// The drained error queue, or why it could not be read.
    pub(super) queue: Result<Vec<String>, String>,
    /// Failures in a row on this resource, this one included.
    pub(super) in_row: u32,
    /// Whether `clear_command` was sent (and accepted) after the drain.
    pub(super) cleared: bool,
}

impl Diagnosis {
    /// The extra fields `/Reply` carries beside `error`.
    pub(super) fn fields(&self) -> Vec<(&'static str, serde_json::Value)> {
        let mut out = vec![("failures_in_row", self.in_row.into()), ("cleared", self.cleared.into())];
        match &self.queue {
            Ok(q) => out.push(("instrument_errors", serde_json::json!(q))),
            Err(why) => out.push(("error_queue_unread", why.as_str().into())),
        }
        out
    }
}

/// After a failed Write: drain the error queue, and when `in_row` has reached
/// `failures_before_clear`, send `clear_command`.
///
/// The three answers mean three different things, and the reason says which:
/// - the queue holds entries — the instrument is alive and REFUSED this
///   command; the entries are why (`-113,"Undefined header"`);
/// - the queue is empty — alive, answered the error query, said nothing
///   about this one (slow measurement, a query that needs another mode);
/// - the error query timed out too — the instrument, or its link, is not
///   answering anything. The clear is still tried: it is the only thing left.
///
/// The error query itself failing is not diagnosed again (no drain of a drain).
/// The count in a row is NOT in `reason`: it rides as `failures_in_row`, so a
/// page tallying errors by message keeps one row per cause, not one per count.
pub(super) fn diagnose_failure(resource: &str, command: &str, in_row: u32, s: &apkaudio_visa::settings::Settings) -> Diagnosis {
    let asking_errors = command.trim().eq_ignore_ascii_case(s.error_query.trim());
    let queue = if asking_errors {
        Err("the failed command was the error query".to_string())
    } else {
        apkaudio_visa::instrument::read_error_queue(resource, s)
    };
    let mut reason = match &queue {
        Ok(q) if !q.is_empty() => format!("instrument says: {}", q.join(" | ")),
        Ok(_) => "error queue empty — the instrument is answering, just not this".to_string(),
        Err(why) => format!("{} did not answer either ({why}) — the instrument is not answering", s.error_query),
    };
    let mut cleared = false;
    if s.failures_before_clear > 0 && in_row >= s.failures_before_clear {
        apkaudio_visa::trace::step("clear_command", || serde_json::json!({"command": s.clear_command, "failures_in_row": in_row,
            "why": format!("{in_row} failures in a row reached failures_before_clear ({})", s.failures_before_clear)}));
        match apkaudio_visa::instrument::write_bytes_within(resource, &s.clear_command, s.error_query_timeout, s) {
            Ok(_) => {
                cleared = true;
                reason.push_str(&format!(" · sent {}", s.clear_command));
            }
            Err(why) => reason.push_str(&format!(" · {} failed too ({why})", s.clear_command)),
        }
    }
    Diagnosis { reason, queue, in_row, cleared }
}
