// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Run the serial discovery engine once, by hand, and print what it found.
//!
//! The orchestrator runs this same `hunt()` on a schedule and publishes the
//! result. This binary exists for the case the bus cannot help with: a cable
//! that is being wired RIGHT NOW, where the question is "did that change
//! anything" and the answer has to come back in seconds rather than at the next
//! scan.
//!
//!     cargo run -p apkaudio-visa --example serial_probe
//!
//! It changes no instrument state, ever.
//!
//! By default it writes nothing to MQTT either. Given a topic root it will
//! publish the rows the orchestrator would publish:
//!
//!     cargo run -p apkaudio-visa --example serial_probe -- APK.audio/Scratch/serial
//!
//! The broker is the runner's: `MQTT_HOST` / `MQTT_PORT` (loopback defaults),
//! or `--mqtt host:port` to point at another one:
//!
//!     cargo run -p apkaudio-visa --example serial_probe -- --mqtt 10.0.0.5:1883 APK.audio/Scratch/serial
//!
//! Use a SCRATCH root. Publishing to the live
//! `APK.audio/System/Protocols/visa` tree from here is publishing half a scan:
//! the per-scan cleanup that clears departed devices does not run, so rows land
//! that nothing will ever retract.

/// `--mqtt host[:port]` from the command line, else the runner's
/// `MQTT_HOST` / `MQTT_PORT` — never a literal broker (audit RP-08).
fn broker(args: &mut Vec<String>) -> (String, u16) {
    let (mut host, mut port) = apk_plugin_runner::broker_address();
    if let Some(i) = args.iter().position(|a| a == "--mqtt") {
        args.remove(i);
        if i < args.len() {
            let value = args.remove(i);
            match value.rsplit_once(':') {
                Some((h, p)) if p.parse::<u16>().is_ok() => {
                    host = h.to_string();
                    port = p.parse().unwrap_or(port);
                }
                _ => host = value,
            }
        }
    }
    (host, port)
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let (mqtt_host, mqtt_port) = broker(&mut args);
    let publish_root = args.into_iter().next();
    let findings = apkaudio_visa::serial_hunter::hunt();

    if findings.is_empty() {
        println!("\nNo real serial ports on this machine.");
        return;
    }

    println!("\n{} port(s):\n", findings.len());
    for f in &findings {
        println!("  {}", f.resource);
        println!("    status    {}", f.status.as_str());
        if let Some(usb) = &f.usb {
            println!("    adapter   {}", usb.describe());
            if !usb.serial.is_empty() {
                println!("    usb sn    {}", usb.serial);
            }
        }
        println!("    lines     {}", f.line.summary());
        if let Some(s) = &f.settings {
            println!("    settings  {}", s.label());
        }
        if let Some(idn) = &f.idn {
            println!("    identity  {}", idn.raw);
        }
        println!("    evidence  {}", f.evidence);
        println!();
    }

    let Some(root) = publish_root else { return };

    // The same rows_for() the orchestrator calls, so what lands here is what
    // would land there — this is the point of the flag.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let rows = apkaudio_visa::serial_publish::rows_for(findings, now);

    let mut options = rumqttc::MqttOptions::new("apkaudio-serial-probe", mqtt_host, mqtt_port);
    options.set_keep_alive(std::time::Duration::from_secs(10));
    if let Some((user, pass)) = apkaudio_contracts::broker_auth::credentials() {
        options.set_credentials(user, pass);
    }
    let (client, mut connection) = rumqttc::Client::new(options, 10);
    std::thread::spawn(move || {
        apkaudio_contracts::broker_backoff::drain(
            "visa-serial-probe",
            connection.iter(),
            |e| matches!(e, rumqttc::ConnectionError::ConnectionRefused(_)),
            |_| {},
        );
    });

    let mut published = 0;
    for row in &rows {
        let prefix = row.topic_prefix.replace(&apkaudio_visa::bus_topics::device_root(), &format!("{root}/Device"));
        for (key, value) in &row.fields {
            let _ = client.publish(
                format!("{prefix}/{key}"),
                rumqttc::QoS::AtLeastOnce,
                true,
                value.clone().into_bytes(),
            );
            published += 1;
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(1500));
    println!("published {published} retained topic(s) under {root}");
}
