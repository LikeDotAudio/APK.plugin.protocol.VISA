// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The scanner's own bus client, and the plain thread that drains it.

/// Connect as `apkaudio-visa-scanner` and drain the connection on its own OS
/// thread (rumqttc's sync iterator blocks).
pub(in crate::visa_scan) fn connect(host: &str, port: u16) -> rumqttc::Client {
    let mut mqttoptions = rumqttc::MqttOptions::new("apkaudio-visa-scanner", host, port);
    mqttoptions.set_keep_alive(std::time::Duration::from_secs(30));
    if let Some((username, password)) = apkaudio_contracts::broker_auth::credentials() {
        mqttoptions.set_credentials(username, password);
    }
    let (mqtt_client, mut mqtt_connection) = rumqttc::Client::new(mqttoptions, 10);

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
