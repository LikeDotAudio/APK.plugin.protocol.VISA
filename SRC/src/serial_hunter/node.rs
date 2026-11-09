// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Which file is opened for a port, and the connect path's complete open.

use std::time::Duration;

use super::LineSettings;
use super::line_settings::SerialportLine;

/// The node to OPEN for a port whose identity is `path` (`/dev/ttyUSB0`).
///
/// IN A CONTAINER THE TWO ARE NOT THE SAME FILE. `/sys` is the host's, so sysfs
/// lists every adapter plugged into the machine — but `/dev` is the container's
/// own tmpfs, and a USB serial adapter plugged in after `up` (or at all, without
/// a `devices:` entry that would refuse to start on a box without one) never
/// gets a node there. The node sees the host's `/dev` bind-mounted somewhere
/// else and names that directory in `APK_SERIAL_DEV_DIR`; this is where the two
/// meet. The resource string keeps saying `/dev/…`, because that is the name
/// the port has on the machine it is plugged into.
pub fn device_node(path: &str) -> String {
    node_under(path, std::env::var("APK_SERIAL_DEV_DIR").ok().as_deref())
}

/// [`device_node`] with the directory passed in, so it can be tested without
/// touching the process environment.
pub(super) fn node_under(path: &str, dev_dir: Option<&str>) -> String {
    match (dev_dir.map(str::trim), path.strip_prefix("/dev/")) {
        (Some(dir), Some(name)) if !dir.is_empty() => {
            format!("{}/{name}", dir.trim_end_matches('/'))
        }
        _ => path.to_string(),
    }
}

/// Open a serial port with a COMPLETE line configuration.
///
/// The one entry point for opening an `ASRL` resource. Everything that used to
/// be left to chance — baud, data bits, parity, stop bits, flow control, DTR,
/// and a read timeout — is set here, because the failure it replaces was a bare
/// `File::open` that inherited whatever the port was last left at and then
/// blocked forever on a read that no timeout applied to.
pub fn open_port(
    path: &str,
    settings: LineSettings,
    timeout: Duration,
) -> Result<Box<dyn serialport::SerialPort>, String> {
    let mut last_err = String::new();
    for attempt in 0..5 {
        match serialport::new(device_node(path), settings.baud)
            .data_bits(settings.data_bits())
            .parity(settings.parity_bits())
            .stop_bits(settings.stop())
            .flow_control(SerialportLine::flow_control(&settings))
            .timeout(timeout)
            .open()
        {
            Ok(mut port) => {
                // Raised because an instrument in DTR/DSR flow control will not transmit
                // until it sees this. Not raising it is indistinguishable from a dead meter.
                let _ = port.write_data_terminal_ready(true);
                let _ = port.write_request_to_send(true);
                return Ok(port);
            }
            Err(e) => {
                last_err = format!("{path}: {e}");
                let msg = e.to_string().to_lowercase();
                if attempt < 4 && (msg.contains("busy") || msg.contains("temporarily unavailable") || msg.contains("resource")) {
                    std::thread::sleep(Duration::from_millis(30));
                    continue;
                }
                return Err(last_err);
            }
        }
    }
    Err(last_err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_node_maps_dev_into_the_bound_host_directory_only_when_asked() {
        assert_eq!(node_under("/dev/ttyUSB0", None), "/dev/ttyUSB0");
        assert_eq!(node_under("/dev/ttyUSB0", Some("  ")), "/dev/ttyUSB0");
        assert_eq!(node_under("/dev/ttyUSB0", Some("/host-dev/")), "/host-dev/ttyUSB0");
        // Anything not under /dev is somebody's explicit path; leave it alone.
        assert_eq!(node_under("/tmp/pty7", Some("/host-dev")), "/tmp/pty7");
    }
}
