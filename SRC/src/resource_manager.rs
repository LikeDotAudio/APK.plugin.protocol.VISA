// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
use pyo3::prelude::*;
use crate::connect::Instrument;
use crate::scan_for_devices;
use crate::get_idn;

/// What a device IS, for the purpose of taking a `Dev<n>` in one sweep.
///
/// Its serial when it gave a real one, its VISA resource otherwise. A FOURTH
/// COPY OF THE PLACEHOLDER RULE, and it is a copy on purpose rather than an
/// import: this crate is a `pyo3` extension module built into the Python VISA
/// stack and does not depend on the orchestrator. The other three are
/// `roster::real_serial`, `build_capture_points.py`'s `PLACEHOLDER_SERIALS` and
/// `services/visa_scan.rs`'s `serial_is_usable`; PLAN-788.01 holds putting them
/// in one place, and until it does they must be edited together.
///
/// `*IDN?` on a 34401A behind a GPIB gateway answers `0` in the serial field,
/// and `0` is the query failing politely. This bench has eight of them, so
/// trusting that field would collapse eight meters into one identity.
const PLACEHOLDER_SERIALS: [&str; 9] = [
    "", "0", "00", "000000", "0000000000", "none", "n/a", "unknown", "null",
];

pub(crate) fn sweep_identity(serial: &str, resource: &str) -> String {
    let trimmed = serial.trim();
    if PLACEHOLDER_SERIALS.iter().any(|p| trimmed.eq_ignore_ascii_case(p)) {
        return resource.trim().to_string();
    }
    trimmed.to_string()
}

#[pyclass]
pub struct ResourceManager {}

#[pymethods]
impl ResourceManager {
    #[new]
    #[pyo3(signature = (_backend=None))]
    pub fn new(_backend: Option<&str>) -> PyResult<Self> {
        Ok(ResourceManager {})
    }

    pub fn list_resources(&self) -> PyResult<Vec<String>> {
        Ok(scan_for_devices::list_resources())
    }

    pub fn open_resource(&self, resource_name: &str) -> PyResult<Instrument> {
        crate::connect::open_resource(resource_name)
    }

    pub fn identify_device(&self, py: Python<'_>, resource_name: &str) -> PyResult<PyObject> {
        get_idn::identify_device(py, resource_name)
    }

    pub fn scan_and_catalog(&self, py: Python<'_>) -> PyResult<PyObject> {
        let resources = scan_for_devices::list_resources();
        let dict = pyo3::types::PyDict::new_bound(py);
        
        for (index, res) in resources.iter().enumerate() {
            let id = (index + 1).to_string();
            let entry = match get_idn::identify_device(py, res) {
                Ok(info) => info,
                Err(e) => {
                    let err_dict = pyo3::types::PyDict::new_bound(py);
                    let _ = err_dict.set_item("resource", res);
                    let _ = err_dict.set_item("status", "Unresponsive");
                    let _ = err_dict.set_item("notes", e.to_string());
                    err_dict.into()
                }
            };
            let _ = dict.set_item(id, entry);
        }
        
        Ok(dict.into())
    }

