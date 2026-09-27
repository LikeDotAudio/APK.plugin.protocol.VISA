// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The sweep: every candidate resource listed, filtered, and probed — except
//! serial, which is handed back for the hunter.

use std::collections::HashMap;

use crate::visa::{probe_idn_by_host, scan_log};

use super::Pass;

/// List, filter against this pass's gateway listings, drop what the warm
/// start already asked, partition ASRL out, and probe the rest.
///
/// Returns the serial resources and the gateway listings as they now stand.
pub(super) async fn sweep(
    mqtt_client: &rumqttc::Client,
    pass: &mut Pass,
    warm: &[String],
    gateway_listings: HashMap<String, Option<Vec<String>>>,
) -> (Vec<String>, HashMap<String, Option<Vec<String>>>) {
    let devices = tokio::task::spawn_blocking(|| {
        apkaudio_visa::scan_for_devices::list_resources()
    }).await.unwrap_or_default();
    // The sweep already filtered its own gpib candidates; the same rule is
    // applied here once more against this pass's listings, which is also
    // what the declared instruments below are judged by.
    let (devices, listings) = tokio::task::spawn_blocking(move || {
        let mut listings = gateway_listings;
        let kept = apkaudio_visa::scanner::keep_gateway_backed(devices, &mut listings);
        (kept, listings)
    }).await.unwrap_or_default();
    let gateway_listings = listings;

    // Anything the warm start already identified is not asked twice.
    let already: std::collections::HashSet<&String> = warm.iter().collect();
    let devices: Vec<String> = devices.into_iter().filter(|d| !already.contains(d)).collect();

    // ASRL never goes through the `*IDN?` probe lanes: pyvisa opened a
    // serial port at its 9600-8N1 default and asked once, so an instrument
    // on any other line settings came back a confident "no identity". The
    // hunter below negotiates baud, framing and flow control instead (or
    // uses the declared settings), and publishes a row either way — see
    // serial_publish.
    let (serial, devices): (Vec<String>, Vec<String>) =
        devices.into_iter().partition(|d| d.starts_with("ASRL"));

    scan_log(mqtt_client, "info", format!("Found {} candidate resource(s); probing *IDN?…", devices.len()));
    pass.attribute(mqtt_client, probe_idn_by_host(devices).await);
    (serial, gateway_listings)
}
