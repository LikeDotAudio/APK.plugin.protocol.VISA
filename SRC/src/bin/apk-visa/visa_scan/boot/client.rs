// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The scanner's own bus client, and the plain thread that drains it.

/// Connect (runner session, role `scanner`) and drain the connection on its own OS
/// thread (rumqttc's sync iterator blocks).
pub(in crate::visa_scan) fn connect(host: &str, port: u16) -> rumqttc::Client {
    // The runner's session constructor (W02): credentials, keep-alive 30 s,
    // a per-process client id (was the fixed `apkaudio-visa-scanner`).
    let (mqtt_client, mut mqtt_connection) =
        apk_plugin_runner::session::Session::new("visa", "scanner").to(host, port).capacity(10).connect();

    std::thread::spawn(move || {
        apkaudio_contracts::broker_backoff::drain(
            "visa-scanner",
            mqtt_connection.iter(),
            |e| matches!(e, rumqttc::ConnectionError::ConnectionRefused(_)),
            |_| {},
        );
    });
    mqtt_client
}
