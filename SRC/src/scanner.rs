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

fn check_vxi11_udp(ip: &str) -> Option<u16> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.set_read_timeout(Some(Duration::from_millis(200))).ok()?;
    socket.set_write_timeout(Some(Duration::from_millis(200))).ok()?;

    let mut req = Vec::with_capacity(56);
    req.extend_from_slice(&0x12345678u32.to_be_bytes()); // XID
    req.extend_from_slice(&0u32.to_be_bytes());          // CALL
    req.extend_from_slice(&2u32.to_be_bytes());          // RPC vers 2
    req.extend_from_slice(&100000u32.to_be_bytes());     // PMAPPROG
    req.extend_from_slice(&2u32.to_be_bytes());          // PMAPVERS
    req.extend_from_slice(&3u32.to_be_bytes());          // PMAPPROC_GETPORT
    req.extend_from_slice(&0u32.to_be_bytes());          // auth null
    req.extend_from_slice(&0u32.to_be_bytes());
    req.extend_from_slice(&0u32.to_be_bytes());          // verf null
    req.extend_from_slice(&0u32.to_be_bytes());
    req.extend_from_slice(&395183u32.to_be_bytes());     // DEVICE_CORE
    req.extend_from_slice(&1u32.to_be_bytes());          // vers 1
    req.extend_from_slice(&6u32.to_be_bytes());          // IPPROTO_TCP
    req.extend_from_slice(&0u32.to_be_bytes());          // port 0

    let target = format!("{}:111", ip);
    socket.send_to(&req, &target).ok()?;

    let mut buf = [0u8; 512];
    let (len, _) = socket.recv_from(&mut buf).ok()?;
    if len >= 28 {
        let port = u32::from_be_bytes([buf[len - 4], buf[len - 3], buf[len - 2], buf[len - 1]]);
        if port > 0 && port < 65536 {
            return Some(port as u16);
        }
    }
    None
}

fn port_open(ip: &str, port: u16) -> bool {
    if port == 111 && check_vxi11_udp(ip).is_some() {
        return true;
    }
    let Ok(addr) = format!("{}:{}", ip, port).parse() else { return false };
    std::net::TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).is_ok()
}

/// One HTTP GET against port 80, the whole response as text, or `None` when
/// nothing answered.
fn http_get(ip: &str, path: &str, read_timeout: Duration) -> Option<String> {
    let addr = format!("{}:80", ip).parse().ok()?;
    let mut stream = std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(1500)).ok()?;
    let _ = stream.set_write_timeout(Some(Duration::from_millis(1500)));
    let _ = stream.set_read_timeout(Some(read_timeout));
    let req = format!("GET {path} HTTP/1.1\r\nHost: {ip}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).ok()?;
    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw);
    if raw.is_empty() {
        return None;
    }
    Some(String::from_utf8_lossy(&raw).into_owned())
}

/// The E5810's bus-find page: the gateway walks its GPIB bus (about 0.2 s) and
/// lists what answered as `<select name="devices"><option>gpib7,N…`.
const FIND_PAGE: &str = "/html/instrumentspage.html?whichbutton=find&timeout=2";

