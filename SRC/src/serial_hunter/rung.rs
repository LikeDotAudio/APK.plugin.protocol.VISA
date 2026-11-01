// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! One rung — open one port at one setting and ask it once.

use std::io::Write;
use std::time::Duration;

use super::idn::legible;
use super::ladder::{rung_timeout, DIALECTS};
use super::{device_node, Idn, LineSettings};
use super::line_settings::SerialportLine;

/// Ask one port, configured one way, who it is.
///
/// TWO PHASES, AND THE SPLIT IS WHAT MAKES THE LADDER AFFORDABLE. Phase one
/// asks `*IDN?` and waits only to learn whether ANY byte comes back. A wrong
/// baud is silent no matter which dialect is spoken, so walking five dialects
/// at a wrong baud is five times the cost of learning nothing — it is what
/// turned a 90-rung ladder into a ten-minute scan. Only when bytes actually
/// arrive does phase two spend real time finding the dialect that parses.
///
/// Returns `Ok(None)` for a clean open that produced no bytes — the ordinary
/// case on 89 of 90 rungs — and `Err` only when the port could not be opened at
/// all, which is worth abandoning the whole ladder for.
///
/// `pinned` is a port whose settings the operator declared: it is asked once,
/// patiently, and never walked through the other dialects — see
/// [`pinned_settings`](super::pinned_settings) for why a second query is not free.
pub(super) fn try_rung(path: &str, settings: LineSettings, pinned: bool) -> Result<Option<Idn>, String> {
    let timeout = if pinned {
        Duration::from_millis(1000)
    } else {
        rung_timeout(settings.baud, 8)
    };
    let mut port = serialport::new(device_node(path), settings.baud)
        .data_bits(settings.data_bits())
        .parity(settings.parity_bits())
        .stop_bits(settings.stop())
        .flow_control(SerialportLine::flow_control(&settings))
        .timeout(timeout)
        .open()
        .map_err(|e| e.to_string())?;

    let _ = port.write_data_terminal_ready(true);
    let _ = port.write_request_to_send(true);

    // Phase one: is anything there at all?
    let _ = port.clear(serialport::ClearBuffer::All);
    if port.write_all(b"*IDN?\n").is_err() {
        return Ok(None);
    }
    let _ = port.flush();
    let first = read_until_quiet(&mut *port);
    if first.is_empty() {
        return Ok(None);
    }

    // Phase two: something answered. Now it is worth finding the dialect that
    // yields a legible identity — starting with the reply already in hand,
    // because SCPI instruments answer the phase-one query correctly.
    if let Some(idn) = legible(&first) {
        // TRAFFIC, counted for the loopback telemetry (ROAD-3478): a legible
        // *IDN? answer off the serial line. Noise at the wrong baud is not.
        apk_plugin_runner::loopback::packet_received();
        return Ok(Some(idn));
    }
    if pinned {
        return Ok(None);
    }

    for (query, terminator, _label) in DIALECTS.iter() {
        let _ = port.clear(serialport::ClearBuffer::All);
        let message = format!("{query}{terminator}");
        if port.write_all(message.as_bytes()).is_err() {
            continue;
        }
        let _ = port.flush();
        if let Some(idn) = legible(&read_until_quiet(&mut *port)) {
            apk_plugin_runner::loopback::packet_received();
            return Ok(Some(idn));
        }
    }

    Ok(None)
}

/// Read until the line goes quiet rather than until a buffer fills.
///
/// An instrument answers in one short line. A fixed-size read would block for
/// the whole timeout on every rung, which is the difference between a scan that
/// finishes and one that does not.
pub(super) fn read_until_quiet(port: &mut dyn serialport::SerialPort) -> Vec<u8> {
    let mut collected: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 256];
    loop {
        match port.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                collected.extend_from_slice(&chunk[..n]);
                if collected.contains(&b'\n') || collected.len() > 512 {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    collected
}
