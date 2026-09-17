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
        let mut counts: std::collections::HashMap<(String, String), usize> = std::collections::HashMap::new();

        // SORTED BY IDENTITY BEFORE ANYTHING IS COUNTED, because `Dev<n>` is
        // allocated by a counter and a counter over an ARBITRARY ORDER gives a
        // different answer every sweep. The order this loop used to run in was
        // whatever the Python scan handed back, so the same bench rescanned
        // could move every instrument's topic — `DMM/34401A/Dev0` becoming
        // `Dev3` with nothing about the bench having changed, and every Write
        // and Read topic under it moving with it.
        //
        // IT DOES NOT MAKE THE INDEX GLOBAL, AND IT IS NOT TRYING TO. Two
        // sweeps that find DIFFERENT sets of devices still both start at zero,
        // which is how the meter behind the GPIB gateway and the meter on the
        // local card both arrived as `Dev0`; `merge_roster` is the allocator
        // that repairs that, and this daemon has no shared state to do it with.
        // What sorting fixes is the half that needs no shared state: one bench,
        // scanned twice, now lands on the same numbers both times.
        // PLAN-787.01, PLAN-519.01.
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
                    
                    let key = (cat_str.clone(), model_str.clone());
                    let count = counts.entry(key).or_insert(0);
                    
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
                    
                    let topic = format!("{}/{}/{}/Dev{}", base_topic.trim_end_matches('/'), cat_str.replace(" ", "_"), model_str.replace(" ", "_"), count);
                    println!("   📡 Publishing attributes to: {}/*", topic);
                    
                    for (k, v) in &map {
                        let val_str = match v {
                            serde_json::Value::String(s) => s.clone(),
                            serde_json::Value::Number(n) => n.to_string(),
                            _ => v.to_string(),
                        };
                        publisher.publish_device_attribute(base_topic, &cat_str, &model_str, *count, k, &val_str);
                    }
                    
                    // Add mapping to DEVICE_MAP for the daemon
                    let topic_prefix = format!("{}/{}/{}/Dev{}", base_topic.trim_end_matches('/'), cat_str.replace(" ", "_"), model_str.replace(" ", "_"), count);
                    if let Some(res_val) = dict.get_item("resource").ok().flatten() {
                        if let Ok(res_str) = res_val.extract::<String>() {
                            crate::mqtt::logic_mqtt_listen::update_device_map(topic_prefix.clone(), res_str);
                        }
                    }
                    
                    // Create the Write and Read topics for this device
                    publisher.publish_raw(&format!("{}/Write", topic_prefix), "");
                    publisher.publish_raw(&format!("{}/Read", topic_prefix), "");
                    publish_count += 2;
                    
                    *count += 1;
                    publish_count += map.len();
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

    /// THE DEFECT, as an ordering: `Dev<n>` came off a counter walked in
    /// whatever order the Python scan returned, so the same bench rescanned
    /// could move every topic. Sorting on (category, model, identity) is what
    /// makes two sweeps of one bench agree; asserted here on the key rather
    /// than through pyo3, because the sort is the whole of the decision.
    #[test]
    fn two_sweeps_of_one_bench_sort_to_the_same_order() {
        let bench = |rows: Vec<(&str, &str, &str, &str)>| {
            let mut keyed: Vec<(String, String, String)> = rows
                .into_iter()
                .map(|(cat, model, serial, res)| {
                    (cat.to_string(), model.to_string(), sweep_identity(serial, res))
                })
                .collect();
            keyed.sort();
            keyed
        };
        let first = bench(vec![
            ("DMM", "34401A", "0", "GPIB0::22::INSTR"),
            ("DMM", "34401A", "0", "TCPIP0::10.0.0.4::INSTR"),
            ("FGEN", "33210A", "MY48000299", "TCPIP0::10.0.0.160::INSTR"),
        ]);
        let shuffled = bench(vec![
            ("FGEN", "33210A", "MY48000299", "TCPIP0::10.0.0.160::INSTR"),
            ("DMM", "34401A", "0", "TCPIP0::10.0.0.4::INSTR"),
            ("DMM", "34401A", "0", "GPIB0::22::INSTR"),
        ]);
        assert_eq!(first, shuffled, "the sweep order still depends on how the scan enumerated");
        // And the order is the one a person would predict: the GPIB address
        // sorts before the TCPIP one, so `Dev0` is the same meter every sweep.
        assert_eq!(first[0].2, "GPIB0::22::INSTR");
    }
}