/// Read a gateway's instrument page.
///
/// `None` — THIS IS NOT A GATEWAY. The page has no `<select name="devices">`,
/// which is what every web server that is not an E5810 returns: a 33220A's own
/// page, a Chromecast, a router. Only a page carrying that select is a LAN/GPIB
/// gateway, and only a gateway may have `gpibN,M` resources minted for it.
///
/// `Some(list)` — a gateway, and the GPIB devices its bus find reported (empty
/// is possible: a listen-only instrument never answers the find).
pub fn parse_gateway_page(html: &str) -> Option<Vec<String>> {
    let select = regex::Regex::new(r#"(?is)<select[^>]*\bname\s*=\s*["']?devices["']?[^>]*>(.*?)</select>"#).ok()?;
    let body = select.captures(html)?.get(1)?.as_str().to_string();
    let option = regex::Regex::new(r"(?i)<option[^>]*>\s*([A-Za-z0-9,]+)").ok()?;
    let address = regex::Regex::new(r"(?i)^gpib\d+,\d+(,\d+)?$").ok()?;
    let mut found: Vec<String> = Vec::new();
    for cap in option.captures_iter(&body) {
        let name = cap[1].trim().to_string();
        if address.is_match(&name) && !found.contains(&name) {
            found.push(name);
        }
    }
    if bus_is_dark(&found) {
        return Some(Vec::new());
    }
    Some(found)
}

/// ⚠️ EVERY ADDRESS LISTED MEANS NOTHING IS ON. An E5810 whose bus has no
/// powered instrument answers its own Find with every primary address,
/// `gpib7,0` … `gpib7,30` (all but its own) — the lines float and everything
/// "responds". Read literally that is 30 instruments; it is zero. Measured on
/// this bench: the list went from six to thirty when the bench was off, and
/// back to one (`gpib7,4`) with one meter on.
pub const DARK_BUS_LISTENERS: usize = 30;

///
/// COUNTED BY PRIMARY ADDRESS. A frame lists one entry per slot at SECONDARY
/// addresses (`gpib7,30,0` … `gpib7,30,7` — an HP 66000A and its modules), so
/// a lit bus of ten boxes can list eighteen names; counting names would call
/// a busy bus dark the day one more frame was plugged in.
pub fn bus_is_dark(listed: &[String]) -> bool {
    let mut primaries: Vec<&str> = listed
        .iter()
        .filter_map(|n| n.split(',').nth(1))
        .collect();
    primaries.sort();
    primaries.dedup();
    primaries.len() >= DARK_BUS_LISTENERS
}

/// Ask a host, NOW, whether it is a LAN/GPIB gateway and what is on its bus.
/// See [`parse_gateway_page`] for the two answers; `None` also covers a host
/// that did not answer HTTP at all.
pub fn gateway_listing(ip: &str) -> Option<Vec<String>> {
    gateway_answer(ip).ok().flatten()
}

/// The same question, keeping "did not answer" apart from "is not a gateway".
/// `Err(())` — no HTTP answer after two tries. That is NOT evidence the host
/// is not a gateway: a busy E5810 (two probers on its one bus) misses a page
/// fetch, and treating that as "not a gateway" dropped all six instruments
/// behind .222 from a scan whose own gateway hunt found them seconds later.
pub fn gateway_answer(ip: &str) -> Result<Option<Vec<String>>, ()> {
    for _ in 0..2 {
        if let Some(html) = http_get(ip, FIND_PAGE, Duration::from_millis(4000)) {
            return Ok(parse_gateway_page(&html));
        }
    }
    Err(())
}

/// [`gateway_listing`] for several hosts at once, one thread each (a handful).
pub fn gateway_listings(hosts: &[String]) -> std::collections::HashMap<String, Option<Vec<String>>> {
    let mut uniq: Vec<String> = Vec::new();
    for h in hosts {
        let h = h.to_ascii_lowercase();
        if !uniq.contains(&h) {
            uniq.push(h);
        }
    }
    gateway_answers(&uniq).into_iter().map(|(h, a)| (h, a.ok().flatten())).collect()
}

/// [`gateway_answer`] for several hosts at once, one thread each.
pub fn gateway_answers(hosts: &[String]) -> std::collections::HashMap<String, Result<Option<Vec<String>>, ()>> {
    hosts
        .iter()
        .cloned()
        .map(|h| std::thread::spawn(move || { let a = gateway_answer(&h); (h, a) }))
        .collect::<Vec<_>>()
        .into_iter()
        .filter_map(|t| t.join().ok())
        .collect()
}

/// `(host, "gpib7,10")` for a resource addressed THROUGH a gateway
/// (`TCPIP::<host>::gpibN,M[,S]::INSTR`), `None` for anything else.
pub fn gpib_behind_gateway(resource: &str) -> Option<(String, String)> {
    let parts: Vec<&str> = resource.split("::").collect();
    if parts.len() < 3 || !parts[0].to_ascii_uppercase().starts_with("TCPIP") {
        return None;
    }
    let device = parts[2].trim();
    if device.to_ascii_lowercase().starts_with("gpib") && device.contains(',') {
        Some((parts[1].to_ascii_lowercase(), device.to_ascii_lowercase()))
    } else {
        None
    }
}

/// May this resource be probed at all, given what the gateways said NOW?
///
/// A `gpibN,M` resource is only real on a host that is a gateway. A LAN
/// instrument that speaks VXI-11 answers ANY device name — the 33220A at .33
/// answered `gpib7,1` as itself and was published as a GPIB instrument at an
/// address it never had. Every other resource form passes untouched.
pub fn gateway_backed(
    resource: &str,
    listings: &std::collections::HashMap<String, Option<Vec<String>>>,
) -> bool {
    match gpib_behind_gateway(resource) {
        None => true,
        Some((host, _)) => matches!(listings.get(&host), Some(Some(_))),
    }
}

/// Drop every `gpibN,M` candidate whose host is not a gateway this moment,
/// asking the hosts not already in `known`. Returns what was kept.
pub fn keep_gateway_backed(
    resources: Vec<String>,
    known: &mut std::collections::HashMap<String, Option<Vec<String>>>,
) -> Vec<String> {
    let mut unknown: Vec<String> = resources
        .iter()
        .filter_map(|r| gpib_behind_gateway(r).map(|(h, _)| h))
        .filter(|h| !known.contains_key(h))
        .collect();
    unknown.sort();
    unknown.dedup();
    // Hosts that did not answer at all: their remembered resources stay as
    // hints to TRY — `*IDN?` still has to confirm each one — and they are
    // left out of `known` so the next caller asks again.
    let mut unanswered: std::collections::HashSet<String> = Default::default();
    for (host, answer) in gateway_answers(&unknown) {
        match answer {
            Ok(listing) => {
                known.insert(host, listing);
            }
            Err(()) => {
                unanswered.insert(host);
            }
        }
    }
    resources
        .into_iter()
        .filter(|r| {
            let keep = gateway_backed(r, known)
                || gpib_behind_gateway(r).is_some_and(|(h, _)| unanswered.contains(&h));
            if !keep {
                println!("     ➖ Dropped {r}: its host is not a LAN/GPIB gateway (no bus-find page)");
            }
            keep
        })
        .collect()
}

/// The `gpibN,M` candidates to mint for one host, from what its page said.
///
/// Not a gateway (`None`): NONE. Guessing addresses behind a host that is not a
/// gateway is how a LAN instrument that answers any device name was published
/// under fifteen fake GPIB resources.
///
/// A gateway whose find listed devices: exactly those. A gateway whose find
/// listed nothing (a firmware find quirk, or a bus of listen-only units): the
/// standard bench addresses, each of which must still answer `*IDN?` itself.
pub fn gateway_candidates(ip: &str, listing: Option<&[String]>) -> Vec<String> {
    // The gateway's Find is the truth about its bus. An empty list is "nothing
    // is on", not "guess": walking fifteen guessed addresses on a dark bus is
    // fifteen timeouts on the one bus, for instruments that are switched off.
    let Some(listing) = listing else { return Vec::new() };
    listing.iter().map(|d| format!("TCPIP::{ip}::{d}::INSTR")).collect()
}

/// Ask an address that answered on port 80 whether it is a gateway, and which
/// GPIB interfaces sit behind it. `None` when it is not a gateway.
///
/// Kept off the probe pool on purpose: this is a request/response conversation
/// with generous read timeouts, not a connect, and there are only ever a
/// handful of them.
fn scrape_gateway(ip: &str) -> Option<Vec<String>> {
    let mut listing = gateway_listing(ip)?;
    println!("   👉 {} is a LAN/GPIB gateway ({} device(s) on its bus find)", ip, listing.len());
    if listing.is_empty() {
        // A gateway holding a stuck VXI-11 lock finds nothing. Expire the
        // locks — only now that the host is KNOWN to be a gateway; this used
        // to be sent to every web server on the subnet — and ask once more.
        let _ = http_get(ip, "/html/instrumentspage.html?whichbutton=toexpire", Duration::from_millis(1500));
        listing = gateway_listing(ip).unwrap_or_default();
    }
    let found = gateway_candidates(ip, Some(&listing));
    for r in &found {
        println!("     ➕ Added gateway resource: {}", r);
    }
    Some(found)
}

// Inline comment: Logic for hunt_for_devices
pub fn hunt_for_devices() -> Vec<String> {
    let mut resources: Vec<String> = Vec::new();

    println!("🔎 [VISA-RUST] Initiating Subnet VXI-11 Gateway Hunt...");
    let Ok(socket) = std::net::UdpSocket::bind("0.0.0.0:0") else { return resources };
    if socket.connect("8.8.8.8:80").is_err() {
        return resources;
    }
    let Ok(local_addr) = socket.local_addr() else { return resources };
    let std::net::IpAddr::V4(ipv4) = local_addr.ip() else { return resources };

    let octets = ipv4.octets();
    let subnet = format!("{}.{}.{}", octets[0], octets[1], octets[2]);

    let mut subnets = vec![subnet];
    for default_sub in ["192.168.1", "192.168.0", "192.168.32"] {
        let s = default_sub.to_string();
        if !subnets.contains(&s) {
            subnets.push(s);
        }
    }

    let mut ips_to_scan = Vec::new();
    for sub in &subnets {
        for i in 1..=254 {
            if sub == &format!("{}.{}.{}", octets[0], octets[1], octets[2]) && i == octets[3] {
                continue;
            }
            ips_to_scan.push(format!("{}.{}", sub, i));
        }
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
    let scrapes: std::collections::HashMap<String, Option<Vec<String>>> = gateway_ips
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
        if ports.contains(&5555) {
            let visa_res = format!("TCPIP::{}::5555::SOCKET", ip);
            println!("     ➕ Added socket resource: {}", visa_res);
            resources.push(visa_res);
        }

        // VXI-11 when the host has a portmapper (111); a RAW SCPI SOCKET when
        // it only has 5025. `TCPIP::ip::INSTR` IS VXI-11 — it rides port 111 —
        // so offering it to a 5025-only instrument (a 33220A, say) probed the
        // one door that host does not have, got no identity back every scan,
        // and left an Agilent that answers ping out of the VISA list.
        if ports.contains(&111) {
            let visa_res = format!("TCPIP::{}::INSTR", ip);
            println!("     ➕ Added dedicated resource: {}", visa_res);
            resources.push(visa_res);
        } else if ports.contains(&5025) {
            let visa_res = format!("TCPIP::{}::5025::SOCKET", ip);
            println!("     ➕ Added socket resource: {}", visa_res);
            resources.push(visa_res);
        }

        // A host that speaks a raw SCPI socket is an instrument, not a
        // gateway, whatever its web page says.
        if ports.contains(&5555) {
            continue;
        }
        if let Some(Some(behind)) = scrapes.get(ip) {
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

    // Every remembered or embedded `gpibN,M` candidate is a hint, not a fact:
    // it survives only if its host is a gateway NOW. What the sweep already
    // scraped is reused; any other host is asked once.
    let mut listings: std::collections::HashMap<String, Option<Vec<String>>> = scrapes
        .iter()
        .map(|(ip, found)| {
            let listing = found.as_ref().map(|f| {
                f.iter().filter_map(|r| gpib_behind_gateway(r).map(|(_, d)| d)).collect()
            });
            (ip.to_ascii_lowercase(), listing)
        })
        .collect();
    let resources = keep_gateway_backed(resources, &mut listings);

    println!("✅ [VISA-RUST] Gateway Hunt Complete ({} candidate(s)).", resources.len());
    resources
}

#[cfg(test)]
mod gateway_tests {
    use super::*;
    use std::collections::HashMap;

    const E5810_FIND: &str = r#"<html><body><form>
        <select name="devices" size="8">
          <option>gpib7,5
          <option selected>gpib7,6
          <option>COM1,1
          <option>gpib7,30,4
        </select>
        <select name="timeout"><option>2<option>5</select>
        </form></body></html>"#;

    #[test]
    fn only_a_page_with_the_devices_select_is_a_gateway() {
        assert_eq!(
            parse_gateway_page(E5810_FIND),
            Some(vec!["gpib7,5".to_string(), "gpib7,6".into(), "gpib7,30,4".into()])
        );
        // A gateway whose find listed nothing is still a gateway.
        assert_eq!(parse_gateway_page(r#"<select name="devices"></select>"#), Some(vec![]));
        // An instrument's own web page (options, but no devices select) and a
        // Chromecast's 404 are NOT gateways.
        let fg_page = r#"<html><select name="lang"><option>English<option>gpib7</select></html>"#;
        assert_eq!(parse_gateway_page(fg_page), None);
        assert_eq!(parse_gateway_page("HTTP/1.1 404 Not Found\r\n\r\n"), None);
    }

    #[test]
    fn gpib_candidates_are_minted_only_for_gateways() {
        // The 33220A at .33 answers HTTP but is not a gateway: nothing.
        assert!(gateway_candidates("44.44.44.33", None).is_empty());
        // A gateway with a listing: exactly the listing, no guesses.
        let listed = vec!["gpib7,5".to_string(), "gpib7,6".to_string()];
        assert_eq!(
            gateway_candidates("44.44.44.222", Some(&listed)),
            vec!["TCPIP::44.44.44.222::gpib7,5::INSTR", "TCPIP::44.44.44.222::gpib7,6::INSTR"]
        );
        // A gateway whose find came back empty: nothing is on. No guesses.
        assert!(gateway_candidates("44.44.44.222", Some(&[])).is_empty());
    }

    #[test]
    fn every_address_listed_is_a_dark_bus() {
        let options: String = (0..=30).filter(|a| *a != 21)
            .map(|a| format!("<option style=\"font-family:monospace\">gpib7,{a}\n")).collect();
        let html = format!("<select name=\"devices\" size=\"14\"><option>COM1,488\n{options}</select>");
        assert_eq!(parse_gateway_page(&html), Some(vec![]));
        let six = "<select name=\"devices\"><option>gpib7,2<option>gpib7,4</select>";
        assert_eq!(parse_gateway_page(six).unwrap().len(), 2);
    }

    /// The listing this bench's E5810 gives: ten boxes, one of them a frame at
    /// 30 with eight slots. Eighteen names, a lit bus, every name kept.
    #[test]
    fn a_frame_s_secondary_addresses_are_listed_and_not_a_dark_bus() {
        let names = "gpib7,2 gpib7,4 gpib7,5 gpib7,6 gpib7,10 gpib7,11 gpib7,16 gpib7,22 gpib7,23 \
                     gpib7,30,0 gpib7,30,1 gpib7,30,2 gpib7,30,3 gpib7,30,4 gpib7,30,5 gpib7,30,6 gpib7,30,7";
        let options: String = names.split_whitespace().map(|n| format!("<option>{n}\n")).collect();
        let html = format!("<select name=\"devices\"><option>COM1,488\n{options}</select>");
        let listed = parse_gateway_page(&html).unwrap();
        assert_eq!(listed.len(), 17);
        assert!(listed.contains(&"gpib7,30,7".to_string()));
        assert!(!bus_is_dark(&listed));
        let with_frame: Vec<String> = (0..30).map(|a| format!("gpib7,{a}")).chain(["gpib7,30,0".to_string()]).collect();
        assert!(bus_is_dark(&with_frame), "thirty-one primaries is still every address floating");
    }

    #[test]
    fn remembered_gpib_resources_need_a_live_gateway() {
        let mut listings: HashMap<String, Option<Vec<String>>> = HashMap::new();
        listings.insert("44.44.44.222".into(), Some(vec!["gpib7,5".into()]));
        listings.insert("44.44.44.33".into(), None);
        listings.insert("44.44.44.155".into(), None);
        // Real gateway: kept, listed or not (a listen-only unit is never listed).
        assert!(gateway_backed("TCPIP::44.44.44.222::gpib7,5::INSTR", &listings));
        assert!(gateway_backed("TCPIP::44.44.44.222::gpib7,10::INSTR", &listings));
        // A LAN instrument answering any device name: dropped.
        assert!(!gateway_backed("TCPIP::44.44.44.33::gpib7,1::INSTR", &listings));
        assert!(!gateway_backed("TCPIP::44.44.44.155::gpib7,1::INSTR", &listings));
        // A host nobody asked about is not a gateway either.
        assert!(!gateway_backed("TCPIP::10.0.0.9::gpib0,3::INSTR", &listings));
        // Everything that is not addressed through a gateway passes.
        assert!(gateway_backed("TCPIP::44.44.44.33::INSTR", &listings));
        assert!(gateway_backed("TCPIP::44.44.44.33::5555::SOCKET", &listings));
        assert!(gateway_backed("USB0::0x1AB1::0x04CE::INSTR", &listings));
        assert!(gateway_backed("GPIB0::10::INSTR", &listings));
    }

    #[test]
    fn the_gateway_part_of_a_resource() {
        assert_eq!(gpib_behind_gateway("TCPIP::44.44.44.222::gpib7,10::INSTR"),
                   Some(("44.44.44.222".into(), "gpib7,10".into())));
        assert_eq!(gpib_behind_gateway("TCPIP0::44.44.44.111::GPIB7,30,4::INSTR"),
                   Some(("44.44.44.111".into(), "gpib7,30,4".into())));
        assert_eq!(gpib_behind_gateway("TCPIP::44.44.44.222::gpib7"), None);
        assert_eq!(gpib_behind_gateway("TCPIP::44.44.44.33::INSTR"), None);
        assert_eq!(gpib_behind_gateway("GPIB0::10::INSTR"), None);
    }
}
