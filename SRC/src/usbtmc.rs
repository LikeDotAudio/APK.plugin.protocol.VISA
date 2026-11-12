// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! USB instruments (USBTMC), through the Linux kernel's own `usbtmc` driver.
//!
//! The kernel already speaks the USBTMC protocol and hands each instrument out
//! as a character device, `/dev/usbtmc<N>`: write a command to it, read the
//! reply back. So there is no libusb and no protocol here — only the two things
//! the kernel does not know: which `/dev/usbtmc<N>` is which instrument, and
//! the VISA name for it.
//!
//!   `/sys/class/usbmisc/usbtmc2` → the USB device it hangs off → its
//!   idVendor / idProduct / serial → `USB0::0x0957::0xFFEF::CN03480580::INSTR`
//!
//! The node is looked up from the resource on every exchange rather than
//! remembered, because `<N>` is handed out in plug order and a replug renumbers
//! it; vendor, product and serial do not move.
//!
//! The device node is opened through `serial_hunter::device_node`, the same
//! `/host-dev` mapping the serial ports use, so it follows hot-plug in the
//! container.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const SYS_CLASS: &str = "/sys/class/usbmisc";

/// One USBTMC instrument on this machine.
#[derive(Debug, Clone, PartialEq)]
pub struct UsbInstrument {
    /// `usbtmc2`
    pub node: String,
    pub vendor: String,
    pub product: String,
    pub serial: String,
    /// `/dev/bus/usb/<bus>/<dev>` — the node a port reset goes through.
    pub bus: u16,
    pub dev: u16,
}

impl UsbInstrument {
    /// `USB0::0x0957::0xFFEF::CN03480580::INSTR` — the VISA spelling.
    pub fn resource(&self) -> String {
        let mut r = format!("USB0::0x{}::0x{}", self.vendor.to_ascii_uppercase(), self.product.to_ascii_uppercase());
        if !self.serial.is_empty() {
            r.push_str("::");
            r.push_str(&self.serial);
        }
        r.push_str("::INSTR");
        r
    }
}

fn read_attr(dir: &Path, name: &str) -> String {
    fs::read_to_string(dir.join(name)).map(|s| s.trim().to_string()).unwrap_or_default()
}

/// Every `/dev/usbtmc<N>` the kernel has, with the USB identity behind it.
pub fn instruments() -> Vec<UsbInstrument> {
    instruments_under(Path::new(SYS_CLASS))
}

fn instruments_under(class: &Path) -> Vec<UsbInstrument> {
    let Ok(entries) = fs::read_dir(class) else { return Vec::new() };
    let mut found: Vec<UsbInstrument> = entries
        .flatten()
        .filter_map(|e| {
            let node = e.file_name().to_string_lossy().to_string();
            if !node.starts_with("usbtmc") {
                return None;
            }
            // …/usbtmc2/device is the USB interface; its parent is the device
            // carrying idVendor, idProduct and serial.
            let interface = fs::canonicalize(e.path().join("device")).ok()?;
            let device: PathBuf = interface.parent()?.to_path_buf();
            let vendor = read_attr(&device, "idVendor");
            let product = read_attr(&device, "idProduct");
            if vendor.is_empty() || product.is_empty() {
                return None;
            }
            Some(UsbInstrument {
                node, vendor, product,
                serial: read_attr(&device, "serial"),
                bus: read_attr(&device, "busnum").parse().unwrap_or(0),
                dev: read_attr(&device, "devnum").parse().unwrap_or(0),
            })
        })
        .collect();
    found.sort_by(|a, b| a.node.cmp(&b.node));
    found
}

/// The VISA resources of every USBTMC instrument attached now.
pub fn discover() -> Vec<String> {
    instruments().iter().map(UsbInstrument::resource).collect()
}

/// `(vendor, product, serial)` out of `USB<n>::0x<vid>::0x<pid>[::<serial>]::INSTR`.
pub fn parse(resource: &str) -> Option<(String, String, String)> {
    let parts: Vec<&str> = resource.trim().split("::").collect();
    if parts.len() < 4 || !parts[0].to_ascii_uppercase().starts_with("USB") {
        return None;
    }
    let hex = |s: &str| {
        let s = s.trim();
        let s = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
        u16::from_str_radix(s, 16).ok().map(|v| format!("{v:04x}"))
    };
    let (vendor, product) = (hex(parts[1])?, hex(parts[2])?);
    let serial = if parts.len() >= 5 { parts[3].to_string() } else { String::new() };
    Some((vendor, product, serial))
}

