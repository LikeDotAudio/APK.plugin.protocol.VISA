// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
/**
 * Header: mod.rs
 * Purpose: One on-demand check-in with an instrument, published to the bus.
 * Description: Status byte and drained error queue for one resource, onto that
 *              device's `status_bit` and `error` topics.
 *
 * The same two topics the heartbeat writes on every sweep, deliberately: a
 * caller asking for a check-in now and the background sweep asking for one in
 * thirty seconds must not leave two different answers in two different places.
 */

use pyo3::prelude::*;
use crate::mqtt::logic_mqtt_publisher::MqttPublisher;
use serde_json::json;
use crate::pyvisa_wrapper::{execute_status_and_errors, render_error_queue};

#[pyfunction]
#[pyo3(signature = (resource_name, broker_ip, port, base_topic, category="Unknown", model="Unknown", serial=""))]
// Inline comment: Logic for error_check
pub fn error_check(
    py: Python<'_>,
    resource_name: &str,
    broker_ip: &str,
    port: u16,
    base_topic: &str,
    category: &str,
    model: &str,
    serial: &str
) -> PyResult<String> {
    let (status, errors) = execute_status_and_errors(py, resource_name)?;
    
    // An instrument that opened but would not answer `*STB?` is reported as
    // such. It is not the same as a healthy zero, and it must not read as one.
    let status_str = status.unwrap_or_else(|| "Unknown".to_string());
    let error_str = render_error_queue(&errors);
    
    // Folded into the device's document, which only a process that published
    // that document can amend; otherwise the answer is returned, not published.
    // The node is named for the instrument (`dev_id`: its address, or a LAN
    // instrument's serial), the same way the scan named it.
    let dev = apkaudio_bench::dev_id::dev_id(resource_name, serial);
    let node = MqttPublisher::device_topic(base_topic, category, model, &dev);
    if let Some(doc) = crate::device_doc::patch(&node, &[
        ("status_bit", json!(status_str)),
        ("error", json!(error_str)),
    ]) {
        let publisher = MqttPublisher::new(broker_ip, port);
        publisher.publish_raw(&node, &doc);
        publisher.flush(1);
    }
    
    let payload = json!({
        "status_bit": status_str,
        "error": error_str
    });
    
    Ok(payload.to_string())
}
