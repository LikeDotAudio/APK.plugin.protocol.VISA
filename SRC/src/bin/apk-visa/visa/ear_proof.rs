// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! LISTEN-ONLY UNITS ARE PROVEN BY EAR (owner, 2026-11-12).
//!
//! A unit's own reply is proof. A declared listen-only unit (the HP 3235)
//! never replies — `*IDN?` and `SYST:ERR?` time out — so nothing it sends can
//! prove it. What it DOES do, on connect, is click: `OPEN 000-999` throws every
//! relay in the frame. A person standing at the bench hears that. So when the
//! on-connect command is written without error, the unit's document asks
//! (`ear_check`), once per connect, and the answer arrives live on
//! `<device>/EarProof` (never retained). Yes is the trust anchor for that
//! connect: `ear_proven_at`, presence proven, status `proven by ear`, until the
//! next on-connect command (the next pass), which asks again. No leaves it
//! declared, not answering, with `ear_check.answer = "not heard"` and the time.
//!
//! A retained answer is a replay, not a person: ignored. An answer for an
//! earlier ask (`asked_at` not this one's, or `answered_at` before it) is
//! stale: ignored. One answer per ask: the card asks once.
//!
//! WHICH units, and WHAT is asked, come from their sheets (`declared.listen_only`,
//! `declared.on_connect`, `declared.ear_check`) or config.ini's
//! `ear_check_question` — never from a list here.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use serde_json::{json, Value};

/// The live leaf beside a unit's `Write` that carries the person's answer.
pub(crate) const LEAF: &str = "EarProof";
/// The status a unit proven by ear carries until its next connect.
pub(crate) const PROVEN_STATUS: &str = "proven by ear";

/// One unit's ear check, for the connect in hand.
#[derive(Clone, Debug, Default)]
struct Entry {
    /// On-connect commands not yet written this connect: the ask opens when
    /// the last of them is written without error.
    pending: Vec<String>,
    /// Every on-connect command of this connect, as the ask names them.
    commands: Vec<String>,
    question: String,
    /// When the ask opened (unix seconds), once it has.
    asked_at: Option<u64>,
    /// The answer, once given: (heard, when).
    answer: Option<(bool, u64)>,
}

/// By device topic prefix.
static CHECKS: LazyLock<Mutex<HashMap<String, Entry>>> = LazyLock::new(Default::default);

fn with<T>(f: impl FnOnce(&mut HashMap<String, Entry>) -> T) -> T {
    f(&mut CHECKS.lock().unwrap_or_else(|p| p.into_inner()))
}

/// A NEW CONNECT: whatever was asked or proven for this unit before is over.
/// The pass calls this for every declared unit it publishes.
pub(crate) fn forget(prefix: &str) {
    with(|m| m.remove(prefix));
}

/// The pass is about to send `commands` on connect to a listen-only unit:
/// the ask opens once they are all written without error. An empty question
/// (config.ini `ear_check_question =`) asks nothing.
pub(crate) fn expect(prefix: &str, commands: &[String], question: &str) {
    if commands.is_empty() || question.trim().is_empty() {
        forget(prefix);
        return;
    }
    with(|m| m.insert(prefix.to_string(), Entry {
        pending: commands.to_vec(),
        commands: commands.to_vec(),
        question: question.trim().to_string(),
        ..Default::default()
    }));
}

fn ear_check(e: &Entry, asked_at: u64) -> Value {
    let mut v = json!({
        "asked_at": asked_at,
        "command": e.commands.join("; "),
        "question": e.question,
        "answer_topic_leaf": LEAF,
    });
    if let Some((heard, at)) = e.answer {
        v["answer"] = json!(if heard { "heard" } else { "not heard" });
        v["answered_at"] = json!(at);
    }
    v
}

/// The write daemon wrote `command` to the unit at `prefix` without error.
/// When it was the last on-connect command of this connect, the ask opens:
/// returns the fields to patch onto the unit's document.
pub(crate) fn written(prefix: &str, command: &str, now: u64) -> Option<Vec<(&'static str, Value)>> {
    with(|m| {
        let e = m.get_mut(prefix)?;
        let at = e.pending.iter().position(|c| c.trim() == command.trim())?;
        e.pending.remove(at);
        if !e.pending.is_empty() || e.asked_at.is_some() {
            return None;
        }
        e.asked_at = Some(now);
        Some(vec![("ear_check", ear_check(e, now)), ("ear_proven_at", Value::Null)])
    })
}

