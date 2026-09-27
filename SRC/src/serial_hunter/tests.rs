// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Everything here is hardware-free on purpose.
//!
//! The parts of serial discovery that can be got wrong silently are the parts
//! that do not touch a port: what counts as an identity, what order the ladder
//! walks, and which key a cached rung is filed under. A test that needed a DMM
//! plugged in would not run on CI and would not have caught any of those.

use super::*;

#[test]
fn cached_rung_is_walked_first_and_never_twice() {
    let preferred = LineSettings {
        baud: 2400,
        bits: 7,
        parity: 'E',
        stop_bits: 1,
        flow: Flow::XonXoff,
    };
    let rungs = ladder(Some(preferred), LineState::default());
    assert_eq!(rungs[0], preferred, "cached rung must lead");
    assert_eq!(
        rungs.iter().filter(|r| **r == preferred).count(),
        1,
        "cached rung must not also appear in the body of the ladder"
    );
    // RtsCts is absent because CTS is low in a default LineState — see ladder().
    assert_eq!(rungs.len(), BAUDS.len() * FRAMINGS.len() * (FLOWS.len() - 1));
}

#[test]
fn uncached_ladder_leads_with_the_common_default() {
    let rungs = ladder(None, LineState::default());
    assert_eq!(rungs[0].baud, 9600);
    assert_eq!(rungs[0].bits, 8);
    assert_eq!(rungs[0].parity, 'N');
    assert_eq!(rungs[0].flow, Flow::None);
}

#[test]
fn every_baud_is_tried_at_every_framing_before_the_next_baud() {
    // Joint probability, not nesting convenience: a wrong baud is likelier than
    // a wrong parity, so all of 9600 must be exhausted before 19200 is touched.
    let rungs = ladder(None, LineState::default());
    let first_19200 = rungs.iter().position(|r| r.baud == 19200).unwrap();
    let last_9600 = rungs.iter().rposition(|r| r.baud == 9600).unwrap();
    assert!(last_9600 < first_19200);
}

#[test]
fn every_dialect_query_is_read_only() {
    // The module contract: a serial port may be a console or a UPS. Nothing in
    // the ladder may change instrument state, so no reset, no write, no store.
    const FORBIDDEN: [&str; 6] = ["*RST", "*CLS", "SYST:PRES", ":SOUR", "OUTP", "*SAV"];
    for (query, _, _) in DIALECTS.iter() {
        let upper = query.to_uppercase();
        for bad in FORBIDDEN.iter() {
            assert!(!upper.contains(bad), "dialect {query} mutates instrument state");
        }
    }
}

#[test]
fn hardware_flow_control_is_dropped_when_cts_is_low() {
    // Not an optimisation: write_all on an RTS/CTS port with CTS low blocks
    // forever, so including this rung does not fail the scan, it hangs it.
    let dead = ladder(None, LineState::default());
    assert!(dead.iter().all(|r| r.flow != Flow::RtsCts));

    let live = ladder(None, LineState { cts: true, ..Default::default() });
    assert!(live.iter().any(|r| r.flow == Flow::RtsCts));
}

#[test]
fn rung_timeout_grows_as_the_line_slows() {
    // At 300 baud the query alone occupies most of a fifth of a second; a fixed
    // budget sized for 9600 would time out before the instrument had heard it.
    assert!(rung_timeout(300, 8) > rung_timeout(115200, 8));
    assert!(rung_timeout(115200, 8) >= std::time::Duration::from_millis(140));
    assert!(rung_timeout(300, 8) <= std::time::Duration::from_millis(900));
}

#[test]
fn the_fallback_is_the_bench_default_and_is_reachable_by_the_ladder() {
    assert_eq!(FALLBACK_SETTINGS.label(), "9600 8N1 none");
    // If the fallback were not on the ladder, a port the connect path can open
    // would be one discovery could never have found.
    assert!(ladder(None, LineState::default()).contains(&FALLBACK_SETTINGS));
}
