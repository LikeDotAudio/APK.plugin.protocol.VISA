// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Subnet hunt for VXI-11 gateways and LAN instruments.
//!
//! One rolling pool of TCP probes over the local /24, then a gateway HTML
//! scrape of whatever answered on port 80.
//!
//! The pool rolls: it must not be a chunked barrier. A barrier makes every
//! chunk cost its slowest address, and the four port probes of a single
//! address run together rather than in sequence for the same reason.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use std::fs;
use std::io::{Read, Write};

/// How many TCP connects may be in flight at once, across the whole sweep.
///
/// THIS NUMBER IS THE WHOLE SAFETY ARGUMENT AND IT HAS NOT CHANGED.
///
/// The first version of this sweep spawned one thread per address — 254 at once
/// — and under that burst the OS and the switch drop enough SYNs that live
/// instruments are missed: a Rigol at .161 answers port 111 in 25ms when probed
/// alone, yet never appeared in a scan. A missed instrument is worse than a
/// slow scan and it fails silently: the device simply is not in the list.
///
/// What changed is what a slot HOLDS. It used to be a thread that probed four
/// ports one after another, so the in-flight connect count wandered between 1
/// and 48 depending on how many probes happened to be mid-timeout. A slot is
/// now exactly one connect, so 48 means 48 — the bound is tighter than it was,
/// not looser, while the sweep is doing strictly more at any given instant.
const MAX_IN_FLIGHT: usize = 48;

/// 200ms was too tight under a 254-way burst; see the concurrency note above.
const CONNECT_TIMEOUT: Duration = Duration::from_millis(600);

/// The ports one address is asked about. Independent questions, every one of
/// them: whether a host speaks VXI-11 tells you nothing about whether it also
/// listens on a raw SCPI socket or serves a gateway page.
const PROBE_PORTS: [u16; 4] = [111, 5025, 5555, 80];

/// Run `job` over `work` with at most `MAX_IN_FLIGHT` running at once.
///
/// A rolling pool, NOT the chunked join this replaced. The old code collected
/// 48 handles and then joined all 48 before starting the 49th, which makes the
/// slowest address in every chunk the pace of the whole chunk — one host that
/// sits out its full timeout stalled forty-seven finished probes behind it, six
/// times over. Here a worker that finishes takes the next address immediately,
/// so a slow host costs its own timeout and nobody else's.
fn pooled<T, R>(work: Vec<T>, job: impl Fn(&T) -> R + Send + Sync + 'static) -> Vec<R>
where
    T: Send + 'static,
    R: Send + 'static,
{
    let job = Arc::new(job);
    let queue = Arc::new(Mutex::new(work.into_iter().enumerate().collect::<Vec<_>>()));
    // Reversed once so workers can `pop()` off the end and still take the queue
    // in order — a Vec::remove(0) per probe is a memmove per probe.
    queue.lock().unwrap().reverse();

    let out: Arc<Mutex<Vec<(usize, R)>>> = Arc::new(Mutex::new(Vec::new()));
    let workers = MAX_IN_FLIGHT.min(queue.lock().unwrap().len().max(1));

    let mut handles = Vec::new();
    for _ in 0..workers {
        let (queue, out, job) = (queue.clone(), out.clone(), job.clone());
        handles.push(std::thread::spawn(move || loop {
            // The lock is held only long enough to take one item. It is never
            // held across a connect — that would turn the pool back into a
            // queue of one.
            let Some((idx, item)) = queue.lock().unwrap().pop() else { break };
            let result = job(&item);
            out.lock().unwrap().push((idx, result));
        }));
    }
    for handle in handles {
        let _ = handle.join();
    }

    // Restored to the order the work was given in. Completion order is network
    // timing, and network timing must never decide which resource a dedup keeps.
    let mut results = std::mem::take(&mut *out.lock().unwrap());
    results.sort_by_key(|(idx, _)| *idx);
    results.into_iter().map(|(_, r)| r).collect()
}

fn port_open(ip: &str, port: u16) -> bool {
    let Ok(addr) = format!("{}:{}", ip, port).parse() else { return false };
    std::net::TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).is_ok()
}

