// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
use rumqttc::{Client, MqttOptions, QoS};
use std::time::Duration;

pub struct MqttPublisher {
    client: Client,
}

impl MqttPublisher {
    pub fn new(broker_ip: &str, port: u16) -> Self {
        let mut mqttoptions = MqttOptions::new("apkaudio-visa-publisher", broker_ip, port);
        mqttoptions.set_keep_alive(Duration::from_secs(5));
        if let Some((username, password)) = apkaudio_contracts::broker_auth::credentials() {
            mqttoptions.set_credentials(username, password);
        }
        
        let (client, mut connection) = Client::new(mqttoptions, 10);
        
        std::thread::spawn(move || {
            apkaudio_contracts::broker_backoff::drain(
                "visa-publisher",
                connection.iter(),
                |e| matches!(e, rumqttc::ConnectionError::ConnectionRefused(_)),
                |_| {},
            );
        });
        
        Self { client }
    }
    
    /// `dev` is `apkaudio_bench::dev_id::dev_id(resource, serial)` — the
    /// instrument's own address or serial, never the order it was heard in.
    pub fn publish_device(&self, base_topic: &str, category: &str, model: &str, dev: &str, payload_json: &str) {
        let topic = Self::device_topic(base_topic, category, model, dev);
        let _ = self.client.publish(topic, QoS::AtLeastOnce, true, payload_json.as_bytes());
    }

    /// The device node `<base>/<category>/<model>/<dev>`, where `dev` is the
    /// `Dev<id>` from `apkaudio_bench::dev_id` — named for where the instrument
    /// is, so a rescan in another order cannot swap two of them. Its payload is
    /// the device's ONE document — see `crate::device_doc`. There is no
    /// per-field publish any more, on purpose.
    pub fn device_topic(base_topic: &str, category: &str, model: &str, dev: &str) -> String {
        format!("{}/{}/{}/{}", base_topic.trim_end_matches('/'), category.replace(' ', "_"), model.replace(' ', "_"), dev)
    }
    
    pub fn publish_raw(&self, topic: &str, payload: &str) {
        let _ = self.client.publish(topic, QoS::AtLeastOnce, true, payload.as_bytes());
    }
    
    pub fn flush(&self, _count: usize) {
        // Allow background thread time to send messages before dropping
        std::thread::sleep(Duration::from_millis(1500));
    }
}
