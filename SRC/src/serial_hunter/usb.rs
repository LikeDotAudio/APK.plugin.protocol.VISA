// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! What sysfs says is plugged in: the adapter's identity and its cache key.

use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// What the USB layer says is plugged in, independent of anything it says.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct UsbIdentity {
    pub vid: String,
    pub pid: String,
    pub serial: String,
    pub product: String,
    pub manufacturer: String,
    /// The USB port path — the sysfs device name, `1-6.2` — which names the
    /// SOCKET the adapter is in. A locator for `asset_tags`, never an identity.
    #[serde(default)]
    pub port_path: String,
}

impl UsbIdentity {
    /// The key the ladder cache is filed under.
    ///
    /// Prefers the USB serial because it survives a replug into a different
    /// port; falls back to VID:PID, which does not distinguish two identical
    /// adapters but is better than re-walking the whole ladder every scan.
    pub fn cache_key(&self) -> Option<String> {
        if !self.serial.is_empty() {
            Some(format!("usb:{}", self.serial))
        } else if !self.vid.is_empty() {
            Some(format!("vidpid:{}:{}", self.vid, self.pid))
        } else {
            None
        }
    }

    pub fn describe(&self) -> String {
        let name = match (self.manufacturer.trim(), self.product.trim()) {
            ("", "") => "USB serial adapter".to_string(),
            ("", p) => p.to_string(),
            (m, "") => m.to_string(),
            (m, p) => format!("{m} {p}"),
        };
        if self.vid.is_empty() {
            name
        } else {
            format!("{name} ({}:{})", self.vid, self.pid)
        }
    }
}

/// Walk up the sysfs device chain to the USB device node and read its identity.
///
/// The tty's own `device` link points at the usb-serial INTERFACE, not the
/// device, so `idVendor` is one or two levels up — hence the walk rather than a
/// fixed relative path, which is what makes this work for both `ttyUSB` (via
/// `usb-serial`) and `ttyACM` (via `cdc_acm`).
pub(super) fn usb_identity_for(name: &str) -> Option<UsbIdentity> {
    let start = PathBuf::from(format!("/sys/class/tty/{name}/device"));
    let mut directory = fs::canonicalize(&start).ok()?;
    for _ in 0..6 {
        if directory.join("idVendor").exists() {
            let read = |f: &str| -> String {
                fs::read_to_string(directory.join(f))
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default()
            };
            return Some(UsbIdentity {
                vid: read("idVendor"),
                pid: read("idProduct"),
                serial: read("serial"),
                product: read("product"),
                manufacturer: read("manufacturer"),
                port_path: directory
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            });
        }
        if !directory.pop() {
            break;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usb_serial_outranks_vid_pid_as_a_cache_key() {
        let with_serial = UsbIdentity {
            vid: "067b".into(),
            pid: "23a3".into(),
            serial: "BGA5b2A8J14".into(),
            ..Default::default()
        };
        assert_eq!(with_serial.cache_key().unwrap(), "usb:BGA5b2A8J14");

        let without = UsbIdentity {
            vid: "067b".into(),
            pid: "23a3".into(),
            ..Default::default()
        };
        assert_eq!(without.cache_key().unwrap(), "vidpid:067b:23a3");

        assert_eq!(UsbIdentity::default().cache_key(), None);
    }

    #[test]
    fn an_adapter_describes_itself_even_with_half_the_fields_missing() {
        let bare = UsbIdentity {
            vid: "067b".into(),
            pid: "23a3".into(),
            ..Default::default()
        };
        assert_eq!(bare.describe(), "USB serial adapter (067b:23a3)");

        let full = UsbIdentity {
            vid: "067b".into(),
            pid: "23a3".into(),
            product: "USB-Serial Controller".into(),
            manufacturer: "Prolific Technology Inc.".into(),
            ..Default::default()
        };
        assert!(full.describe().starts_with("Prolific Technology Inc. USB-Serial Controller"));
    }
}