/// Ask an address that answered on port 80 which GPIB interfaces sit behind it.
///
/// Kept off the probe pool on purpose: this is a request/response conversation
/// with generous read timeouts, not a connect, and there are only ever a
/// handful of them. Metering it against the same budget as the sweep would let
/// one chatty gateway crowd out live probes.
fn scrape_gateway(ip: &str) -> Vec<String> {
    let mut found = Vec::new();
    let Ok(addr) = format!("{}:80", ip).parse() else { return found };
    println!("   👉 Scraping Gateway {}...", ip);

    // 1. Reset any stuck/hung VXI-11 locks on the E5810 gateway immediately
    if let Ok(mut stream) = std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(1500)) {
        let req = format!("GET /html/instrumentspage.html?whichbutton=toexpire HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n", ip);
        let _ = stream.write_all(req.as_bytes());
        let mut sink = [0u8; 512];
        let _ = stream.read(&mut sink);
    }

    let parse_options = |content: &str| -> Vec<String> {
        let mut opts = Vec::new();
        if let Ok(re) = regex::Regex::new(r"(?i)<option[^>]*>[\s\n]*([a-zA-Z0-9,]+)") {
            for cap in re.captures_iter(content) {
                let res = cap[1].trim();
                if !res.contains("COM") {
                    let visa_res = format!("TCPIP::{}::{}::INSTR", ip, res);
                    if !opts.contains(&visa_res) {
                        println!("     ➕ Added gateway resource: {}", visa_res);
                        opts.push(visa_res);
                    }
                }
            }
        }
        opts
    };

    // 2. Try finding devices with 4s timeout
    let mut html = String::new();
    if let Ok(mut stream) = std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(1500)) {
        let req = format!("GET /html/instrumentspage.html?whichbutton=find&timeout=2 HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n", ip);
        let _ = stream.set_write_timeout(Some(Duration::from_millis(1500)));
        let _ = stream.set_read_timeout(Some(Duration::from_millis(4000)));
        if stream.write_all(req.as_bytes()).is_ok() {
            let _ = stream.read_to_string(&mut html);
        }
    }

    found.extend(parse_options(&html));

    // 3. Fallback: read instrumentspage.html directly
    if found.is_empty() {
        if let Ok(mut stream) = std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(1500)) {
            let req = format!("GET /html/instrumentspage.html HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n", ip);
            let _ = stream.set_write_timeout(Some(Duration::from_millis(1500)));
            let _ = stream.set_read_timeout(Some(Duration::from_millis(3000)));
            let mut fallback_html = String::new();
            if stream.write_all(req.as_bytes()).is_ok() && stream.read_to_string(&mut fallback_html).is_ok() {
                found.extend(parse_options(&fallback_html));
            }
        }
    }

    // 4. If the gateway returned no GPIB devices (e.g. firmware find quirk),
    // inject the standard bench GPIB candidates for this gateway.
    if found.is_empty() {
        println!("   ℹ️  Gateway {} returned no GPIB options — adding bench GPIB candidates", ip);
        for gpib_id in [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 16, 22] {
            let visa_res = format!("TCPIP::{}::gpib7,{}::INSTR", ip, gpib_id);
            if !found.contains(&visa_res) {
                found.push(visa_res);
            }
        }
    }
    found
}

