// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
/**
 * Header: mod.rs
 * Purpose: Every PyVISA session this crate opens, and the only place one is opened.
 * Description: Each call is a whole session — open, ask, close. Nothing here holds
 *              a handle between calls, which is what lets the heartbeat and the
 *              MQTT command path touch the same instrument without arbitrating a
 *              shared one.
 *
 * A session costs a ResourceManager, a connect and a close, so what a recurring
 * poll ASKS matters more than how often it runs. See `execute_status_and_errors`
 * for why the recurring question is `*STB?` and not `*IDN?`.
 *
 * WHAT IS BEHIND THE `python` FEATURE HERE, AND WHAT IS NOT.
 *
 * The three functions that open a session are, because they cannot exist
 * without pyo3. Reading an error-queue reply is NOT: `error_code` and
 * `render_error_queue` are plain Rust over `&str`, and `crate::self_test` --
 * which is never gated -- asks `render_error_queue` what an empty queue looks
 * like. While this whole module sat behind the feature, that call made the
 * crate fail to compile in its own default configuration, and the break was
 * invisible from the `Core` workspace because that workspace turns the feature
 * on and unifies it across the graph. PLAN-645.01.
 */

#[cfg(feature = "python")]
use pyo3::prelude::*;
#[cfg(feature = "python")]
use pyo3::types::PyDict;

/// How many entries one check-in pops off an instrument's error queue.
///
/// The queue is a FIFO and there is no "give me all of it" query, so draining is
/// a loop — and a loop against a device generating errors as fast as they are
/// read is a heartbeat that never returns. Thirty-two is past any real backlog
/// and still bounded.
#[cfg(any(feature = "python", test))]
const MAX_ERROR_DRAIN: usize = 32;

#[cfg(feature = "python")]
// Inline comment: Logic for execute_write
pub fn execute_write(py: Python<'_>, resource_name: &str, command: &str) -> PyResult<()> {
    let pyvisa = py.import_bound("pyvisa")?;
    let rm = pyvisa.getattr("ResourceManager")?.call1(("@py",)).or_else(|_| pyvisa.getattr("ResourceManager")?.call0())?;
    
    let kwargs = PyDict::new_bound(py);
    kwargs.set_item("open_timeout", 1500)?;
    
    let inst = rm.call_method("open_resource", (resource_name,), Some(&kwargs))?;
    inst.setattr("timeout", 1500)?;
    inst.call_method1("write", (command,))?;
    inst.call_method0("close")?;
    Ok(())
}

#[cfg(feature = "python")]
// Inline comment: Logic for execute_query
pub fn execute_query(py: Python<'_>, resource_name: &str, command: &str) -> PyResult<String> {
    let pyvisa = py.import_bound("pyvisa")?;
    let rm = pyvisa.getattr("ResourceManager")?.call1(("@py",)).or_else(|_| pyvisa.getattr("ResourceManager")?.call0())?;
    
    let kwargs = PyDict::new_bound(py);
    kwargs.set_item("open_timeout", 1500)?;
    
    let inst = rm.call_method("open_resource", (resource_name,), Some(&kwargs))?;
    inst.setattr("timeout", 1500)?;
    inst.setattr("read_termination", "\n")?;
    inst.setattr("write_termination", "\n")?;
    
    let res: String = inst.call_method1("query", (command,))?.extract()?;
    inst.call_method0("close")?;
    Ok(res)
}

/// The leading integer of a `:SYST:ERR?` reply, when it has one.
///
/// SCPI answers `0,"No error"`, and instruments that sign the code answer
/// `+0,"No error"` — Rust's integer parse accepts the sign, so both read as 0.
/// `None` means the reply was not an error-queue reply at all. Not gated:
/// `instrument::read_error_queue` drains with it after a failed Write.
pub fn error_code(reply: &str) -> Option<i64> {
    reply.trim().split(',').next()?.trim().parse::<i64>().ok()
}

