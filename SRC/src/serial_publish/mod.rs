// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Turn serial findings into retained-topic rows.
//!
//! One job: decide what a [`SerialFinding`] is CALLED on the bus and which
//! key/value pairs describe it. It publishes nothing and holds no client — the
//! caller owns the broker connection and the scan's `Dev<n>` counters, so this
//! stays a pure function and therefore testable without a broker or a port.
//!
//! IT LIVES HERE RATHER THAN IN THE ORCHESTRATOR ON PURPOSE. `main.rs` is one
//! of the seven files the line-count ratchet is trying to split; new code that
//! lands in it makes that split a refactor of a moving target. The rule is to
//! put the code somewhere else, and the somewhere else for "what does a serial
//! finding mean" is next to the thing that produced it.
//!
//! THE CONTRACT THAT MATTERS: a mute port still produces a row. Every other
//! discovery source in this crate publishes only what answered, because for
//! TCPIP that is the same question. For serial it is not — silence there is
//! equally consistent with a wrong baud, a straight-through cable and a
//! powered-down meter, and those need telling apart. A row that says
//! `unidentified` with the line state attached is the only thing that can.

use crate::known_devices;
use crate::serial_hunter::{SerialFinding, Status};

/// One device's worth of retained topics, ready to publish.
#[derive(Debug, Clone)]
pub struct SerialRow {
    /// `APK.audio/System/Protocols/visa/Device/<type>/<model>/Dev<n>`
    pub topic_prefix: String,
    pub resource: String,
    pub fields: Vec<(&'static str, String)>,
    /// True only for a port that answered — a mute port gets no command pair,
    /// because a Write box that cannot go anywhere is worse than no box.
    pub commandable: bool,
    /// `ok` or `warn`, for the scan log.
    pub level: &'static str,
    pub message: String,
}

/// The category a port with nothing legible on it belongs to.
///
/// NOT "Unknown Instrument" — that category means something answered and was
/// not recognised, which is a different problem with a different fix. This is a
/// port, and naming it one is what makes the row actionable.
const MUTE_CATEGORY: &str = "Serial Port";

/// Build the rows for a scan's worth of findings.
///
/// Each row is `Dev<node>` — named for its port (see `apkaudio_bench::dev_id`),
/// so a port's topic never moves between passes.
pub fn rows_for(
    findings: Vec<SerialFinding>,
    now: u64,
) -> Vec<SerialRow> {
    rows_for_with(findings, now, crate::asset_tags::declared())
}

/// [`rows_for`] with the asset-tag declarations passed in, testable without
/// the environment.
pub fn rows_for_with(
    findings: Vec<SerialFinding>,
    now: u64,
    tags: &crate::asset_tags::AssetTags,
) -> Vec<SerialRow> {
    findings
        .into_iter()
        .map(|finding| row_for(finding, now, tags))
        .collect()
}

fn row_for(
    finding: SerialFinding,
    now: u64,
    tags: &crate::asset_tags::AssetTags,
) -> SerialRow {
    let identified = finding.status == Status::Identified;

    let (device_type, notes) = match &finding.idn {
        Some(idn) => known_devices::get_device_info(&idn.model),
        None => (
            MUTE_CATEGORY.to_string(),
            finding
                .usb
                .as_ref()
                .map(|u| u.describe())
                .unwrap_or_else(|| "Motherboard UART".to_string()),
        ),
    };

    // A mute port is filed under its device node. That name is stable across a
    // rescan, so the row does not move every time the ladder is walked again.
    let model = match &finding.idn {
        Some(idn) => idn.model.clone(),
        None => finding.path.trim_start_matches("/dev/").to_string(),
    };

    let count = apkaudio_bench::dev_id::dev_id(&finding.resource, "");
    let topic_prefix = format!(
        "APK.audio/System/Protocols/visa/Device/{}/{}/{}",
        device_type.replace(' ', "_"),
        model.replace(' ', "_"),
        count
    );

    let mut fields: Vec<(&'static str, String)> = vec![
        ("resource", finding.resource.clone()),
        ("port", finding.path.clone()),
        ("status", finding.status.as_str().to_string()),
        ("device_type", device_type),
        ("notes", notes),
        ("model", model.clone()),
        ("line_state", finding.line.summary()),
        ("evidence", finding.evidence.clone()),
        ("connected", u8::from(identified).to_string()),
        ("reachable", u8::from(identified).to_string()),
        // Only a port that ANSWERED gets a presence claim. `-1` is the present
        // tense — see `apkaudio_contracts::presence` — and `online_since` is
        // when this walk of the ladder found it.
        //
        // A mute port publishes both EMPTY, which is how MQTT deletes a
        // retained topic: the port exists and it did not identify, so the
        // honest answer to "when was this last online" is nothing at all.
        // Stamping `now` on it — which is what this did — put a fresh
        // "seen just now" on a row that had answered nothing, and left the
        // previous walk's stamp there when the port went quiet.
        ("last_online", if identified {
            apkaudio_contracts::presence::ONLINE_NOW.to_string()
        } else {
            String::new()
        }),
        ("online_since", if identified { now.to_string() } else { String::new() }),
    ];

    if let Some(usb) = &finding.usb {
        fields.push(("adapter", usb.describe()));
        if !usb.serial.is_empty() {
            fields.push(("usb_serial", usb.serial.clone()));
        }
    }
    if let Some(settings) = &finding.settings {
        fields.push(("line_settings", settings.label()));
    }
    if let Some(idn) = &finding.idn {
        fields.push(("manufacturer", idn.manufacturer.clone()));
        fields.push(("serial", idn.serial.clone()));
        fields.push(("firmware", idn.firmware.clone()));
        fields.push(("raw_idn", idn.raw.clone()));
        // No serial of its own ("0"): the operator's declared asset tag, by
        // adapter serial, port path, tty or resource — see `asset_tags`.
        let at = crate::asset_tags::Locators {
            usb_serial: finding.usb.as_ref().map(|u| u.serial.clone()).unwrap_or_default(),
            port_path: finding.usb.as_ref().map(|u| u.port_path.clone()).unwrap_or_default(),
            tty: finding.path.clone(),
            resource: finding.resource.clone(),
        };
        if let Some(tag) = crate::asset_tags::asset_tag(tags, &idn.model, &idn.serial, &at) {
            fields.push(("asset_tag", tag));
        }
    }

    let (level, message) = if identified {
        (
            "ok",
            format!(
                "identified {} on {} at {}",
                model,
                finding.path,
                finding
                    .settings
                    .map(|s| s.label())
                    .unwrap_or_else(|| "unknown settings".into())
            ),
        )
    } else {
        ("warn", format!("{} — {}", finding.path, finding.evidence))
    };

    SerialRow {
        topic_prefix,
        resource: finding.resource,
        fields,
        commandable: identified,
        level,
        message,
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
