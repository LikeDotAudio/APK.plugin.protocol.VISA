// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Reading back what the broker retains under `…/visa/Device/#`: the prefixes,
//! the last resource of each, and each whole document.

use apkaudio_visa::settings::settings;

/// Collect the device-topic prefixes already retained on the broker.
///
/// MQTT has no "delete by wildcard": clearing retained state requires publishing
/// an empty payload to each exact topic. So to tidy up after a previous run we
/// must first find out what that run left behind.
///
/// Subscribes to the device wildcard, drains retained deliveries for a short
/// window, and returns the distinct `.../<Category>/<Model>/<DevN>` prefixes.
pub(super) fn harvest_retained_device_prefixes(host: &str, port: u16) -> Vec<String> {
    harvest_retained_devices(host, port).into_keys().collect()
}

/// The same sweep, keeping the `resource` each device was last reachable at.
///
/// THE BUS IS ALREADY THE MEMORY. `resource` is one of the fourteen retained
/// device keys, so the address every instrument answered on last time has been
/// sitting on the broker across every restart — and this function threw it
/// away, returning only the topic prefixes it needed for the cleanup.
///
/// Keeping it is what lets a scan start with "we found this here last time,
/// check there first" instead of walking 254 addresses to rediscover a bench
/// that has not moved. No new file, no cache to go stale, and it works for a
/// second machine attaching to the same broker: whatever the bus remembers is
/// what the next scan starts from.
///
/// An empty string is a real value here and means the prefix is known but the
/// address is not — a device adopted from a run whose `resource` had already
/// been cleared. The caller filters those; it must not probe "".
pub(super) fn harvest_retained_devices(host: &str, port: u16) -> std::collections::HashMap<String, String> {
    harvest_retained_documents(host, port)
        .into_iter()
        .map(|(prefix, (resource, _))| (prefix, resource))
        .collect()
}

/// The same sweep, keeping each device's whole document as well, so the boot
/// can hold it to the trust window (see `device_doc::adopt`). `None` for a
/// device known only from legacy per-field leaves.
pub(crate) fn harvest_retained_documents(
    host: &str,
    port: u16,
) -> std::collections::HashMap<String, (String, Option<serde_json::Map<String, serde_json::Value>>)> {
    use std::collections::HashMap;

    let mut opts = rumqttc::MqttOptions::new("apkaudio-visa-retained-harvest", host, port);
    opts.set_keep_alive(std::time::Duration::from_secs(5));
    // The device tree carries retained readings past the 10 KB default; one
    // of them used to drop this connection and end the harvest a third in.
    let max = settings().mqtt_max_packet_bytes;
    opts.set_max_packet_size(max, max);
    if let Some((username, password)) = apkaudio_contracts::broker_auth::credentials() {
        opts.set_credentials(username, password);
    }
    let (client, mut connection) = rumqttc::Client::new(opts, 64);
    // DONE WHEN THE MARKER COMES BACK, NOT WHEN A CLOCK SAYS SO. A fixed 1.5 s
    // window adopted 19 of ~30 retained documents on a busy broker, and the
    // ones it missed were never cleaned up or warm-started. The broker sends a
    // subscription's retained documents before anything published after that
    // subscribe, so a marker published once both SUBACKs are in arrives after
    // the last of them. `harvest_ceiling_ms` only bounds a broker that never
    // returns it.
    let marker = apkaudio_visa::bus_topics::harvest_marker(&format!("{}-{}", std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)));
    let device_root = apkaudio_visa::bus_topics::device_root();
    if client
        .subscribe(apkaudio_visa::bus_topics::device_tree(), rumqttc::QoS::AtLeastOnce)
        .and_then(|_| client.subscribe(marker.as_str(), rumqttc::QoS::AtLeastOnce))
        .is_err()
    {
        return HashMap::new();
    }

    let mut prefixes: HashMap<String, (String, Option<serde_json::Map<String, serde_json::Value>>)> = HashMap::new();
    let ceiling = std::time::Instant::now() + settings().harvest_ceiling;
    let mut subacks = 0;
    for notification in connection.iter() {
        if std::time::Instant::now() > ceiling {
            eprintln!("   ⚠️ [VISA AGENT] retained harvest hit its ceiling before the marker returned — {} adopted", prefixes.len());
            break;
        }
        if let Ok(rumqttc::Event::Incoming(rumqttc::Packet::SubAck(_))) = notification {
            subacks += 1;
            if subacks == 2 {
                let _ = client.publish(marker.as_str(), rumqttc::QoS::AtLeastOnce, false, "1");
            }
            continue;
        }
        if let Ok(rumqttc::Event::Incoming(rumqttc::Packet::Publish(p))) = notification {
            if p.topic == marker {
                break;
            }
            // Only retained deliveries describe prior state; live traffic during
            // the window is somebody else's business.
            if !p.retain || p.payload.is_empty() {
                continue;
            }
            // .../Device/<Category>/<Model>/<DevN>  carrying the device document.
            if let Some(doc) = apkaudio_bench::device_doc::parse(&p.payload) {
                if p.topic.split('/').count() == 8 {
                    let resource = apkaudio_bench::device_doc::text(&doc, "resource");
                    prefixes.insert(p.topic.clone(), (resource.trim().chars().take(200).collect(), Some(doc)));
                }
                continue;
            }
            // LEGACY: .../Device/<Category>/<Model>/<DevN>/<key>  ->  strip <key>.
            // Still read, so the first boot after the migration adopts — and
            // then wipes — the old per-field rows.
            if let Some((prefix, key)) = p.topic.rsplit_once('/') {
                if prefix.contains("/Device/") && prefix != device_root {
                    let entry = prefixes.entry(prefix.to_string()).or_default();
                    if key == "resource" {
                        // Clipped and trimmed: this becomes an address the probe
                        // connects to, and it arrived off a broker.
                        entry.0 = String::from_utf8_lossy(&p.payload).trim().chars().take(200).collect();
                    }
                }
            }
        }
    }
    let _ = client.disconnect();
    prefixes
}