/// The instrument attached now that `resource` names.
fn find(resource: &str) -> Result<UsbInstrument, String> {
    let (vendor, product, serial) = parse(resource).ok_or_else(|| format!("{resource}: not a USB resource"))?;
    instruments()
        .into_iter()
        .find(|i| i.vendor.eq_ignore_ascii_case(&vendor)
            && i.product.eq_ignore_ascii_case(&product)
            && (serial.is_empty() || i.serial.eq_ignore_ascii_case(&serial)))
        .ok_or_else(|| format!("{resource}: no such USB instrument attached now"))
}

/// The `/dev/usbtmc<N>` serving `resource` now, as a path the process can open.
pub fn node_for(resource: &str) -> Result<String, String> {
    find(resource).map(|i| crate::serial_hunter::device_node(&format!("/dev/{}", i.node)))
}

/// USB port reset — the software replug (`USBDEVFS_RESET`, `_IO('U', 20)`).
///
/// For an instrument whose firmware stays wedged after a USBTMC clear: the
/// N9340B, after a query it never answered, stalled every write again the
/// moment its endpoint was cleared, until this. The kernel re-binds usbtmc,
/// which may hand out a new `<N>` — `node_for` is asked afresh afterwards.
fn port_reset(resource: &str) -> Result<(), String> {
    use std::os::fd::AsRawFd;
    let i = find(resource)?;
    let path = crate::serial_hunter::device_node(&format!("/dev/bus/usb/{:03}/{:03}", i.bus, i.dev));
    let node = fs::OpenOptions::new().write(true).open(&path).map_err(|e| format!("{path}: {e}"))?;
    const USBDEVFS_RESET: libc::c_ulong = ((b'U' as libc::c_ulong) << 8) | 20;
    // SAFETY: an `_IO` request on an fd this function owns.
    if unsafe { libc::ioctl(node.as_raw_fd(), USBDEVFS_RESET as _, 0) } != 0 {
        return Err(format!("{path}: USB reset refused: {}", std::io::Error::last_os_error()));
    }
    std::thread::sleep(crate::settings::settings().usb_reset_settle);
    Ok(())
}

/// One command and, for a query, its reply — bytes exactly as sent.
///
/// The kernel driver holds each read to its own timeout, so a read that
/// returns is data and one that times out is the instrument going quiet: every
/// chunk that lands restarts the clock (the same inactivity rule as the other
/// transports), and a big block still flowing is never cut off.
pub fn exchange(resource: &str, command: &str, want_reply: bool, io_timeout: Duration) -> Result<Vec<u8>, String> {
    let open = || {
        let path = node_for(resource)?;
        fs::OpenOptions::new().read(true).write(true).open(&path)
            .map(|dev| (path.clone(), dev)).map_err(|e| format!("{path}: {e}"))
    };
    let (mut path, mut dev) = open()?;
    // A STALL LEFT BY THE LAST FAILURE is not this command's fault: a read that
    // timed out leaves the bulk endpoint halted, and every write after it is
    // EPIPE until someone clears it. So a refused write is cleared and tried
    // again; still refused, the port is reset (the software replug) and it is
    // tried once more. Only that third refusal is the answer.
    let message = format!("{command}\n");
    let stalled = |e: &std::io::Error| e.raw_os_error() == Some(libc::EPIPE);
    if let Err(e) = dev.write_all(message.as_bytes()) {
        if !stalled(&e) {
            return Err(format!("{path}: {e}"));
        }
        clear(&dev);
        if let Err(e) = dev.write_all(message.as_bytes()) {
            if !stalled(&e) {
                return Err(format!("{path}: {e}"));
            }
            drop(dev);
            apk_plugin_runner::elog!(warn, "      🔌 [VISA] {resource}: still stalled after a clear — resetting its USB port");
            port_reset(resource)?;
            (path, dev) = open()?;
            dev.write_all(message.as_bytes()).map_err(|e| format!("{path}: {e} (even after a USB reset)"))?;
        }
    }
    if !want_reply {
        return Ok(Vec::new());
    }
    let result = read_reply(&mut dev, &path, io_timeout);
    if result.is_err() {
        // Leave the instrument ready for the next command, not halted.
        clear(&dev);
    }
    result
}

