// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The worker thread: execute one queued write or query on its instrument,
//! publish `/Read`, clear `/Write`, and always answer on `/Reply`.

use apkaudio_visa::settings::settings;

use super::diagnose::{diagnose_failure, gateway_diagnosis};
use super::queue::WriteQueue;
use super::red_flag;
use super::reply::{publish_reply_with, Answer};
use crate::visa::publish::publish_patch;

/// Links busy right now, and when each unit last had its turn. Read and changed
/// ONLY while the queue's lock is held, so "take the next job whose link is free"
/// is one atomic step.
type Busy = std::sync::Arc<std::sync::Mutex<Links>>;

#[derive(Default)]
struct Links {
    busy: std::collections::HashSet<String>,
    /// resource -> the turn it was last served on (a counter, not a clock).
    served: std::collections::HashMap<String, u64>,
    turn: u64,
}
/// Failures IN A ROW, per resource. Any success zeroes it.
type Failures = std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, u32>>>;
/// Units HELD — nothing answering, not even the error query — until when, per resource.
type Held = std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>>;

/// Instrument writes run on their OWN threads — see `queue` for why, and for
/// what the queue drops before a job gets here.
///
/// AS FAST AS THE LINKS ALLOW. `write_workers` threads share the queue; each
/// takes the OLDEST job whose link (`instrument::link_key`) nobody is using,
/// so a slow instrument holds up only its own link. One thread used to serve
/// every instrument: a 9600-baud meter's reading or a scope's 18 KB trace
/// stalled every other instrument's command behind it. Order per link is
/// arrival order, as before.
pub(super) fn spawn(
    write_queue: WriteQueue,
    mqtt_client_worker: rumqttc::Client,
    rescan_tx_worker: tokio::sync::mpsc::Sender<()>,
) {
    let busy: Busy = Default::default();
    let failures: Failures = Default::default();
    let held: Held = Default::default();
    for _ in 0..settings().write_workers.max(1) {
        let (q, c, r, b, f, h) = (write_queue.clone(), mqtt_client_worker.clone(), rescan_tx_worker.clone(),
                                  busy.clone(), failures.clone(), held.clone());
        std::thread::spawn(move || run(q, c, r, b, f, h));
    }
}

/// Take the next queued job whose link is free, marking the link busy.
/// Blocks until there is one.
///
/// TURNS, NOT ARRIVAL, BETWEEN UNITS ON ONE LINK. Every address behind a GPIB
/// gateway shares its one link, and arrival order let whoever queued most go
/// first for as long as their queue lasted: the recorder's walk of a 54641D's
/// few hundred queries (~0.26 s each) held module 730-5 of the 66000A frame on
/// the same E5810 past the certify page's 15 s, and a `*IDN?` the unit never
/// heard was called "hung — disconnected" (2026-11-07). So among the jobs whose
/// link is free, the unit served LONGEST AGO goes next (never served = first);
/// within one unit, arrival order is kept exactly. One exchange per link, as before.
fn take(write_queue: &WriteQueue, busy: &Busy) -> (super::queue::WriteJob, String) {
    let (lock, cvar) = &**write_queue;
    let mut q = lock.lock().unwrap();
    loop {
        {
            let mut links = busy.lock().unwrap();
            let next = q.iter().enumerate()
                .filter(|(_, (_, resource, _))| !links.busy.contains(&apkaudio_visa::instrument::link_key(resource)))
                .min_by_key(|(i, (_, resource, _))| (links.served.get(resource).copied().unwrap_or(0), *i))
                .map(|(i, _)| i);
            if let Some(i) = next {
                let job = q.remove(i).expect("position is in range");
                let link = apkaudio_visa::instrument::link_key(&job.1);
                links.busy.insert(link.clone());
                links.turn += 1;
                let turn = links.turn;
                links.served.insert(job.1.clone(), turn);
                return (job, link);
            }
        }
        q = cvar.wait(q).unwrap();
    }
}

/// Free a link and wake every worker: a job waiting on it may now run.
fn release(write_queue: &WriteQueue, busy: &Busy, link: &str) {
    let (lock, cvar) = &**write_queue;
    let _q = lock.lock().unwrap();
    busy.lock().unwrap().busy.remove(link);
    cvar.notify_all();
}

