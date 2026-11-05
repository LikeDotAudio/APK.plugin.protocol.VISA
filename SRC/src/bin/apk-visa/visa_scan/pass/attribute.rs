// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Attribution: probe results, walked in candidate order, become published
//! instruments, skipped duplicates, or silent candidates.
//!
//! TWO STAGES, AND THE SPLIT IS THE WHOLE POINT.
//!
//! This used to be one loop: probe a resource, publish it, probe the
//! next. The probe was a python3 subprocess with a three-second ceiling
//! (a native link with its own deadline now, no faster to wait on), so
//! twenty-six candidates were a minute and a quarter of strictly
//! sequential waiting — and every one of those seconds was spent
//! waiting on a socket, not computing anything.
//!
//! The probes are now concurrent (by host — see probe_idn_by_host, which
//! explains why the lane is the host and not the resource). The
//! ATTRIBUTION is not, and must not be: `Dev<n>` indices, the
//! first-sighting-wins dedup and the seen-identity set below are all
//! order-dependent, and network timing is not allowed a vote in what a
//! device is called. So stage one returns results in CANDIDATE order and
//! stage two walks them exactly as the old loop did.

use crate::visa::scan_log;

use super::identified::{identify, stamp_presence, usable_serial};
use super::Pass;

impl Pass {
    /// Stage two: walk `probed` in candidate order.
    pub(super) fn attribute(&mut self, mqtt_client: &rumqttc::Client,
                            probed: Vec<(String, Option<serde_json::Value>)>) {
        let total = probed.len();
        for (i, (dev, parsed)) in probed.into_iter().enumerate() {
            scan_log(mqtt_client, "info", format!("[{}/{}] probed {}", i + 1, total, dev));

            // `None` is a probe task that died before it could answer. It is
            // not a device saying "not me", and it is deliberately not logged
            // as one.
            let Some(parsed) = parsed else {
                self.silent.push(dev);
                continue;
            };
            if parsed.get("error").is_none() {
                let (mut merged, model, device_type) = identify(&dev, &parsed);
                // A serial-less instrument on the LAN or behind a gateway (the
                // fourth 34401A, on gpib7,5): its declared asset tag, by resource.
                {
                    let own = merged.get("serial").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    if let Some(tag) = apkaudio_visa::asset_tags::asset_tag(
                        &apkaudio_visa::asset_tags::declared(), &model, &own,
                        &apkaudio_visa::asset_tags::Locators::of_resource(&dev))
                    {
                        merged.insert("asset_tag".to_string(), serde_json::Value::String(tag));
                    }
                }

                // Suppress a second transport for an instrument already
                // published. First sighting wins, and list_resources()
                // orders sources USB -> mDNS -> subnet sweep, so the more
                // specific discovery (and VXI-11 INSTR before raw SOCKET)
                // is the one that survives.
                // A person's declaration for this place: the answer agrees
                // with it ("seen"), or contradicts it — then the instrument is
                // believed and the declaration is said to be wrong, loudly.
                if let Some(mismatch) = super::identified::check_declaration(
                    &mut merged, &dev, &model, &apkaudio_visa::declarations::current())
                {
                    scan_log(mqtt_client, "error", format!(
                        "🚩 {} — {mismatch}", apkaudio_visa::declarations::MISMATCH_CODE));
                }

                let (serial, serial_is_usable) = usable_serial(&merged);
                if serial_is_usable {
                    let identity = (model.clone(), serial.clone());
                    if !self.seen_identities.insert(identity) {
                        scan_log(mqtt_client, "info", format!(
                            "{} (serial {}) already found on another transport — skipping {}",
                            model, serial, dev));
                        continue;
                    }
                }

                let dev_id = apkaudio_bench::dev_id::dev_id(&dev, &serial);

                let topic_prefix = apkaudio_visa::bus_topics::device_prefix(&device_type, &model, &dev_id);
                self.scan_topic_to_resource.insert(topic_prefix.clone(), dev.clone());

                let is_online = stamp_presence(&mut merged);

                // Published below as ONE document, once presence has
                // named the device — see apkaudio_bench::device_doc.
                // The same instrument as a DeviceRecord.
                //
                // IDENTITY IS THE SERIAL WHEN THE SERIAL IS REAL, and
                // the VISA resource string otherwise — the same rule
                // `serial_is_usable` above already applies, and for the
                // same reason: this bench has four HP 34401A DMMs that
                // all report serial "0", so trusting the field blindly
                // would merge four instruments into one row. The topic's
                // `Dev<id>` is `apkaudio_bench::dev_id` — the address, or a
                // LAN/USB serial — never scan order, so unplugging one
                // instrument renames no other.
                if is_online {
                    if let Some(presence) = crate::visa::claim_presence(&dev, &merged) {
                        merged.insert("presence_topic".to_string(), serde_json::Value::String(presence));
                    }
                }
                crate::visa::send_state(mqtt_client, topic_prefix.clone(), true,
                    apkaudio_bench::device_doc::put(&topic_prefix, merged.clone()).into_bytes());

                crate::visa::send_state(mqtt_client, format!("{}/Write", topic_prefix), true, Vec::<u8>::new());
                crate::visa::send_state(mqtt_client, format!("{}/Read", topic_prefix), true, Vec::<u8>::new());

                scan_log(mqtt_client, "ok",
                    format!("identified {} {} at {}",
                        merged.get("manufacturer").and_then(|m| m.as_str()).unwrap_or("?"),
                        model, dev));
            } else {
                self.silent.push(dev.clone());
                scan_log(mqtt_client, "warn",
                    format!("no identity from {} — {}", dev,
                        parsed.get("error").and_then(|e| e.as_str()).unwrap_or("no response")));
            }
        }
    }
}