/// One check-in with a running instrument: its status byte, and everything
/// sitting in its error queue.
///
/// `Ok((None, _))` means the session opened but the instrument would not answer
/// `*STB?` — reachable at the socket, not answering as an instrument. The caller
/// decides what that is worth; an `Err` is a session that never opened at all.
///
/// WHY `*STB?` AND NOT `*IDN?`.
///
/// `*IDN?` is the vital question exactly once. It is what turns a bare VISA
/// resource string into a manufacturer, a model and a knowledge-base category,
/// and every topic this crate publishes under is built out of that one answer.
/// Asked a second time it returns the same string, and asked for the two
/// thousandth time by a thirty-second heartbeat it spends a whole VISA session
/// to re-learn a constant. The heartbeat that used to ask it threw the answer
/// away and kept only `is_ok()`.
///
/// `*STB?` costs the same session and answers with live state: the status byte
/// is different at every poll, and an instrument that answers it is exactly as
/// alive as one that answers `*IDN?`. Liveness comes free with the data.
///
/// WHY THE ERROR QUEUE IS READ UNCONDITIONALLY.
///
/// SCPI defines status-byte bit 2 as the error/event queue summary, so gating
/// the drain on it would save one query per poll. It is not gated, because an
/// instrument that does not honour bit 2 would then have its queue drained
/// never and the miss would be silent — the errors would simply not be in the
/// tree. One extra query on an already-open session is the cheaper half of that
/// trade.
///
/// The queue is drained rather than sampled. One query pops ONE entry, so
/// reading it once — which is what this did before — reports the oldest error
/// and leaves the rest to surface one per poll, thirty seconds apart, in an
/// order that no longer matches when anything happened.
#[cfg(feature = "python")]
pub fn execute_status_and_errors(py: Python<'_>, resource_name: &str) -> PyResult<(Option<String>, Vec<String>)> {
    let pyvisa = py.import_bound("pyvisa")?;
    let rm = pyvisa.getattr("ResourceManager")?.call1(("@py",)).or_else(|_| pyvisa.getattr("ResourceManager")?.call0())?;
    
    let kwargs = PyDict::new_bound(py);
    kwargs.set_item("open_timeout", 1500)?;
    
    let inst = rm.call_method("open_resource", (resource_name,), Some(&kwargs))?;
    inst.setattr("timeout", 1500)?;
    inst.setattr("read_termination", "\n")?;
    inst.setattr("write_termination", "\n")?;
    
    let status = inst.call_method1("query", ("*STB?",))
        .and_then(|res| res.extract::<String>())
        .map(|s| s.trim().to_string())
        .ok();
    
    let mut errors = Vec::new();
    for _ in 0..MAX_ERROR_DRAIN {
        let Ok(reply) = inst.call_method1("query", (":SYST:ERR?",)).and_then(|r| r.extract::<String>())
        else {
            break;
        };
        let reply = reply.trim().to_string();
        match error_code(&reply) {
            // Code 0 is the empty queue, and it is the normal way out of here.
            Some(0) => break,
            Some(_) => errors.push(reply),
            // A reply that is not an error-queue reply is kept once as evidence
            // and ends the drain. Looping on something we cannot read is how a
            // bounded drain becomes thirty-two doomed queries per poll.
            None => {
                errors.push(reply);
                break;
            }
        }
    }
    
    inst.call_method0("close")?;
    Ok((status, errors))
}

/// What the `error` topic holds for a drained queue.
///
/// An empty queue renders as SCPI's own all-clear string rather than as an empty
/// payload: these are published RETAINED, and a zero-byte retained publish
/// deletes the retained message instead of saying "healthy". A subscriber that
/// joins between errors must find the good news, not silence.
pub fn render_error_queue(errors: &[String]) -> String {
    if errors.is_empty() {
        "0,\"No error\"".to_string()
    } else {
        errors.join(" | ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reply that ends every drain. Getting this one wrong does not fail
    /// loudly — it loops thirty-two times per device per sweep and reports the
    /// all-clear as an error.
    #[test]
    fn empty_queue_reads_as_code_zero() {
        assert_eq!(error_code("0,\"No error\""), Some(0));
        // Instruments that sign the code. Rust's integer parse takes the sign,
        // which is the whole reason this is a parse and not a `starts_with`.
        assert_eq!(error_code("+0,\"No error\""), Some(0));
    }

    #[test]
    fn real_errors_keep_their_codes() {
        assert_eq!(error_code("-113,\"Undefined header\""), Some(-113));
        assert_eq!(error_code("-222,\"Data out of range\""), Some(-222));
        assert_eq!(error_code("420,\"Query UNTERMINATED\""), Some(420));
    }

    /// Leading and trailing whitespace survives a read_termination that did not
    /// strip cleanly. It must not turn a healthy instrument into an error.
    #[test]
    fn surrounding_whitespace_does_not_change_the_code() {
        assert_eq!(error_code("  0,\"No error\"  \r\n"), Some(0));
        assert_eq!(error_code("\t-113,\"Undefined header\"\n"), Some(-113));
    }

    /// Not an error-queue reply at all. `None` is what ends the drain rather
    /// than spending the full cap on replies nobody can read.
    #[test]
    fn unreadable_replies_report_no_code() {
        assert_eq!(error_code("garbage"), None);
        assert_eq!(error_code(""), None);
        assert_eq!(error_code(","), None);
        assert_eq!(error_code("No error"), None);
    }

    /// THE CASE THAT IS NOT COSMETIC. These are published retained, and a
    /// zero-byte retained publish DELETES the retained message rather than
    /// saying "healthy" — a subscriber joining between errors would find
    /// nothing at all where the all-clear should be.
    #[test]
    fn an_empty_queue_renders_as_the_all_clear_not_as_nothing() {
        let rendered = render_error_queue(&[]);
        assert!(!rendered.is_empty());
        assert_eq!(rendered, "0,\"No error\"");
    }

    #[test]
    fn a_drained_queue_renders_every_entry_in_order() {
        let errors = vec![
            "-113,\"Undefined header\"".to_string(),
            "-222,\"Data out of range\"".to_string(),
        ];
        assert_eq!(
            render_error_queue(&errors),
            "-113,\"Undefined header\" | -222,\"Data out of range\""
        );
    }

    #[test]
    fn the_drain_cap_is_past_any_real_backlog() {
        assert!(MAX_ERROR_DRAIN >= 16);
    }
}
