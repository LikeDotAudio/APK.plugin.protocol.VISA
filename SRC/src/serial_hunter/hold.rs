// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! One holder per serial port in this process, first come first served.
//!
//! THE BOOT SCAN RACED ITS OWN WRITE DAEMON (ROAD-3712). A serial port opens
//! exclusively, and the open used to be the only lock: at boot the daemon was
//! already serving relayed writes to the 34401As on ttyUSB0/1, the hunter's
//! open came in beside one of them, gave up after its few 30 ms retries, and
//! filed the port `port-busy` — the meter published offline and stale until the
//! heartbeat re-verified it minutes later. Now every opener in this process —
//! a connect-path exchange, a hunter probe of the port — takes the port's hold
//! here first and keeps it until the port is closed, so the scan WAITS its turn
//! behind the daemon's exchange (one exchange in flight per unit: the golden
//! rule) and then asks the port itself. `port-busy` is left for what it says:
//! another process holds the port.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Port {
    held: bool,
    /// Who is waiting, in the order they asked.
    queue: VecDeque<u64>,
}

fn ports() -> &'static (Mutex<HashMap<String, Port>>, Condvar) {
    static PORTS: OnceLock<(Mutex<HashMap<String, Port>>, Condvar)> = OnceLock::new();
    PORTS.get_or_init(|| (Mutex::new(HashMap::new()), Condvar::new()))
}

/// This process's hold on one port, released when dropped.
#[derive(Debug)]
pub struct PortHold {
    path: String,
}

/// Take `path`'s hold, waiting at most `wait` for the holder before (and
/// anyone who asked earlier). `None` when the wait ran out.
pub fn hold_port(path: &str, wait: Duration) -> Option<PortHold> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let me = NEXT.fetch_add(1, Ordering::Relaxed);
    let until = Instant::now() + wait;
    let (lock, cvar) = ports();
    let mut map = lock.lock().unwrap();
    map.entry(path.to_string()).or_default().queue.push_back(me);
    loop {
        let port = map.get_mut(path).expect("entered above");
        if !port.held && port.queue.front() == Some(&me) {
            port.queue.pop_front();
            port.held = true;
            return Some(PortHold { path: path.to_string() });
        }
        let now = Instant::now();
        if now >= until {
            port.queue.retain(|w| *w != me);
            cvar.notify_all();
            return None;
        }
        map = cvar.wait_timeout(map, until - now).unwrap().0;
    }
}

impl Drop for PortHold {
    fn drop(&mut self) {
        let (lock, cvar) = ports();
        if let Some(port) = lock.lock().unwrap().get_mut(&self.path) {
            port.held = false;
        }
        cvar.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scan_waits_for_the_daemons_exchange_then_probes_the_port_itself() {
        let path = "/dev/hold-test-ttyUSB0";
        // the write daemon is mid-exchange on the meter's port
        let daemon = hold_port(path, Duration::ZERO).expect("free");
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            drop(daemon);
        });
        // the boot scan asks for the same port: it waits, and gets it — no 'busy'
        let t0 = Instant::now();
        let scan = hold_port(path, Duration::from_secs(2)).expect("the scan gets the port once the exchange ends");
        assert!(t0.elapsed() >= Duration::from_millis(100), "it waited for the exchange: {:?}", t0.elapsed());
        release.join().unwrap();
        // while the scan holds it, the daemon's next exchange waits in turn
        assert!(hold_port(path, Duration::from_millis(30)).is_none());
        drop(scan);
        assert!(hold_port(path, Duration::ZERO).is_some());
    }

    #[test]
    fn first_come_first_served_and_a_waiter_that_gives_up_leaves_the_queue() {
        let path = "/dev/hold-test-ttyUSB1";
        let first = hold_port(path, Duration::ZERO).expect("free");
        // an impatient asker gives up and does not block the queue behind it
        assert!(hold_port(path, Duration::from_millis(20)).is_none());
        let order = std::sync::Arc::new(Mutex::new(Vec::new()));
        let mut waiters = Vec::new();
        for n in 0..3 {
            let order = order.clone();
            waiters.push(std::thread::spawn(move || {
                let h = hold_port(path, Duration::from_secs(3)).expect("served");
                order.lock().unwrap().push(n);
                std::thread::sleep(Duration::from_millis(10));
                drop(h);
            }));
            std::thread::sleep(Duration::from_millis(30)); // ask in order 0, 1, 2
        }
        drop(first);
        for w in waiters {
            w.join().unwrap();
        }
        assert_eq!(*order.lock().unwrap(), vec![0, 1, 2]);
        // other ports were never involved
        assert!(hold_port("/dev/hold-test-ttyUSB2", Duration::ZERO).is_some());
    }
}