fn run(write_queue: WriteQueue, mqtt_client_worker: rumqttc::Client,
       rescan_tx_worker: tokio::sync::mpsc::Sender<()>, busy: Busy, failures: Failures, held: Held) {
    loop {
        let (job, link) = take(&write_queue, &busy);
        // DEBUG, THIS JOB ONLY: a `/Write` that asked for a trace has every
        // low-level step said live on `<device>/Trace/<id>` and the whole list
        // on its `/Reply` (`apkaudio_visa::trace`). Nothing for any other job.
        let _trace = super::envelope::traced(&job.2).map(|id| {
            let (client, topic) = (mqtt_client_worker.clone(), super::envelope::trace_topic(&job.0, &id));
            let label = id.clone();
            let t = apkaudio_visa::trace::start(&label, Box::new(move |step: &serde_json::Value| {
                let mut doc = step.clone();
                doc["correlation_id"] = id.as_str().into();
                apk_plugin_runner::loopback::published(
                    client.publish(topic.clone(), rumqttc::QoS::AtLeastOnce, false, doc.to_string().into_bytes()).is_ok());
            }));
            let s = settings();
            apkaudio_visa::trace::step("job", || serde_json::json!({
                "device": job.0, "resource": job.1, "command": super::envelope::command(&job.2), "link": link,
                "write_timeout_ms": s.write_timeout_for(&super::envelope::command(&job.2)).as_millis() as u64,
                "wants_reply": s.wants_reply(&super::envelope::command(&job.2)),
                "error_query": s.error_query, "failures_before_clear": s.failures_before_clear,
                "clear_command": s.clear_command,
                "why": "taken off the queue: this link was free and this unit's turn had come",
            }));
            t
        });
        if let Some(why) = held_why(&held, &job.1, std::time::Instant::now()) {
            apkaudio_visa::trace::step("held", || serde_json::json!({"why": why, "sent": false}));
            // HELD: answered at once, the link never touched — it is shared.
            publish_reply_with(&mqtt_client_worker, &job.0, &job.1, &job.2, Err(&why), &[("held", true.into())]);
        } else {
            execute(job, &mqtt_client_worker, &rescan_tx_worker, &failures, &held, &write_queue);
        }
        release(&write_queue, &busy, &link);
    }
}

/// Why `resource` is held right now, or None (the hold is over: the next job is a real try).
fn held_why(held: &Held, resource: &str, now: std::time::Instant) -> Option<String> {
    let until = *held.lock().unwrap().get(resource)?;
    (now < until).then(|| format!("held: {resource} is not answering anything (its error query neither) — \
                                   not sent; tried again in {} s", (until - now).as_secs().max(1)))
}

/// THE UNIT IS SILENT — hold it, and answer every job already queued for it.
///
/// One exchange on a GPIB gateway at a time (one link key per host), and a dead
/// address costs the command, the error query and the clear: ~15 s each on an
/// E5810. The queue kept every one, so a 54641D that went quiet with 146 queries
/// pending held the 4263A, the other 54641D and every unit on 44.44.44.222 for
/// half an hour (2026-11-07). Unreachable is dead: its jobs get their answer now.
fn hold(held: &Held, write_queue: &WriteQueue, resource: &str, now: std::time::Instant) -> Vec<super::queue::WriteJob> {
    held.lock().unwrap().insert(resource.to_string(), now + settings().silent_hold);
    let (lock, _) = &**write_queue;
    let mut q = lock.lock().unwrap();
    let (mine, rest): (std::collections::VecDeque<_>, std::collections::VecDeque<_>) =
        q.drain(..).partition(|(_, r, _)| r == resource);
    *q = rest;
    mine.into_iter().collect()
}

/// Publish the unit's `activity` (busy / ready / standby) when it changed.
pub(crate) fn say_activity(client: &rumqttc::Client, topic_prefix: &str, resource: &str) {
    let clocks = apkaudio_visa::activity::Clocks::of(settings());
    if let Some(state) = apkaudio_visa::activity::changed(resource, clocks) {
        publish_patch(client, topic_prefix, &[("activity", state.as_str().into())]);
    }
}

