// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! mDNS/DNS-SD discovery of VISA-reachable instruments.
//!
//! Browses the service types instruments actually advertise -- not only
//! `_lxi` and `_oca` -- and confirms which SCPI transport each advertised host
//! really speaks before reporting it.
//!
//! An advertised port is a claim, not a fact: the host is port-probed rather
//! than trusted, because instruments advertise ports they do not serve.
//!
//! All six service types share ONE listen window rather than taking a window
//! each in sequence, and the hosts that answer are probed concurrently. Six
//! sequential windows made discovery cost the sum of every timeout.

use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::time::Duration;

/// Service types worth browsing.
///
/// This used to browse only `_lxi._tcp` and `_oca._tcp`, which misses a large
/// slice of real hardware. A Rigol scope on the bench advertises itself as plain
/// **`_http._tcp`** (`rigollan._http._tcp.local.`) and was therefore invisible to
/// this path — even though the standalone DNS-SD agent saw it and the instrument
/// was listening on both VXI-11 and a raw-socket port.
///
/// `_http._tcp` is included deliberately even though HTTP is not SCPI: many LXI
/// instruments advertise only their web UI. The advertisement's value is that it
/// names a *host worth probing*; PROBE_PORTS decides what it actually speaks.
const SERVICE_TYPES: [&str; 6] = [
    "_lxi._tcp.local.",         // LXI — the standards-compliant case
    "_oca._tcp.local.",         // AES70 / OCA
    "_vxi-11._tcp.local.",      // VXI-11
    "_scpi-raw._tcp.local.",    // raw SCPI socket
    "_hislip._tcp.local.",      // HiSLIP
    "_http._tcp.local.",        // web UI only — e.g. Rigol
];

/// Instrument transports probed against every advertised host.
///
/// The advertised port is frequently NOT the control port: a scope announcing
/// `_http._tcp` on :80 still takes SCPI on 5555. Trusting the advertisement
/// produced resources that pointed at a web server.
const PROBE_PORTS: [(u16, &str); 3] = [
    (111, "INSTR"),    // VXI-11 portmapper -> TCPIP::<ip>::INSTR
    (5025, "SOCKET"),  // raw SCPI
    (5555, "SOCKET"),  // raw SCPI (Rigol and friends)
];

const PROBE_TIMEOUT: Duration = Duration::from_millis(700);

fn port_open(ip: IpAddr, port: u16) -> bool {
    TcpStream::connect_timeout(&SocketAddr::new(ip, port), PROBE_TIMEOUT).is_ok()
}

/// Turn one advertised host into the VISA resource strings it can actually serve.
///
/// The three ports are probed at the same time, not one after another. They are
/// three independent facts about one host — whether it speaks VXI-11 says
/// nothing about whether it also takes raw SCPI — and asked in sequence a host
/// that is advertised but unplugged costs three whole timeouts instead of one.
fn resources_for_host(ip: IpAddr) -> Vec<String> {
    let probes: Vec<_> = PROBE_PORTS
        .iter()
        .map(|&(port, kind)| std::thread::spawn(move || (port, kind, port_open(ip, port))))
        .collect();

    // Collected in PROBE_PORTS order, not in the order the sockets answered:
    // the caller's dedup keeps the first sighting, so VXI-11 must stay ahead of
    // the raw sockets whatever the network's timing happened to be.
    let mut out = Vec::new();
    for probe in probes {
        let Ok((port, kind, open)) = probe.join() else { continue };
        if !open {
            continue;
        }
        if kind == "INSTR" {
            // VXI-11 is addressed without a port in VISA syntax.
            out.push(format!("TCPIP::{}::INSTR", ip));
        } else {
            out.push(format!("TCPIP::{}::{}::SOCKET", ip, port));
        }
    }
    out
}

// Inline comment: Logic for discover_mdns_devices
pub fn discover_mdns_devices() -> Vec<String> {
    let mut resources: Vec<String> = Vec::new();
    let mut seen_hosts: HashSet<IpAddr> = HashSet::new();

    let mdns = match mdns_sd::ServiceDaemon::new() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("   ⚠️  [VISA mDNS] could not start service daemon: {e}");
            return resources;
        }
    };

    // Collect hosts first, probe second. One instrument commonly advertises
    // several service types (_lxi AND _http, say); probing per advertisement
    // would connect to it once per type for no benefit.
    //
    // ALL SIX QUERIES GO OUT FIRST, THEN ONE LISTENING WINDOW COVERS THEM ALL.
    //
    // This used to be six windows in a row: browse, listen 500ms, stop, next.
    // mDNS is a multicast conversation, not a request/response call — the six
    // queries do not queue on anything and the answers to all of them arrive on
    // the same wire in the same few milliseconds. Serialising the LISTENING did
    // not make the network any more orderly; it just made a silent LAN cost
    // three seconds instead of half of one, on every scan, forever.
    let mut receivers = Vec::new();
    for service_type in SERVICE_TYPES {
        match mdns.browse(service_type) {
            Ok(r) => receivers.push((service_type, r)),
            Err(_) => continue,
        }
    }

    // A budget, not an expected wait: mDNS answers arrive within tens of ms
    // on a quiet LAN. The poll is short so no one receiver can hold the window
    // while another has an answer waiting.
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_millis(500) {
        for (_, receiver) in &receivers {
            while let Ok(event) = receiver.recv_timeout(Duration::from_millis(5)) {
                if let mdns_sd::ServiceEvent::ServiceResolved(info) = event {
                    for addr in info.get_addresses() {
                        seen_hosts.insert(addr.to_ip_addr());
                    }
                }
            }
        }
    }
    for (service_type, _) in &receivers {
        let _ = mdns.stop_browse(service_type);
    }
    // SHUT DOWN, NOT DROPPED. A `ServiceDaemon` is a handle to a thread, and
    // dropping the handle leaves the thread listening to every multicast packet
    // on the host for the life of the process. This function runs once per VISA
    // scan, every five minutes, so the orchestrator was measured on 2026-09-17
    // holding 55 `mDNS_daemon` threads and spending 1.3 % of a core in them
    // (PLAN-3319.01). The receivers are finished with by here.
    let _ = mdns.shutdown();

    // Hosts probed concurrently, for the same reason the ports within a host
    // are: they are separate machines on separate cables. One television that
    // advertises and then refuses to answer used to add its full timeout to
    // every host queued behind it.
    let hosts: Vec<IpAddr> = seen_hosts
        .into_iter()
        // Loopback is not an instrument, and probing it burns the timeout budget.
        .filter(|ip| !ip.is_loopback())
        .collect();

    let probes: Vec<_> = hosts
        .into_iter()
        .map(|ip| std::thread::spawn(move || (ip, resources_for_host(ip))))
        .collect();

    for probe in probes {
        let Ok((ip, found)) = probe.join() else { continue };
        if !found.is_empty() {
            println!("   📡 [VISA mDNS] {} -> {}", ip, found.join(", "));
        }
        resources.extend(found);
    }

    resources
}
