// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The ladder — which settings are tried, in what order, and how long each waits.
//!
//! Every byte the hunter sends is decided here and in `rung.rs`.

use std::time::Duration;

use super::{Flow, LineSettings, LineState};

/// Identity queries, in the order they are worth asking.
///
/// `*IDN?` is IEEE 488.2 and answers for anything built after about 1990. The
/// rest are here because bench DMMs outlive their standards: a Fluke 8842A
/// wants a bare CR, and several Keithley 
/// units predate `*IDN?` entirely and answer a status query instead. Each entry
/// is (query, terminator, description) and every one of them is READ-ONLY.
pub(super) const DIALECTS: [(&str, &str, &str); 5] = [
    ("*IDN?", "\n", "SCPI"),
    ("*IDN?", "\r\n", "SCPI CRLF"),
    ("*IDN?", "\r", "SCPI CR"),
    ("ID?", "\r\n", "legacy ID?"),
    ("U0X", "\r\n", "Keithley status"),
];

/// Baud rates, most likely first.
///
/// 9600 leads because it is the power-on default of almost every bench
/// instrument with a DB-9 on it, and the slow tail is not padding: an HP 34401A
/// tops out at 9600 and can be sitting on 300.
const BAUDS: [u32; 10] = [9600, 19200, 38400, 115200, 57600, 4800, 2400, 1200, 600, 300];

/// Framings, most likely first. 8N1 is the default almost everywhere; the 7-bit
/// even/odd pair is what the older HP and Fluke units ship configured for.
const FRAMINGS: [(u8, char, u8); 3] = [(8, 'N', 1), (7, 'E', 1), (7, 'O', 1)];

/// Flow control, most likely first.
///
/// `None` first because it is what a correctly-wired three-wire cable needs.
/// `RtsCts` is last and matters: an instrument in hardware-handshake mode with
/// a full cable will not send until RTS/CTS agree, and `None` cannot make it.
const FLOWS: [Flow; 3] = [Flow::None, Flow::XonXoff, Flow::RtsCts];

/// The full ladder, cached combination first.
///
/// Ordered by joint probability rather than by nesting convenience: every
/// framing at 9600 comes before anything at 19200, because a wrong baud and a
/// wrong parity are equally silent but a wrong baud is far more likely to be
/// the thing that is wrong.
///
/// HARDWARE FLOW CONTROL IS DROPPED WHEN CTS IS LOW, and that is a correctness
/// rule before it is a speed one. `write_all` on a port in RTS/CTS mode blocks
/// until the far end raises CTS — there is no read timeout to rescue it, so a
/// three-wire cable does not make that rung fail, it makes the scan hang
/// forever. CTS is sampled before any byte is sent precisely so this decision
/// can be made from evidence.
pub(super) fn ladder(preferred: Option<LineSettings>, line: LineState) -> Vec<LineSettings> {
    let flows: Vec<Flow> = FLOWS
        .iter()
        .copied()
        .filter(|f| *f != Flow::RtsCts || line.cts)
        .collect();

    let mut rungs = Vec::with_capacity(BAUDS.len() * FRAMINGS.len() * flows.len());
    if let Some(p) = preferred {
        rungs.push(p);
    }
    for &baud in BAUDS.iter() {
        for &(bits, parity, stop) in FRAMINGS.iter() {
            for &flow in flows.iter() {
                let candidate = LineSettings {
                    baud,
                    bits,
                    parity,
                    stop_bits: stop,
                    flow,
                };
                if Some(candidate) != preferred {
                    rungs.push(candidate);
                }
            }
        }
    }
    rungs
}

/// How long to wait for a first byte at a given baud.
///
/// Scaled, not fixed. A fixed 220 ms is generous at 115200 and too SHORT at
/// 300, where writing the six characters of `*IDN?\n` occupies 200 ms on its
/// own before the instrument has heard the question. Ten bits per character
/// covers start and stop bits; the doubling leaves room for the reply to come
/// back at the same rate.
pub(super) fn rung_timeout(baud: u32, chars: usize) -> Duration {
    let bits = (chars * 10) as u64;
    let transit_ms = (bits * 1000) / baud.max(300) as u64;
    Duration::from_millis((transit_ms * 2).clamp(140, 900))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::serial_hunter::FALLBACK_SETTINGS;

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
}
