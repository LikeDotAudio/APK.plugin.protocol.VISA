// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Asking instruments: one `*IDN?` probe, and the fan-out that runs one lane
//! per host so no gateway is ever spoken to twice at once.

use apkaudio_visa::settings::settings;

/// Run one `*IDN?` probe and read its JSON answer (`instrument::probe_idn`).
///
/// ⚠️ THE LINK'S CLOSE IS PART OF THE PROBE. A probe used to be a `python3`
///    child dropped at a 3s ceiling while pyvisa's open (2s) + query (2s) + raw
///    fallback were still running; one killed mid-link left the session open
///    ON THE GATEWAY — the E5810's status page showed an orphaned
///    `44.44.44.166 … gpib7,5` session, held for its 7200s LAN keepalive, with
///    the bus behind it. It later became SIGTERM, a grace, then SIGKILL. Now
///    there is no child to kill: every socket operation inside the probe is
///    held to `probe_deadline_ms`, so a probe that overruns ENDS BY DESTROYING
///    ITS OWN LINK, and nothing out here times it out — abandoning a blocking
///    probe would let the lane's next probe open a second link on the same
///    gateway while the first was still closing.
///
/// `None` only when the probe task itself died (a panic); a silent or refusing
/// instrument is `Some({"error": …})`.
pub(super) async fn run_visa_probe(resource: &str) -> Option<serde_json::Value> {
    let resource = resource.to_string();
    tokio::task::spawn_blocking(move || apkaudio_visa::instrument::probe_idn(&resource, settings()))
        .await
        .ok()
}

/// Ask `*IDN?` of every candidate, concurrently — but one lane per HOST.
///
/// THE LANE IS THE HOST, AND THAT IS THE ONLY THING HERE THAT IS NOT PARALLEL.
///
/// A probe spends up to its whole deadline (`probe_deadline_ms`) waiting on a
/// socket. Twenty-six candidates in a row is a
/// minute and a quarter of a boot in which nothing at all is computed, which is
/// why the old single-file loop had to go.
///
/// It does not follow that every probe can run at once. A GPIB-to-LAN gateway
/// is ONE TCP endpoint serving several instruments behind it, and it serves one
/// link at a time — the same fact that makes `spawn_visa_heartbeat` stand aside
/// during a scan. Two probes racing for one gateway is how a healthy instrument
/// reports as missing, which is the exact failure this whole file keeps trying
/// not to cause.
///
/// So resources are grouped by the host in their VISA address: different hosts
/// are asked simultaneously, resources sharing a host are asked in turn. On this
/// bench that is roughly ten lanes rather than one, and no gateway is ever
/// spoken to twice at the same moment.
///
/// Returns one entry per candidate, IN CANDIDATE ORDER, so that the caller's
/// order-dependent attribution is untouched by which host happened to answer
/// first. `None` means the probe task died; a timeout or a refusal is an
/// `{"error"}` record.
pub(crate) async fn probe_idn_by_host(candidates: Vec<String>) -> Vec<(String, Option<serde_json::Value>)> {
    if candidates.is_empty() {
        return Vec::new();
    }

    // `TCPIP::<host>::INSTR`, `TCPIP::<host>::<port>::SOCKET` and
    // `TCPIP::<host>::gpib0,17::INSTR` all name the host in the same place.
    // Anything else — USB::, GPIB::, ASRL:: — is a local bus with no shared
    // endpoint to protect, so it gets a lane of its own under its own name.
    fn lane_of(resource: &str) -> String {
        let mut parts = resource.split("::");
        match (parts.next(), parts.next()) {
            (Some(scheme), Some(host)) if scheme.to_ascii_uppercase().starts_with("TCPIP") => {
                host.to_ascii_lowercase()
            }
            _ => resource.to_string(),
        }
    }

    let mut lanes: std::collections::HashMap<String, Vec<(usize, String)>> =
        std::collections::HashMap::new();
    for (idx, resource) in candidates.iter().enumerate() {
        lanes.entry(lane_of(resource)).or_default().push((idx, resource.clone()));
    }
    println!("   🔀 [VISA AGENT] probing {} resource(s) across {} host lane(s)",
             candidates.len(), lanes.len());

    let mut set = tokio::task::JoinSet::new();
    for (_lane, work) in lanes {
        set.spawn(async move {
            let mut answers = Vec::with_capacity(work.len());
            for (idx, resource) in work {
                let parsed = run_visa_probe(&resource).await;
                answers.push((idx, parsed));
            }
            answers
        });
    }

    let mut by_index: Vec<Option<serde_json::Value>> = (0..candidates.len()).map(|_| None).collect();
    while let Some(joined) = set.join_next().await {
        // A panicking lane loses its own results and nobody else's. It used to
        // be able to take the scan with it.
        let Ok(answers) = joined else { continue };
        for (idx, parsed) in answers {
            by_index[idx] = parsed;
        }
    }

    candidates.into_iter().zip(by_index).collect()
}