fn read_reply(dev: &mut fs::File, path: &str, io_timeout: Duration) -> Result<Vec<u8>, String> {
    let mut reply = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    let mut quiet_since = Instant::now();
    while !crate::instrument::reply_complete(&reply) {
        if quiet_since.elapsed() > io_timeout {
            return Err("timed out".to_string());
        }
        match dev.read(&mut chunk) {
            // AN EMPTY READ BEFORE ANY BYTE IS "NOT YET", not the answer: right
            // after a clear the N9340B hands back zero-length transfers before
            // the reply, and taking the first one as the whole answer lost it.
            // Asked again, inside the same inactivity clock.
            Ok(0) if reply.is_empty() => std::thread::sleep(Duration::from_millis(20)),
            Ok(0) => break,
            Ok(n) => {
                reply.extend_from_slice(&chunk[..n]);
                quiet_since = Instant::now();
            }
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => return Err("timed out".to_string()),
            Err(e) => return Err(format!("{path}: {e}")),
        }
    }
    // TRAFFIC, counted for the loopback telemetry (ROAD-3478): one whole
    // reply the instrument sent back over USBTMC.
    apk_plugin_runner::loopback::packet_received();
    Ok(crate::instrument::reply_bytes(reply))
}

/// The kernel usbtmc driver's own recovery (`include/uapi/linux/usb/tmc.h`,
/// `_IO('[', n)`), IN THIS ORDER — measured on the N9340B after a timed-out
/// read left it halted: abort both bulk transfers (3, 4), clear both
/// endpoints' halts (6, 7), and only then the device clear (2), which is
/// refused with EPIPE while an endpoint is still halted. Without the device
/// clear every later read came back empty.
fn clear(dev: &fs::File) {
    use std::os::fd::AsRawFd;
    const USBTMC_IOC_NR: libc::c_ulong = b'[' as libc::c_ulong;
    for nr in [3, 4, 6, 7, 2, 6, 7] {
        // SAFETY: `_IO` requests take no argument; the fd is open and owned.
        unsafe { libc::ioctl(dev.as_raw_fd(), ((USBTMC_IOC_NR << 8) | nr) as _) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resource_round_trips() {
        let i = UsbInstrument { node: "usbtmc2".into(), vendor: "0957".into(), product: "ffef".into(), serial: "CN03480580".into(), bus: 1, dev: 63 };
        assert_eq!(i.resource(), "USB0::0x0957::0xFFEF::CN03480580::INSTR");
        assert_eq!(parse(&i.resource()), Some(("0957".into(), "ffef".into(), "CN03480580".into())));
        assert_eq!(parse("USB0::0x0957::0xFFEF::INSTR"), Some(("0957".into(), "ffef".into(), String::new())));
        assert_eq!(parse("TCPIP::1.2.3.4::INSTR"), None);
    }

    #[test]
    fn nodes_are_read_off_sysfs() {
        let root = std::env::temp_dir().join(format!("usbtmc-test-{}", std::process::id()));
        let dev = root.join("devices/1-6/1-6:1.0");
        fs::create_dir_all(&dev).unwrap();
        fs::write(root.join("devices/1-6/idVendor"), "0957\n").unwrap();
        fs::write(root.join("devices/1-6/idProduct"), "ffef\n").unwrap();
        fs::write(root.join("devices/1-6/serial"), "CN03480580\n").unwrap();
        let class = root.join("class");
        fs::create_dir_all(class.join("usbtmc2")).unwrap();
        std::os::unix::fs::symlink(&dev, class.join("usbtmc2/device")).unwrap();
        let found = instruments_under(&class);
        let _ = fs::remove_dir_all(&root);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].resource(), "USB0::0x0957::0xFFEF::CN03480580::INSTR");
    }
}