/// Does this payload reset the instrument — `*RST`, or the bare `RESET` an HP
/// 3235 takes — so that what answers afterwards must be asked again?
///
/// BY COMMAND, NOT BY SUBSTRING. This used to be `contains("RESET")` over the
/// whole payload, and a 54641D's `:TRIGger:SEQuence:RESet?` (a query: it reads
/// a holdoff) matched. The capture recorder asks it every few seconds, so on
/// 2026-11-06 every pass was followed at once by another clean-slate Rescan:
/// every document demoted to stale at the start of each pass, the network units
/// back within seconds, the four serial 34401As only at the END of the next
/// serial hunt — and demoted again in the same instant. Never `connected 1`
/// when the orchestrator read them, they never got a console. A query resets
/// nothing, and a SCPI keyword that merely ends in RESet is a setting.
fn is_hard_reset(payload: &str) -> bool {
    payload.split(|c| c == ';' || c == '\n').any(|segment| {
        let segment = segment.trim();
        let header = segment.split_whitespace().next().unwrap_or("");
        if header.is_empty() || header.contains('?') {
            return false;
        }
        let header = header.trim_start_matches(':').to_ascii_uppercase();
        header == "*RST" || header == "RESET"
    })
}

/// The 🚩 line, said for every flagged exchange.
fn say_flag(resource: &str, command: &str, flag: &serde_json::Value) {
    apk_plugin_runner::elog!(warn, "      🚩 [VISA RED FLAG] {} {} on {} — {} ms: {}", flag["kind"].as_str().unwrap_or("?"), command,
              resource, flag["elapsed_ms"], flag["why"].as_str().unwrap_or(""));
}

