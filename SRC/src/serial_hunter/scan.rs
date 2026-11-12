// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The scan — one pass over the ports, one finding per candidate.

use super::cache::{load_cache, save_cache};
use super::ladder::ladder;
use super::rung::try_rung;
use super::{
    pinned_settings, read_line_state, triage_ports, Idn, LineSettings, SerialCandidate,
    SerialFinding, Status,
};

/// Probe every real serial port and report what each one turned out to be.
///
/// Every candidate produces exactly one finding, including the ones that say
/// nothing — see the module header on why negatives are published.
pub fn hunt() -> Vec<SerialFinding> {
    let candidates = triage_ports();
    if candidates.is_empty() {
        return Vec::new();
    }

    println!(
        "   🔌 [SERIAL] {} real port(s) after triage: {}",
        candidates.len(),
        candidates
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );

    let mut cache = load_cache();
    let mut cache_dirty = false;
    let mut findings = Vec::new();

    for candidate in candidates {
        findings.push(probe_candidate(&candidate, &mut cache, &mut cache_dirty, true));
    }

    if cache_dirty {
        save_cache(&cache);
    }

    findings
}

/// Everything one port is asked, and the one finding it produces.
///
/// `ladder_allowed` is false for a single-port refresh: that port is asked at
/// its declared or last-known-good settings or not at all, because the ladder
/// is how four meters ended up beeping (see `pinned_settings`), and a button
/// press must never be what starts it.
pub(super) fn probe_candidate(
    candidate: &SerialCandidate,
    cache: &mut std::collections::HashMap<String, LineSettings>,
    cache_dirty: &mut bool,
    ladder_allowed: bool,
) -> SerialFinding {
    let resource = format!("ASRL{}::INSTR", candidate.path);
    // THE PORT'S HOLD FIRST (ROAD-3712): wait for this plugin's own exchange
    // on it to end, then ask it — never race the write daemon's open.
    let wait = crate::settings::settings().serial_port_hold_wait;
    let Some(_hold) = super::hold_port(&candidate.path, wait) else {
        println!("   ⏳ [SERIAL] {} — still in use by this plugin after {} ms; not probed this pass", candidate.name, wait.as_millis());
        return SerialFinding {
            evidence: format!("not probed: this plugin's own exchange held the port past {} ms (serial_port_hold_wait_ms)", wait.as_millis()),
            resource,
            path: candidate.path.clone(),
            usb: candidate.usb.clone(),
            line: Default::default(),
            settings: None,
            idn: None,
            status: Status::Denied,
            rungs_tried: 0,
        };
    };
    let line = read_line_state(&candidate.path).unwrap_or_default();

    let cache_key = candidate.usb.as_ref().and_then(|u| u.cache_key());
    let preferred = cache_key.as_ref().and_then(|k| cache.get(k).copied());
    if let Some(p) = preferred {
        println!(
            "   ↩️  [SERIAL] {} — trying last-known-good {} first",
            candidate.name,
            p.label()
        );
    }

    // A declared port gets one rung and no ladder — see `pinned_settings`.
    let pinned = pinned_settings(&candidate.name, candidate.usb.as_ref());
    let rungs = match (pinned, preferred) {
        (Some(p), _) => vec![p],
        (None, Some(p)) if !ladder_allowed => vec![p],
        (None, None) if !ladder_allowed => {
            println!(
                "   ⏭️  [SERIAL] {} — no declared or last-known-good settings; a refresh does not walk the ladder",
                candidate.name
            );
            return SerialFinding {
                evidence: "not asked: no declared (APK_SERIAL_SETTINGS) or last-known-good settings, \
                           and a single-port refresh never walks the baud/framing ladder"
                    .to_string(),
                resource,
                path: candidate.path.clone(),
                usb: candidate.usb.clone(),
                line,
                settings: None,
                idn: None,
                status: Status::Skipped,
                rungs_tried: 0,
            };
        }
        (None, _) => ladder(preferred, line),
    };
    let mut tried = 0usize;
    let mut found: Option<(LineSettings, Idn)> = None;
    let mut denied: Option<String> = None;

    for rung in rungs {
        tried += 1;
        match try_rung(&candidate.path, rung, pinned.is_some()) {
            Ok(Some(idn)) => {
                found = Some((rung, idn));
                break;
            }
            Ok(None) => {}
            Err(e) => {
                denied = Some(e);
                break;
            }
        }
    }

    match (found, denied) {
        (Some((settings, idn)), _) => {
            println!(
                "   ✅ [SERIAL] {} — {} at {} ({} rung(s))",
                candidate.name,
                idn.raw,
                settings.label(),
                tried
            );
            if let Some(key) = cache_key {
                if cache.get(&key) != Some(&settings) {
                    cache.insert(key, settings);
                    *cache_dirty = true;
                }
            }
            SerialFinding {
                evidence: format!(
                    "identified at {} after {tried} rung(s); {}",
                    settings.label(),
                    line.summary()
                ),
                resource,
                path: candidate.path.clone(),
                usb: candidate.usb.clone(),
                line,
                settings: Some(settings),
                idn: Some(idn),
                status: Status::Identified,
                rungs_tried: tried,
            }
        }
        (None, Some(err)) => {
            println!(
                "   🚫 [SERIAL] {} — cannot open ({err}); another process is probably holding it",
                candidate.name
            );
            SerialFinding {
                evidence: format!("port could not be opened: {err}"),
                resource,
                path: candidate.path.clone(),
                usb: candidate.usb.clone(),
                line,
                settings: None,
                idn: None,
                status: Status::Denied,
                rungs_tried: tried,
            }
        }
        (None, None) => {
            // The two mute cases are different problems and the operator
            // cannot tell them apart from a row that just says "not found".
            let diagnosis = if line.any_asserted() {
                "far end is powered and driving the handshake lines, but answered no dialect \
                 on any rung — check the instrument's interface is set to RS-232 rather than \
                 GPIB, and that its flow control matches the cable"
            } else {
                "no handshake lines asserted — nothing attached, instrument powered down, or a \
                 straight-through cable where a null-modem is needed"
            };
            println!(
                "   ⚠️  [SERIAL] {} — mute after {tried} rung(s). {}",
                candidate.name,
                line.summary()
            );
            SerialFinding {
                evidence: format!("{tried} rung(s) tried, {}; {diagnosis}", line.summary()),
                resource,
                path: candidate.path.clone(),
                usb: candidate.usb.clone(),
                line,
                settings: None,
                idn: None,
                status: Status::Mute,
                rungs_tried: tried,
            }
        }
    }
}

/// Ask ONE port again, now — the Discovered VISA tab's refresh.
///
/// `None` when `path` is not a port triage would probe (gone, a phantom UART,
/// the console, denylisted). Never walks the ladder: see `probe_candidate`.
pub fn hunt_port(path: &str) -> Option<SerialFinding> {
    let candidate = triage_ports().into_iter().find(|c| c.path == path)?;
    let mut cache = load_cache();
    let mut cache_dirty = false;
    let finding = probe_candidate(&candidate, &mut cache, &mut cache_dirty, false);
    if cache_dirty {
        save_cache(&cache);
    }
    Some(finding)
}

/// Resource strings only — the shape the existing enumerator contract promises.
pub fn hunt_resource_names() -> Vec<String> {
    hunt().into_iter().map(|f| f.resource).collect()
}