    pub fn publish_devices_mqtt(&self, py: Python<'_>, broker_ip: &str, port: u16, devices: Vec<PyObject>, base_topic: &str) -> PyResult<()> {
        let publisher = crate::mqtt::logic_mqtt_publisher::MqttPublisher::new(broker_ip, port);
        let mut publish_count = 0;

        // NO COUNTER. `Dev<n>` used to be a per-(type, model) counter over the
        // order this loop ran in, so a rescan that found a different set — or
        // the same set in another order — moved instruments between topics and
        // a Write for one ran on the other. The id is now
        // `apkaudio_bench::dev_id`: the GPIB/serial address, or a USB/LAN
        // instrument's serial — the same rule `apk-visa`'s scan passes use, so
        // both name one instrument alike (LOOSE-visa-visa-scan-pass). Sorted
        // only so the log reads in a stable order.
        let mut ordered: Vec<(String, String, String, PyObject)> = Vec::new();
        for info in devices {
            let (cat_str, model_str, identity) = {
                let Ok(dict) = info.downcast_bound::<pyo3::types::PyDict>(py) else { continue };
                let text = |key: &str| dict.get_item(key).ok().flatten()
                    .and_then(|v| v.extract::<String>().ok()).unwrap_or_default();
                let cat = dict.get_item("device_type").ok().flatten();
                let model = dict.get_item("model").ok().flatten();
                if cat.is_none() || model.is_none() { continue }
                (text("device_type"), text("model"),
                 sweep_identity(&text("serial"), &text("resource")))
            };
            let cat_str = if cat_str.is_empty() { "Unknown".to_string() } else { cat_str };
            let model_str = if model_str.is_empty() { "Unknown".to_string() } else { model_str };
            ordered.push((cat_str, model_str, identity, info));
        }
        ordered.sort_by(|a, b| (&a.0, &a.1, &a.2).cmp(&(&b.0, &b.1, &b.2)));

        for (_, _, _, info) in ordered {
            if let Ok(dict) = info.downcast_bound::<pyo3::types::PyDict>(py) {
                if let (Ok(Some(cat)), Ok(Some(model))) = (
                    dict.get_item("device_type"),
                    dict.get_item("model")
                ) {
                    let cat_str = cat.extract::<String>().unwrap_or_else(|_| "Unknown".to_string());
                    let model_str = model.extract::<String>().unwrap_or_else(|_| "Unknown".to_string());
                    
                    let field = |key: &str| dict.get_item(key).ok().flatten()
                        .and_then(|v| v.extract::<String>().ok()).unwrap_or_default();
                    let dev = apkaudio_bench::dev_id::dev_id(&field("resource"), &field("serial"));
                    
                    // Convert PyDict to JSON string manually
                    let mut map = serde_json::Map::new();
                    let mut is_online = false;
                    for (k, v) in dict.iter() {
                        if let Ok(key) = k.extract::<String>() {
                            if let Ok(val) = v.extract::<String>() {
                                if key == "raw_idn" && !val.trim().is_empty() {
                                    is_online = true;
                                }
                                map.insert(key, serde_json::Value::String(val));
                            }
                        }
                    }
                    
                    // Only an instrument that ANSWERED gets a presence claim.
                    // `-1` is the present tense; `online_since` is when this
                    // catalogue pass found it. See
                    // `apkaudio_contracts::presence` for why this stopped being
                    // a timestamp restamped on every pass.
                    if is_online {
                        if let Ok(duration) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
                            map.insert(
                                "last_online".to_string(),
                                serde_json::Value::String(
                                    apkaudio_contracts::presence::ONLINE_NOW.to_string(),
                                ),
                            );
                            map.insert(
                                "online_since".to_string(),
                                serde_json::Value::Number(duration.as_secs().into()),
                            );
                        }
                    }
                    map.insert("connected".to_string(), serde_json::Value::Number((if is_online { 1 } else { 0 }).into()));
                    
                    // ONE retained document at the device node — see crate::device_doc.
                    let topic_prefix = crate::mqtt::logic_mqtt_publisher::MqttPublisher::device_topic(
                        base_topic, &cat_str, &model_str, &dev);
                    println!("   📡 Publishing device document to: {}", topic_prefix);
                    publisher.publish_raw(&topic_prefix, &crate::device_doc::put(&topic_prefix, map.clone()));

                    if let Some(res_val) = dict.get_item("resource").ok().flatten() {
                        if let Ok(res_str) = res_val.extract::<String>() {
                            crate::mqtt::logic_mqtt_listen::update_device_map(topic_prefix.clone(), res_str);
                        }
                    }
                    
                    // Create the Write and Read topics for this device
                    publisher.publish_raw(&format!("{}/Write", topic_prefix), "");
                    publisher.publish_raw(&format!("{}/Read", topic_prefix), "");
                    publish_count += 2;
                    
                    publish_count += 1;
                }
            }
        }
        
        // Wait for all messages to be sent
        if publish_count > 0 {
            publisher.flush(publish_count);
        }
        
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::sweep_identity;

    /// The placeholder rule, which is what stops eight meters becoming one.
    ///
    /// `*IDN?` on a 34401A behind a GPIB gateway answers `0` in the serial
    /// field. Trusting it would give every one of this bench's eight the same
    /// identity, and the sweep would then hand them one `Dev<n>` between them.
    #[test]
    fn a_placeholder_serial_falls_back_to_the_resource() {
        for junk in ["", "0", "00", "000000", "0000000000", "none", "N/A", "Unknown", "null", "  0  "] {
            assert_eq!(sweep_identity(junk, "GPIB0::22::INSTR"), "GPIB0::22::INSTR",
                       "{junk:?} was read as a serial");
        }
    }

    /// A real serial IS the identity, so one box answering at two addresses is
    /// one identity — which is what lets the roster hold one index for both.
    #[test]
    fn a_real_serial_is_the_identity_whatever_the_address() {
        assert_eq!(sweep_identity("MY48000299", "TCPIP0::10.0.0.160::INSTR"), "MY48000299");
        assert_eq!(sweep_identity(" MY48000299 ", "TCPIP0::10.0.0.171::INSTR"), "MY48000299");
    }

    /// THE DEFECT: `Dev<n>` came off a counter walked in whatever order the
    /// Python scan returned, so the same bench rescanned could move every
    /// topic. The id is now the instrument's own (`apkaudio_bench::dev_id`):
    /// two meters both answering serial `0` stay apart by address, and the id
    /// of each is the same whatever order they arrive in.
    #[test]
    fn the_device_id_is_the_instruments_not_the_order() {
        let ids = |rows: &[(&str, &str)]| -> Vec<String> {
            let mut v: Vec<String> =
                rows.iter().map(|(serial, res)| apkaudio_bench::dev_id::dev_id(res, serial)).collect();
            v.sort();
            v
        };
        let bench = [
            ("0", "GPIB0::22::INSTR"),
            ("0", "TCPIP0::10.0.0.4::INSTR"),
            ("MY48000299", "TCPIP0::10.0.0.160::INSTR"),
        ];
        let mut shuffled = bench;
        shuffled.reverse();
        assert_eq!(ids(&bench), ids(&shuffled));
        assert_eq!(apkaudio_bench::dev_id::dev_id("GPIB0::22::INSTR", "0"), "Dev022");
        assert_eq!(apkaudio_bench::dev_id::dev_id("TCPIP0::10.0.0.160::INSTR", "MY48000299"), "DevMY48000299");
        let all = ids(&bench);
        let mut unique = all.clone();
        unique.dedup();
        assert_eq!(all, unique, "two instruments shared one Dev id");
    }
}