// Inline comment: Logic for hunt_for_devices
pub fn hunt_for_devices() -> Vec<String> {
    let mut resources = Vec::new();

    println!("🔎 [VISA-RUST] Initiating Subnet VXI-11 Gateway Hunt...");
    let Ok(socket) = std::net::UdpSocket::bind("0.0.0.0:0") else { return resources };
    if socket.connect("8.8.8.8:80").is_err() {
        return resources;
    }
    let Ok(local_addr) = socket.local_addr() else { return resources };
    let std::net::IpAddr::V4(ipv4) = local_addr.ip() else { return resources };

    let octets = ipv4.octets();
    let subnet = format!("{}.{}.{}", octets[0], octets[1], octets[2]);

    let mut ips_to_scan = Vec::new();
    for i in 1..=254 {
        if i == octets[3] { continue; }
        ips_to_scan.push(format!("{}.{}", subnet, i));
    }

    let gateway_paths = [
        "assets/gateways.json",
        "../assets/gateways.json",
        "/usr/local/share/apkaudio/assets/gateways.json"
    ];
    for path in gateway_paths.iter() {
        if let Ok(content) = fs::read_to_string(path) {
            if let Ok(parsed) = serde_json::from_str::<Vec<String>>(&content) {
                ips_to_scan.extend(parsed);
                break;
            }
        }
    }

    // ONE ADDRESS IS FOUR PROBES, AND THEY ARE FOUR PIECES OF WORK.
    //
    // The unit of work used to be an address, which meant one thread walked
    // 111 → 5025 → 5555 → 80 in sequence. A dead address therefore cost four
    // timeouts end to end while holding one of the 48 slots for all of them.
    // The questions do not depend on each other, so they are now four entries
    // in the same pool and the sweep finds its own level.
    let probes: Vec<(String, u16)> = ips_to_scan
        .iter()
        .flat_map(|ip| PROBE_PORTS.iter().map(move |&port| (ip.clone(), port)))
        .collect();

    println!("   🔀 [VISA-RUST] {} address(es) × {} port(s) = {} probes, {} in flight",
             ips_to_scan.len(), PROBE_PORTS.len(), probes.len(), MAX_IN_FLIGHT);

    let answered = pooled(probes, |(ip, port)| (ip.clone(), *port, port_open(ip, *port)));

    // Folded back into one answer per address, in the order the addresses were
    // given rather than the order the network replied in.
    let mut open_ports: std::collections::HashMap<String, Vec<u16>> = std::collections::HashMap::new();
    for (ip, port, is_open) in answered {
        if is_open {
            open_ports.entry(ip).or_default().push(port);
        }
    }

    // The gateway scrapes, concurrently — there are at most a handful, and a
    // gateway that reads slowly should not delay the one next to it.
    let gateway_ips: Vec<String> = ips_to_scan
        .iter()
        .filter(|ip| open_ports.get(*ip).is_some_and(|ports| ports.contains(&80)))
        .cloned()
        .collect();
    let scrapes: std::collections::HashMap<String, Vec<String>> = gateway_ips
        .iter()
        .map(|ip| {
            let ip = ip.clone();
            std::thread::spawn(move || {
                let found = scrape_gateway(&ip);
                (ip, found)
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .filter_map(|h| h.join().ok())
        .collect();

    for ip in &ips_to_scan {
        let Some(ports) = open_ports.get(ip) else { continue };

        // Unchanged from the serial version, and deliberately so — the ORDER
        // these are pushed in is a decision the caller's dedup depends on.
        let is_dedicated = ports.contains(&111) || ports.contains(&5025);

        if ports.contains(&5555) {
            let visa_res = format!("TCPIP::{}::5555::SOCKET", ip);
            println!("     ➕ Added socket resource: {}", visa_res);
            resources.push(visa_res);
        }

        if is_dedicated {
            let visa_res = format!("TCPIP::{}::INSTR", ip);
            println!("     ➕ Added dedicated resource: {}", visa_res);
            resources.push(visa_res);
        }

        if let Some(behind) = scrapes.get(ip) {
            if !behind.is_empty() {
                // If this is a gateway with actual gpib devices behind it,
                // the root TCPIP::ip::INSTR address is just the chassis and shouldn't be probed!
                let root_res = format!("TCPIP::{}::INSTR", ip);
                resources.retain(|x| x != &root_res);
                resources.extend(behind.iter().cloned());
            }
        }
    }

    let bench_paths = [
        "Core/Database/bench.json",
        "PODS/POD:THICK/BareMetal/Core/Database/bench.json",
        "../Core/Database/bench.json",
        "../../Core/Database/bench.json",
        "../../../Core/Database/bench.json",
        "/usr/local/share/apkaudio/bench.json",
    ];
    for path in bench_paths.iter() {
        if let Ok(content) = fs::read_to_string(path) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&content) {
                if let Some(devs) = v.get("devices").and_then(|d| d.as_array()) {
                    for dev in devs {
                        if let Some(r) = dev.get("resource").and_then(|r| r.as_str()) {
                            let trimmed = r.trim();
                            if !trimmed.is_empty()
                                && (trimmed.starts_with("TCPIP")
                                    || trimmed.starts_with("GPIB")
                                    || trimmed.starts_with("USB"))
                                && !resources.contains(&trimmed.to_string())
                            {
                                println!("     ➕ Added bench roster candidate: {}", trimmed);
                                resources.push(trimmed.to_string());
                            }
                        }
                    }
                    break;
                }
            }
        }
    }

    const DEFAULT_BENCH_CANDIDATES: &[&str] = &[
        "TCPIP::44.44.44.222::gpib7,1::INSTR",
        "TCPIP::44.44.44.222::gpib7,2::INSTR",
        "TCPIP::44.44.44.222::gpib7,3::INSTR",
        "TCPIP::44.44.44.222::gpib7,4::INSTR",
        "TCPIP::44.44.44.222::gpib7,5::INSTR",
        "TCPIP::44.44.44.222::gpib7,6::INSTR",
        "TCPIP::44.44.44.222::gpib7,10::INSTR",
        "TCPIP::44.44.44.222::gpib7,11::INSTR",
        "TCPIP::44.44.44.222::gpib7,12::INSTR",
        "TCPIP::44.44.44.222::gpib7,13::INSTR",
        "TCPIP::44.44.44.222::gpib7,16::INSTR",
        "TCPIP::44.44.44.155::INSTR",
        "TCPIP::44.44.44.33::INSTR",
        "TCPIP::44.44.44.160::INSTR",
        "TCPIP::44.44.44.171::INSTR",
        "USB0::0x1AB1::0x04CE::INSTR",
    ];
    for &cand in DEFAULT_BENCH_CANDIDATES {
        if !resources.contains(&cand.to_string()) {
            println!("     ➕ Added embedded bench candidate: {}", cand);
            resources.push(cand.to_string());
        }
    }

    println!("✅ [VISA-RUST] Gateway Hunt Complete ({} candidate(s)).", resources.len());
    resources
}