/// One exchange: run it, time it, answer on `/Reply`, flag it when it failed or was slow.
fn execute(job: super::queue::WriteJob, mqtt_client_worker: &rumqttc::Client,
           rescan_tx_worker: &tokio::sync::mpsc::Sender<()>, failures: &Failures, held: &Held,
           write_queue: &WriteQueue) {
    {
        {
            let (topic_prefix, resource_name, payload) = job;
            // Only the SCPI goes to the unit; `payload` (with its asker's id,
            // ROAD-3616) is what each `/Reply` below is said under.
            let command = super::envelope::command(&payload);

            println!("   📡 [VISA MQTT] Executing on {} -> {}", resource_name, command);

            // Hard Reset trigger: executing *RST / RESET explicitly requests an immediate re-discovery pass
            if is_hard_reset(&command) {
                println!("   🔥 [VISA MQTT] Hard Reset requested on {}. Triggering immediate re-discovery...", resource_name);
                let _ = rescan_tx_worker.try_send(());
            }

            // NO INTERPRETER, SO NOTHING TO ESCAPE INTO. The command used to
            // go to `python3 -c` — first spliced into the script source
            // with `payload.replace("'", "\\'")`, which is not an escape
            // (a payload ending in a backslash broke out into executable
            // code: remote code execution off MQTT), then as argv. It is
            // now bytes on the instrument's link and nothing else reads it.
            // EVERY OUTCOME IS SAID ON `/Reply`, failures included. A failure
            // used to go to this log and nowhere else, so whoever asked
            // could not tell "still working" from "gave up" and had to put
            // a clock on it. Now the one who asked blocks on its answer and
            // the answer always comes: the reply, or the error that ended it.
            // A REAL TRANSACTION: the unit is busy for its length, and an
            // answer leaves it at the ready (apkaudio_visa::activity).
            let mut on = apkaudio_visa::activity::busy(&resource_name);
            say_activity(mqtt_client_worker, &topic_prefix, &resource_name);
            let started = std::time::Instant::now();
            let result = apkaudio_visa::instrument::write_bytes(&resource_name, &command, settings());
            let elapsed = started.elapsed();
            if result.is_ok() {
                on.answered();
            }
            drop(on);
            say_activity(mqtt_client_worker, &topic_prefix, &resource_name);
            let elapsed_ms = ("elapsed_ms", serde_json::json!(elapsed.as_millis() as u64));
            let raw = match result {
                Ok(raw) => raw,
                // A failure is not a reading.
                //
                // The Python helper reported faults on stdout like any other
                // answer, so an error string was indistinguishable from a
                // measurement to everything downstream. Publishing it
                // landed `Reading/bandwidth_settings/resolution = ERROR: … Hz`
                // on a RETAINED topic — a listener would unit-convert it, and
                // it would sit there until the next successful query
                // replaced it. Which never comes, if the instrument stays
                // unreachable. So `/Read` is left alone and only `/Reply`,
                // which is an event and not state, carries it.
                Err(why) => {
                    // WHOSE FAULT FIRST (ROAD-3732). Read before anything else
                    // runs an exchange on this thread.
                    let gateway = apkaudio_visa::vxi11::take_gateway_failure();
                    if apkaudio_visa::vxi11::stopping() {
                        // OURS: the plugin is stopping (a restart, a rebuild).
                        // Nothing is wrong with the unit — no error query, no
                        // clear, no count, no red flag. 2026-11-12 01:44:09 UTC
                        // a rebuild ended 30 exchanges on 44.44.44.222 at once
                        // and each unit got an "is not answering" ticket.
                        let said = format!("{why} — not the instrument: nothing asked or cleared, no red flag; ask again once the plugin is back");
                        apk_plugin_runner::elog!(error, "      🛑 [VISA MQTT] {} -> {}", resource_name, said);
                        publish_reply_with(mqtt_client_worker, &topic_prefix, &resource_name, &payload,
                                           Err(&said), &[("stopped", true.into()), elapsed_ms]);
                        return;
                    }
                    apk_plugin_runner::elog!(error, "      ⚠️ [VISA MQTT] {} -> ERROR: {}", resource_name, why);
                    let in_row = {
                        let mut f = failures.lock().unwrap();
                        let n = f.entry(resource_name.clone()).or_insert(0);
                        *n += 1;
                        *n
                    };
                    // CHECKED: the instrument is asked why (its error queue).
                    apkaudio_visa::trace::step("diagnose", || serde_json::json!({"failures_in_row": in_row,
                        "why": "the command failed: the instrument is asked why (its error queue)"}));
                    let d = match &gateway {
                        Some(gw) => gateway_diagnosis(gw, &resource_name, in_row),
                        None => diagnose_failure(&resource_name, &command, in_row, settings()),
                    };
                    apkaudio_visa::trace::step("diagnosis", || serde_json::json!({"reason": d.reason, "cleared": d.cleared,
                        "instrument_errors": d.queue.as_ref().ok(), "error_queue_unread": d.queue.as_ref().err()}));
                    if d.cleared {
                        // A clean slate: the next failure counts from one,
                        // and clears again only after as many more.
                        failures.lock().unwrap().insert(resource_name.clone(), 0);
                    }
                    let said = format!("{why} — {}", d.reason);
                    eprintln!("      🔎 [VISA MQTT] {} -> {}", resource_name, d.reason);
                    // LOGGED and FLAGGED: 🚩 here, red_flag on /Reply (the ticket).
                    let mut fields = d.fields();
                    fields.push(elapsed_ms.clone());
                    if let Some(gw) = &gateway {
                        fields.push(("gateway_failed", gw.as_str().into()));
                    }
                    if let Some(flag) = red_flag::assess(&command, elapsed, Some(&said), settings()) {
                        let flag = match &gateway { Some(gw) => red_flag::on_gateway(flag, gw), None => flag };
                        say_flag(&resource_name, &command, &flag);
                        fields.push(("red_flag", flag));
                    }
                    publish_reply_with(mqtt_client_worker, &topic_prefix, &resource_name, &payload,
                                       Err(&said), &fields);
                    let limit = settings().silent_failures_before_hold;
                    // Not for a gateway failure: the gateway's own backoff
                    // already refuses at once, and the hold would say the UNIT
                    // is not answering.
                    if gateway.is_none() && d.queue.is_err() && !d.cleared && limit > 0 && in_row >= limit {
                        let dropped = hold(held, write_queue, &resource_name, std::time::Instant::now());
                        apk_plugin_runner::elog!(error, "      ⛔ [VISA MQTT] {} held — {} failures in a row, nothing answering; {} queued job(s) answered, not sent",
                                  resource_name, in_row, dropped.len());
                        let why = held_why(held, &resource_name, std::time::Instant::now()).unwrap_or_default();
                        for (t, r, p) in dropped {
                            publish_reply_with(mqtt_client_worker, &t, &r, &p, Err(&why), &[("held", true.into())]);
                        }
                    }
                    // The same drained queue the heartbeat's check-in
                    // writes, on the same field, so the device's document
                    // says what its last refusal was.
                    if let Ok(queue) = &d.queue {
                        if !queue.is_empty() {
                            publish_patch(mqtt_client_worker, &topic_prefix, &[(
                                "error",
                                apkaudio_visa::pyvisa_wrapper::render_error_queue(queue).into(),
                            )]);
                        }
                    }
                    return;
                }
            };
            failures.lock().unwrap().remove(&resource_name);
            held.lock().unwrap().remove(&resource_name);
            // A listen-only unit's on-connect command, written without error:
            // its document asks whether anyone heard it (`visa::ear_proof`).
            if let Some(ask) = crate::visa::ear_proof::written(&topic_prefix, &command,
                                                               apkaudio_bench::device_doc::now_secs()) {
                println!("   🔊 [VISA MQTT] {resource_name}: {command} written — asking whether anyone heard it");
                publish_patch(mqtt_client_worker, &topic_prefix, &ask);
            }
            let mut fields = vec![elapsed_ms];
            if let Some(flag) = red_flag::assess(&command, elapsed, None, settings()) {
                say_flag(&resource_name, &command, &flag);
                fields.push(("red_flag", flag));
            }
            if settings().wants_reply(&command) {
                // A definite-length block or a HOYI frame (trailing terminator
                // allowed) whose payload is NOT text: a picture, BYTE/WORD
                // waveform data, an N9340B debug trace. A block of ASCII
                // numbers stays a text reply — readable, and lossless through
                // `decode_reply` because it is all printable ASCII.
                let whole = apkaudio_visa::instrument::frame_len(&raw)
                    .filter(|n| *n <= raw.len() && raw[*n..].iter().all(u8::is_ascii_whitespace));
                let raw = match whole { Some(n) => raw[..n].to_vec(), None => raw };
                let block = whole.is_some()
                    && !raw.iter().all(|b| b.is_ascii_graphic() || b.is_ascii_whitespace());
                if block {
                    println!("      ⮜ [VISA MQTT] {} response -> binary block, {} bytes", resource_name, raw.len());
                }
                let out_str = if block { String::new() } else { apkaudio_visa::vxi11::decode_reply(&raw) };
                if !block {
                    println!("      ⮜ [VISA MQTT] {} response -> {}", resource_name, out_str);
                }
                // A block goes to `/Read` as its bytes, NOT retained: a
                // screen image is an answer to one question, and a retained
                // copy would be replayed to every subscriber that ever joins.
                let read_topic = format!("{}/Read", topic_prefix);
                // A refused publish is counted, not discarded (ROAD-3478).
                apk_plugin_runner::loopback::published(if block {
                    mqtt_client_worker.publish(read_topic, rumqttc::QoS::AtLeastOnce, false, raw.clone())
                } else {
                    mqtt_client_worker.publish(read_topic, rumqttc::QoS::AtLeastOnce, true, out_str.as_bytes())
                }.is_ok());

                // Say WHICH QUESTION this answers.
                //
                // `/Read` carries a bare string, so a reply cannot be
                // told from any other reply on the same device: the
                // heartbeat's `*IDN?` lands on the same topic as a
                // frequency query and overwrites it. Nothing downstream
                // can decompose a compound answer it cannot attribute.
                // Pairing the query with its answer here is what lets
                // KOMAND look the command up and publish each field as its
                // own reading. Non-retained: this is an event about one
                // exchange, while the readings it produces are state.
                publish_reply_with(mqtt_client_worker, &topic_prefix, &resource_name, &payload,
                              Ok(if block { Answer::Block(&raw) } else { Answer::Text(&out_str) }), &fields);
                let write_topic = format!("{}/Write", topic_prefix);
                apk_plugin_runner::loopback::published(
                    mqtt_client_worker.publish(write_topic, rumqttc::QoS::AtLeastOnce, true, "").is_ok());
            } else {
                publish_reply_with(mqtt_client_worker, &topic_prefix, &resource_name, &payload, Ok(Answer::Done), &fields);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue_of(jobs: &[(&str, &str)]) -> WriteQueue {
        let q: std::collections::VecDeque<_> = jobs.iter()
            .map(|(r, p)| ("t".to_string(), r.to_string(), p.to_string())).collect();
        std::sync::Arc::new((std::sync::Mutex::new(q), std::sync::Condvar::new()))
    }

    #[test]
    fn a_busy_link_is_skipped_and_the_next_link_runs() {
        // Two GPIB addresses behind one gateway, then a serial meter.
        let q = queue_of(&[("TCPIP::10.0.0.5::gpib0,7::INSTR", ":WAV:DATA?"),
                           ("TCPIP::10.0.0.5::gpib0,22::INSTR", "*IDN?"),
                           ("ASRL/dev/ttyUSB0::INSTR", ":MEAS:VOLT:DC?")]);
        let busy: Busy = Default::default();
        let (first, gw) = take(&q, &busy);
        assert_eq!(first.2, ":WAV:DATA?");
        // The gateway is busy with the trace: the meter is next, not the 2nd GPIB address.
        let (second, tty) = take(&q, &busy);
        assert_eq!(second.2, ":MEAS:VOLT:DC?");
        release(&q, &busy, &gw);
        let (third, _) = take(&q, &busy);
        assert_eq!(third.1, "TCPIP::10.0.0.5::gpib0,22::INSTR");
        release(&q, &busy, &tty);
    }

    #[test]
    fn a_held_unit_gives_up_its_queued_jobs_and_no_one_elses() {
        let q = queue_of(&[("TCPIP::10.0.0.5::gpib0,16::INSTR", ":TRIG:EDGE:LEV?"),
                           ("TCPIP::10.0.0.5::gpib0,11::INSTR", "*IDN?"),
                           ("TCPIP::10.0.0.5::gpib0,16::INSTR", ":TRIG:EDGE:SLOP?")]);
        let held: Held = Default::default();
        let now = std::time::Instant::now();
        let dropped = hold(&held, &q, "TCPIP::10.0.0.5::gpib0,16::INSTR", now);
        assert_eq!(dropped.len(), 2);
        let left: Vec<_> = q.0.lock().unwrap().iter().map(|j| j.1.clone()).collect();
        assert_eq!(left, vec!["TCPIP::10.0.0.5::gpib0,11::INSTR".to_string()], "the LCR keeps its turn");
        assert!(held_why(&held, "TCPIP::10.0.0.5::gpib0,16::INSTR", now).unwrap().starts_with("held:"));
        assert!(held_why(&held, "TCPIP::10.0.0.5::gpib0,11::INSTR", now).is_none());
        // the hold ends: the next job is a real try
        assert!(held_why(&held, "TCPIP::10.0.0.5::gpib0,16::INSTR", now + settings().silent_hold).is_none());
    }

    #[test]
    fn one_link_keeps_arrival_order() {
        let q = queue_of(&[("ASRL/dev/ttyUSB0::INSTR", "CONF:VOLT:DC"), ("ASRL/dev/ttyUSB0::INSTR", "READ?")]);
        let busy: Busy = Default::default();
        let (a, link) = take(&q, &busy);
        assert_eq!(a.2, "CONF:VOLT:DC");
        assert_eq!(q.0.lock().unwrap().len(), 1, "the second waits for the link, not run beside it");
        release(&q, &busy, &link);
        assert_eq!(take(&q, &busy).0 .2, "READ?");
    }

    #[test]
    fn units_on_one_gateway_take_turns_and_each_keeps_its_order() {
        // The recorder's walk of the scope queued first; the frame module's *IDN? after it.
        let scope = "TCPIP::10.0.0.5::gpib0,6::INSTR";
        let module = "TCPIP::10.0.0.5::gpib0,30,5::INSTR";
        let q = queue_of(&[(scope, ":TRIG:A?"), (scope, ":TRIG:B?"), (scope, ":TRIG:C?"),
                           (module, "*IDN?"), (module, "*TST?")]);
        let busy: Busy = Default::default();
        let mut order = Vec::new();
        while !q.0.lock().unwrap().is_empty() {
            let (job, link) = take(&q, &busy);
            order.push(job.2);
            release(&q, &busy, &link);
        }
        assert_eq!(order, vec![":TRIG:A?", "*IDN?", ":TRIG:B?", "*TST?", ":TRIG:C?"],
                   "the module waits one scope exchange, not the whole walk");
    }

    #[test]
    fn only_a_reset_command_asks_for_rediscovery() {
        for reset in ["*RST", "*rst", "*RST;*CLS", "*CLS;*RST", ":SYST:ERR?;*RST", "RESET", "reset\n"] {
            assert!(is_hard_reset(reset), "{reset:?}");
        }
        // The 54641D's holdoff query, asked every few seconds by the recorder:
        // it set off a clean-slate Rescan after every pass (2026-11-06).
        for not in [":TRIGGER:SEQuence:RESet?", ":TRIG:SEQ:RES 0.5", "*RST?", "*IDN?",
                    ":TRIGGER:SEQuence:FIND?;:TRIGGER:SEQuence:RESet?", "SYST:PRES", ""] {
            assert!(!is_hard_reset(not), "{not:?}");
        }
    }
}