/// What the person said, read off a live `EarProof` payload: `{"heard": true}`
/// (with the `asked_at` it answers, and `answered_at`, when the asker knows
/// them), or a bare yes / no.
#[derive(Debug, PartialEq)]
pub(crate) struct Answer {
    heard: bool,
    asked_at: Option<u64>,
    answered_at: Option<u64>,
}

pub(crate) fn parse(payload: &[u8]) -> Option<Answer> {
    let text = String::from_utf8_lossy(payload).trim().to_string();
    let bare = |s: &str| match s.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "heard" => Some(true),
        "0" | "false" | "no" | "not heard" => Some(false),
        _ => None,
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(o)) => Some(Answer {
            heard: match o.get("heard")? {
                Value::Bool(b) => *b,
                Value::String(s) => bare(s)?,
                Value::Number(n) => n.as_u64()? != 0,
                _ => return None,
            },
            asked_at: o.get("asked_at").and_then(Value::as_u64),
            answered_at: o.get("answered_at").and_then(Value::as_u64),
        }),
        Ok(Value::Bool(b)) => Some(Answer { heard: b, asked_at: None, answered_at: None }),
        _ => bare(&text).map(|heard| Answer { heard, asked_at: None, answered_at: None }),
    }
}

/// Take the person's answer for the unit at `prefix`. `Ok` = the fields to
/// patch onto its document; `Err` = why it was ignored (said in the log).
pub(crate) fn answer(prefix: &str, payload: &[u8], retained: bool, now: u64)
    -> Result<Vec<(&'static str, Value)>, String>
{
    if retained {
        return Err("a retained answer is a replay, not a person — ignored".into());
    }
    let a = parse(payload).ok_or_else(|| format!("not an answer: {}", String::from_utf8_lossy(payload)))?;
    with(|m| {
        let e = m.get_mut(prefix).ok_or("no ear check open for this unit")?;
        let asked_at = e.asked_at.ok_or("the on-connect command has not been written yet — nothing asked")?;
        if e.answer.is_some() {
            return Err("already answered for this connect — the card asks once".into());
        }
        if a.asked_at.is_some_and(|t| t != asked_at) || a.answered_at.is_some_and(|t| t < asked_at) {
            return Err(format!("stale: answers an earlier ask (this one was asked at {asked_at})"));
        }
        e.answer = Some((a.heard, now));
        let mut fields = vec![("ear_check", ear_check(e, asked_at))];
        if a.heard {
            fields.extend(proven_fields(e, now));
        } else {
            fields.push(("ear_proven_at", Value::Null));
        }
        Ok(fields)
    })
}

fn evidence(e: &Entry) -> String {
    format!("proven by ear — a person heard every relay click on `{}`", e.commands.join("; "))
}

/// Yes: the person's ear is this connect's proof.
fn proven_fields(e: &Entry, now: u64) -> Vec<(&'static str, Value)> {
    vec![
        ("ear_proven_at", json!(now)),
        ("status", json!(PROVEN_STATUS)),
        ("connected", json!("1")),
        ("reachable", json!("1")),
        ("evidence", json!(evidence(e))),
        (apkaudio_bench::device_doc::VERIFIED_AT, json!(now.to_string())),
    ]
}

/// When was the unit at `prefix` proven by ear this connect, if it was?
pub(crate) fn proven_at(prefix: &str) -> Option<u64> {
    with(|m| m.get(prefix).and_then(|e| e.answer).and_then(|(heard, at)| heard.then_some(at)))
}

/// The heartbeat re-states a listen-only unit's presence: a unit proven by ear
/// this connect keeps saying so (`status`, `evidence`) instead of `declared`.
pub(crate) fn overlay(prefix: &str, fields: &mut [(&str, Value)]) {
    let Some(e) = with(|m| m.get(prefix).filter(|e| matches!(e.answer, Some((true, _)))).cloned()) else {
        return;
    };
    for (k, v) in fields.iter_mut() {
        match *k {
            "status" => *v = json!(PROVEN_STATUS),
            "evidence" => *v = json!(evidence(&e)),
            _ => {}
        }
    }
}

/// `…/Device/+/+/+/EarProof`, beside the `Write` wildcard.
pub(crate) fn wildcard() -> String {
    let w = apkaudio_visa::bus_topics::write_wildcard();
    format!("{}/{LEAF}", w.strip_suffix("/Write").unwrap_or(&w))
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPEN: &str = "OPEN 000-999";

    fn connect(prefix: &str) {
        forget(prefix);
        expect(prefix, &[OPEN.to_string()], "Did you hear all the relays click open and close?");
    }

    fn field<'a>(f: &'a [(&str, Value)], k: &str) -> Option<&'a Value> {
        f.iter().find(|(key, _)| *key == k).map(|(_, v)| v)
    }

    #[test]
    fn the_ask_opens_only_when_the_on_connect_command_is_written() {
        let p = "t/ear/ask";
        connect(p);
        assert!(written(p, "CLOSE 000-999", 10).is_none(), "not an on-connect command");
        let f = written(p, OPEN, 100).expect("the ask opens");
        let check = field(&f, "ear_check").unwrap();
        assert_eq!(check["asked_at"], 100);
        assert_eq!(check["command"], OPEN);
        assert_eq!(check["question"], "Did you hear all the relays click open and close?");
        assert!(check.get("answer").is_none());
        assert!(written(p, OPEN, 101).is_none(), "a later Open_All from a panel does not re-ask");
        assert_eq!(proven_at(p), None);
    }

    #[test]
    fn nothing_is_asked_before_the_write_or_with_no_question() {
        let p = "t/ear/early";
        connect(p);
        assert!(answer(p, br#"{"heard":true}"#, false, 5).is_err(), "nothing asked yet");
        expect(p, &[OPEN.to_string()], "  ");
        assert!(written(p, OPEN, 6).is_none(), "an empty question asks nothing");
    }

    #[test]
    fn yes_proves_the_unit_until_the_next_connect() {
        let p = "t/ear/yes";
        connect(p);
        written(p, OPEN, 100).unwrap();
        let f = answer(p, br#"{"heard":true,"asked_at":100,"answered_at":130}"#, false, 130).expect("taken");
        assert_eq!(field(&f, "ear_proven_at"), Some(&json!(130)));
        assert_eq!(field(&f, "status"), Some(&json!(PROVEN_STATUS)));
        assert_eq!(field(&f, "connected"), Some(&json!("1")));
        assert_eq!(field(&f, "verified_at"), Some(&json!("130")));
        assert_eq!(field(&f, "ear_check").unwrap()["answer"], "heard");
        assert_eq!(proven_at(p), Some(130));
        // The heartbeat keeps saying so.
        let mut hb = vec![("status", json!("declared")), ("evidence", json!("always on")), ("connected", json!("1"))];
        overlay(p, &mut hb);
        assert_eq!(hb[0].1, json!(PROVEN_STATUS));
        assert!(hb[1].1.as_str().unwrap().contains("heard every relay click"));
        assert!(answer(p, br#"{"heard":false}"#, false, 140).is_err(), "asked once, answered once");
        // The next connect asks again; the proof is over.
        connect(p);
        assert_eq!(proven_at(p), None);
        let mut hb = vec![("status", json!("declared"))];
        overlay(p, &mut hb);
        assert_eq!(hb[0].1, json!("declared"));
    }

    #[test]
    fn no_leaves_it_declared_with_the_time() {
        let p = "t/ear/no";
        connect(p);
        written(p, OPEN, 100).unwrap();
        let f = answer(p, b"no", false, 120).expect("taken");
        let check = field(&f, "ear_check").unwrap();
        assert_eq!((check["answer"].as_str(), check["answered_at"].as_u64()), (Some("not heard"), Some(120)));
        assert!(field(&f, "status").is_none(), "presence untouched: still declared, not answering");
        assert_eq!(field(&f, "ear_proven_at"), Some(&Value::Null));
        assert_eq!(proven_at(p), None);
    }

    #[test]
    fn a_retained_or_stale_answer_is_ignored() {
        let p = "t/ear/stale";
        connect(p);
        written(p, OPEN, 200).unwrap();
        assert!(answer(p, br#"{"heard":true}"#, true, 201).unwrap_err().contains("retained"));
        assert!(answer(p, br#"{"heard":true,"asked_at":100}"#, false, 201).unwrap_err().contains("stale"));
        assert!(answer(p, br#"{"heard":true,"answered_at":150}"#, false, 201).unwrap_err().contains("stale"));
        assert!(answer(p, b"maybe", false, 201).is_err());
        assert_eq!(proven_at(p), None, "none of those was a person, now");
        assert!(answer(p, br#"{"heard":"yes","asked_at":200}"#, false, 202).is_ok());
        assert_eq!(proven_at(p), Some(202));
    }

    #[test]
    fn the_answer_topic_sits_beside_write() {
        assert_eq!(wildcard(), "APK.audio/System/Protocols/visa/Device/+/+/+/EarProof");
        assert_eq!(parse(b"true"), Some(Answer { heard: true, asked_at: None, answered_at: None }));
        assert_eq!(parse(br#"{"heard":0}"#).map(|a| a.heard), Some(false));
    }
}
