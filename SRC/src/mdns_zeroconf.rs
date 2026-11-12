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
//! Every service type shares ONE listen window rather than taking a window
//! each in sequence, and the hosts that answer are probed concurrently. Six
//! sequential windows made discovery cost the sum of every timeout. The types,
//! the window and the ports are `config.ini`'s (`mdns_*`, `socket_ports`).

use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr, TcpStream};

use crate::settings::settings;

// THE SERVICE TYPES ARE `config.ini`'s (`mdns_service_types`), and so are the
// window and the ports. Why the list is as wide as it is:
//
// This used to browse only `_lxi._tcp` and `_oca._tcp`, which misses a large
// slice of real hardware. A Rigol scope on the bench advertises itself as plain
// **`_http._tcp`** (`rigollan._http._tcp.local.`) and was therefore invisible to
// this path — even though the standalone DNS-SD agent saw it and the instrument
// was listening on both VXI-11 and a raw-socket port.
//
// `_http._tcp` is included deliberately even though HTTP is not SCPI: many LXI
// instruments advertise only their web UI. The advertisement's value is that it
// names a *host worth probing*; the probed ports decide what it actually speaks.

/// Instrument transports probed against every advertised host: the VXI-11
/// portmapper (`TCPIP::<ip>::INSTR`), then every raw SCPI port
/// (`TCPIP::<ip>::<port>::SOCKET`).
///
/// The advertised port is frequently NOT the control port: a scope announcing
/// `_http._tcp` on :80 still takes SCPI on 5555. Trusting the advertisement
/// produced resources that pointed at a web server.
fn probe_ports() -> Vec<(u16, bool)> {
    let s = settings();
    let mut ports = vec![(s.portmapper_port, true)];
    for p in s.socket_fallback_ports.iter().chain(&s.socket_ports) {
        if !ports.iter().any(|(q, _)| q == p) {
            ports.push((*p, false));
        }
    }
    ports
}

fn port_open(ip: IpAddr, port: u16) -> bool {
    TcpStream::connect_timeout(&SocketAddr::new(ip, port), settings().mdns_probe_timeout).is_ok()
}

/// Turn one advertised host into the VISA resource strings it can actually serve.
///
/// The ports are probed at the same time, not one after another. They are
/// independent facts about one host — whether it speaks VXI-11 says nothing
/// about whether it also takes raw SCPI — and asked in sequence a host that is
/// advertised but unplugged costs every timeout instead of one.
fn resources_for_host(ip: IpAddr) -> Vec<String> {
    let probes: Vec<_> = probe_ports()
        .into_iter()
        .map(|(port, vxi11)| std::thread::spawn(move || (port, vxi11, port_open(ip, port))))
        .collect();

    // Collected in probe order, not in the order the sockets answered: the
    // caller's dedup keeps the first sighting, so VXI-11 must stay ahead of the
    // raw sockets whatever the network's timing happened to be.
    let mut out = Vec::new();
    for probe in probes {
        let Ok((port, vxi11, open)) = probe.join() else { continue };
        if !open {
            continue;
        }
        if vxi11 {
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
            apk_plugin_runner::elog!(warn, "   ⚠️  [VISA mDNS] could not start service daemon: {e}");
            return resources;
        }
    };

    // Collect hosts first, probe second. One instrument commonly advertises
    // several service types (_lxi AND _http, say); probing per advertisement
    // would connect to it once per type for no benefit.
    //
    // EVERY QUERY GOES OUT FIRST, THEN ONE LISTENING WINDOW COVERS THEM ALL.
    //
    // This used to be six windows in a row: browse, listen 500ms, stop, next.
    // mDNS is a multicast conversation, not a request/response call — the six
    // queries do not queue on anything and the answers to all of them arrive on
    // the same wire in the same few milliseconds. Serialising the LISTENING did
    // not make the network any more orderly; it just made a silent LAN cost
    // three seconds instead of half of one, on every scan, forever.
    let mut receivers = Vec::new();
    let s = settings();
    for service_type in &s.mdns_service_types {
        match mdns.browse(service_type) {
            Ok(r) => receivers.push((service_type.as_str(), r)),
            Err(_) => continue,
        }
    }

    // A budget, not an expected wait: mDNS answers arrive within tens of ms
    // on a quiet LAN. The poll is short so no one receiver can hold the window
    // while another has an answer waiting.
    let start = std::time::Instant::now();
    while start.elapsed() < s.mdns_window {
        for (_, receiver) in &receivers {
            while let Ok(event) = receiver.recv_timeout(s.mdns_poll) {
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
