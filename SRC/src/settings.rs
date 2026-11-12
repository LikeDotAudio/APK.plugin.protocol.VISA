// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Every tunable the VISA crate acts on, read from its `config.ini`.
//!
//! THE FILE IS THE ONLY PLACE A NUMBER LIVES. Ports to knock on, how long a
//! gateway may take, which SCPI words mean "a long transfer", which subnets a
//! sweep walks: each one used to be a literal in whichever file happened to
//! need it (`scanner.rs`, `mdns_zeroconf.rs`, a Python script), so the same
//! question had three answers and a bench that needed a different one had to
//! rebuild. Now `[visa]` in `config.ini` states them once, the runner publishes
//! that file retained like every plugin's, and a bench overrides it with
//! `APK_PLUGIN_CONFIG` exactly as the runner already allows.
//!
//! NO DEFAULTS IN CODE, deliberately. A key missing from both the override and
//! the compiled-in file is an error naming the key, not a quiet fallback to a
//! number written here — that fallback is the literal this module exists to
//! remove. `every_tunable_is_in_the_shipped_config` (and the self test) is what
//! keeps the compiled-in file complete.
//!
//! What is NOT here: the VXI-11 and portmapper wire constants (program numbers,
//! procedure numbers, record-mark bits). Those are the protocol, not a choice,
//! and they stay beside the code that speaks it (`vxi11.rs`).

use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{Map, Value};

/// This crate's `config.ini`, compiled in — the runner is handed the same text
/// by `apk-visa`'s `main.rs`. Compiled in because the image holds binaries, not
/// source trees (see `apk_plugin_runner::Plugin::config_ini`).
pub const CONFIG_INI: &str = include_str!("../config.ini");

/// The `[section]` the tunables live under — the module token.
const SECTION: &str = "visa";

/// The tunables, parsed. Field docs say what each one MEANS; `config.ini`
/// carries the value and the reason for it.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    // ── one exchange with one instrument ────────────────────────────────
    /// TCP connect to an instrument or its gateway.
    pub connect_timeout: Duration,
    /// How much longer the SOCKET waits than the io_timeout the GATEWAY is
    /// asked for, so the gateway is always the one that gives up.
    pub gateway_margin: Duration,
    /// Ceiling on the `lock_timeout` sent with `create_link`.
    pub link_lock_timeout_cap: Duration,
    /// The one round trip `destroy_link` (and `device_clear`) may take.
    pub destroy_timeout: Duration,
    /// How often a blocked read looks up to see whether the process is stopping.
    pub stop_poll: Duration,
    /// How much longer a timed-out socket query reads for its late answer.
    pub late_answer_grace: Duration,
    /// How long a socket exchange reads away what is already waiting before it writes.
    pub socket_flush: Duration,
    /// Quiet time a VXI-11 host gets after every exchange, whoever asked.
    pub host_min_gap: Duration,
    /// First hold on a host after it failed an exchange; doubles per failure in a row.
    pub host_backoff: Duration,
    /// Ceiling of that doubling hold.
    pub host_backoff_max: Duration,
    /// How long the serial hunter waits for this process's own exchange on a
    /// port to end before probing it (ROAD-3712).
    pub serial_port_hold_wait: Duration,
    /// A real answer vouches for its unit this long: assumed at the ready.
    pub activity_ready: Duration,
    /// Nothing real for this long: the unit is in standby.
    pub activity_standby: Duration,
    /// A unit in standby is woken (one heartbeat probe) this often.
    pub activity_wake: Duration,
    /// `requestSize` of one `device_read`.
    pub read_request_bytes: u32,
    /// UDP port of the ONC-RPC portmapper.
    pub portmapper_port: u16,
    /// How long a portmapper GETPORT may take before the fallback port is used.
    pub portmapper_timeout: Duration,
    /// The VXI-11 core port assumed when the portmapper does not say.
    pub vxi11_fallback_port: u16,
    /// A write's reply timeout, for an ordinary question.
    pub write_timeout: Duration,
    /// A write's reply timeout when the command names a bulk transfer.
    pub bulk_timeout: Duration,
    /// Substrings (upper case) that make a command a bulk transfer.
    pub bulk_keywords: Vec<String>,
    /// Headers (upper case, no leading `:`) that answer although they carry no
    /// `?` — see [`Settings::wants_reply`].
    pub reply_without_query: Vec<String>,
    /// A write's whole deadline is its reply timeout plus this.
    pub write_deadline_slack: Duration,
    /// The whole budget of one `*IDN?` probe, link teardown excepted.
    pub probe_deadline: Duration,
    /// The io_timeout a probe asks the instrument (or gateway) for.
    pub probe_io_timeout: Duration,
    /// Ceiling on the boot harvest of retained device documents.
    pub harvest_ceiling: Duration,
    /// Largest MQTT packet sent or accepted.
    pub mqtt_max_packet_bytes: usize,
    /// Settle time after a USB port reset.
    pub usb_reset_settle: Duration,
    /// On a stop (the runner's `at_stop` drain), how long in-flight links get to be destroyed.
    pub shutdown_grace: Duration,

    // ── LAN/GPIB gateway web page ──────────────────────────────────────
    pub gateway_http_port: u16,
    pub gateway_http_connect_timeout: Duration,
    pub gateway_find_page: String,
    pub gateway_find_timeout: Duration,
    pub gateway_find_tries: u32,
    pub gateway_expire_page: String,
    pub gateway_expire_timeout: Duration,

    // ── subnet sweep ────────────────────────────────────────────────────
    pub sweep_in_flight: usize,
    pub sweep_connect_timeout: Duration,
    pub sweep_portmapper_timeout: Duration,
    /// Raw SCPI ports offered whenever open (and which mark a host as an
    /// instrument rather than a gateway).
    pub socket_ports: Vec<u16>,
    /// Raw SCPI ports offered only when the host has no VXI-11 portmapper.
    pub socket_fallback_ports: Vec<u16>,
    /// `/24` prefixes swept besides this machine's own.
    pub sweep_subnets: Vec<String>,
    /// Address a UDP socket is `connect`ed to (nothing is sent) to learn which
    /// local address routes off the box.
    pub route_probe: String,
    /// VISA resources always offered to the probe, beside what was found.
    pub candidates: Vec<String>,
    /// Where the bench roster may be, tried in order; the first that parses
    /// wins.
    pub bench_roster: Vec<String>,
    /// Where an extra JSON list of addresses to sweep may be, tried in order.
    pub gateway_lists: Vec<String>,
    /// Where an on-disk knownDevices.json may override the compiled-in table, each
    /// tried at every ancestor of the working directory (RP-14: paths are config).
    pub known_devices: Vec<String>,
    /// Where the on-disk `declared.json` (the Rosetta Stone override) may be:
    /// an absolute path as is, a relative one at every ancestor of the working
    /// directory. `APK_DECLARATIONS` wins; none found = the compiled-in copy.
    pub declarations: Vec<String>,
    /// The instrument library (INSTRUMENTS: `.komand` tables, `.gui`
    /// templates). `APK_INSTRUMENTS_DIR` overrides it. No compile-time
    /// fallback into a sibling checkout (audit 2026-10-30 #2).
    pub instruments_dir: String,

    // ── mDNS ────────────────────────────────────────────────────────────
    pub mdns_service_types: Vec<String>,
    pub mdns_window: Duration,
    pub mdns_poll: Duration,
    pub mdns_probe_timeout: Duration,

    // ── after a write fails ─────────────────────────────────────────────
    /// The query that pops one entry off the instrument's error queue.
    pub error_query: String,
    /// Most entries popped after one failure.
    pub error_drain_max: usize,
    /// The reply timeout of each drain query.
    pub error_query_timeout: Duration,
    /// Failures in a row on one instrument before `clear_command` is sent.
    pub failures_before_clear: u32,
    /// What clears the instrument's status and error queue.
    pub clear_command: String,
    /// Failures in a row, nothing answering (not even the error query), before a unit is held.
    pub silent_failures_before_hold: u32,
    /// How long a held unit's jobs are answered without touching its link.
    pub silent_hold: Duration,

    // ── speed, and the red flag ─────────────────────────────────────────
    /// Links served at once by the write daemon (one command per link at a time).
    pub write_workers: usize,
    /// An ordinary command slower than this is a red flag.
    pub slow_command: Duration,
    /// A bulk command (`is_bulk`) slower than this is a red flag.
    pub slow_bulk_command: Duration,

    // ── identity ────────────────────────────────────────────────────────
    /// `locator=TAG; …` — the asset tags of instruments with no serial of
    /// their own. Read through `asset_tags::declared` (APK_ASSET_TAGS wins).
    pub asset_tags: String,

    // ── listen-only units, proven by ear ────────────────────────────────
    /// What a listen-only unit's document asks once its on-connect command is
    /// written (`visa::ear_proof`), unless its sheet says `declared.ear_check`.
    /// Empty = nothing asked.
    pub ear_check_question: String,
}

impl Settings {
    /// Parse the `[visa]` section of one ini text. Every key is required.
    pub fn from_ini(text: &str) -> Result<Settings, String> {
        Settings::from_map(&section(text))
    }

    /// `overlay`'s `[visa]` keys over `base`'s — the `APK_PLUGIN_CONFIG` file
    /// over the compiled-in one, so an override names only what it changes.
    pub fn from_layers(base: &str, overlay: &str) -> Result<Settings, String> {
        let mut map = section(base);
        map.extend(section(overlay));
        Settings::from_map(&map)
    }

    fn from_map(map: &Map<String, Value>) -> Result<Settings, String> {
        let r = Reader(map);
        Ok(Settings {
            connect_timeout: r.ms("connect_timeout_ms")?,
            gateway_margin: r.ms("gateway_margin_ms")?,
            link_lock_timeout_cap: r.ms("link_lock_timeout_cap_ms")?,
            destroy_timeout: r.ms("destroy_timeout_ms")?,
            stop_poll: r.ms("stop_poll_ms")?,
            late_answer_grace: r.ms("late_answer_grace_ms")?,
            socket_flush: r.ms("socket_flush_ms")?,
            host_min_gap: r.ms("host_min_gap_ms")?,
            host_backoff: r.ms("host_backoff_ms")?,
            host_backoff_max: r.ms("host_backoff_max_ms")?,
            serial_port_hold_wait: r.ms("serial_port_hold_wait_ms")?,
            activity_ready: r.ms("activity_ready_ms")?,
            activity_standby: r.ms("activity_standby_ms")?,
            activity_wake: r.ms("activity_wake_ms")?,
            read_request_bytes: r.number("read_request_bytes")?,
            portmapper_port: r.number("portmapper_port")?,
            portmapper_timeout: r.ms("portmapper_timeout_ms")?,
            vxi11_fallback_port: r.number("vxi11_fallback_port")?,
            write_timeout: r.ms("timeout_ms")?,
            bulk_timeout: r.ms("bulk_timeout_ms")?,
            bulk_keywords: r.list("bulk_keywords")?.into_iter().map(|k| k.to_ascii_uppercase()).collect(),
            reply_without_query: r.list("reply_without_query")?
                .into_iter()
                .map(|h| h.trim_start_matches(':').to_ascii_uppercase())
                .collect(),
            write_deadline_slack: r.ms("write_deadline_slack_ms")?,
            probe_deadline: r.ms("probe_deadline_ms")?,
            probe_io_timeout: r.ms("probe_io_timeout_ms")?,
            harvest_ceiling: r.ms("harvest_ceiling_ms")?,
            mqtt_max_packet_bytes: r.number("mqtt_max_packet_bytes")?,
            usb_reset_settle: r.ms("usb_reset_settle_ms")?,
            shutdown_grace: r.ms("shutdown_grace_ms")?,
            gateway_http_port: r.number("gateway_http_port")?,
            gateway_http_connect_timeout: r.ms("gateway_http_connect_timeout_ms")?,
            gateway_find_page: r.text("gateway_find_page")?,
            gateway_find_timeout: r.ms("gateway_find_timeout_ms")?,
            gateway_find_tries: r.number("gateway_find_tries")?,
            gateway_expire_page: r.text("gateway_expire_page")?,
            gateway_expire_timeout: r.ms("gateway_expire_timeout_ms")?,
            sweep_in_flight: r.number("sweep_in_flight")?,
            sweep_connect_timeout: r.ms("sweep_connect_timeout_ms")?,
            sweep_portmapper_timeout: r.ms("sweep_portmapper_timeout_ms")?,
            socket_ports: r.numbers("socket_ports")?,
            socket_fallback_ports: r.numbers("socket_fallback_ports")?,
            sweep_subnets: r.list("sweep_subnets")?,
            route_probe: r.text("route_probe")?,
            candidates: r.list("candidates")?,
            bench_roster: r.list("bench_roster")?,
            gateway_lists: r.list("gateway_lists")?,
            known_devices: r.list("known_devices")?,
            declarations: r.list("declarations")?,
            instruments_dir: r.text("instruments_dir")?,
            mdns_service_types: r.list("mdns_service_types")?,
            mdns_window: r.ms("mdns_window_ms")?,
            mdns_poll: r.ms("mdns_poll_ms")?,
            mdns_probe_timeout: r.ms("mdns_probe_timeout_ms")?,
            error_query: r.text("error_query")?,
            error_drain_max: r.number("error_drain_max")?,
            error_query_timeout: r.ms("error_query_timeout_ms")?,
            failures_before_clear: r.number("failures_before_clear")?,
            clear_command: r.text("clear_command")?,
            silent_failures_before_hold: r.number("silent_failures_before_hold")?,
            silent_hold: r.ms("silent_hold_ms")?,
            write_workers: r.number("write_workers")?,
            slow_command: r.ms("slow_command_ms")?,
            slow_bulk_command: r.ms("slow_bulk_command_ms")?,
            asset_tags: r.text("asset_tags")?,
            ear_check_question: r.text("ear_check_question")?,
        })
    }

    /// Does this command ask for a bulk transfer (a trace, a waveform)?
    pub fn is_bulk(&self, command: &str) -> bool {
        let upper = command.to_ascii_uppercase();
        self.bulk_keywords.iter().any(|k| !k.is_empty() && upper.contains(k.as_str()))
    }

    /// Is `command` a question — is a reply read after it is sent?
    ///
    /// A `?` anywhere makes it one, as it always has. So does a header in
    /// `reply_without_query`: a debug nab such as the N9340B's
    /// `:DEBug:REMote TRACe1` asks nothing in SCPI's grammar and still answers
    /// with a binary frame. Sent as a set, nobody read that frame and it sat in
    /// the link to be taken as the answer to the NEXT question.
    pub fn wants_reply(&self, command: &str) -> bool {
        if command.contains('?') {
            return true;
        }
        let header = command.trim().split_whitespace().next().unwrap_or("");
        let header = header.trim_start_matches(':').to_ascii_uppercase();
        !header.is_empty() && self.reply_without_query.iter().any(|h| *h == header)
    }

    /// The reply timeout a write of `command` gets.
    ///
    /// HOW LONG A REPLY IS ALLOWED TO TAKE IS A PROPERTY OF THE QUESTION. One
    /// flat timeout covered both `*IDN?` and a thousand-point ASCII waveform;
    /// the 54641D answers `:WAVeform:DATA?` with ~18 KB over a GPIB-to-LAN
    /// gateway, which takes several seconds, so the read timed out
    /// MID-TRANSFER every time while the scope went on pushing the trace into a
    /// link nobody was reading. Reachability (`connect_timeout`) stays short
    /// so an absent instrument still fails fast; only the TRANSFER is long.
    pub fn write_timeout_for(&self, command: &str) -> Duration {
        if self.is_bulk(command) { self.bulk_timeout } else { self.write_timeout }
    }

    /// How long this command may take before it is a red flag.
    pub fn slow_after(&self, command: &str) -> Duration {
        if self.is_bulk(command) { self.slow_bulk_command } else { self.slow_command }
    }
}

/// The process's settings: the compiled-in `config.ini`, with the
/// `APK_PLUGIN_CONFIG` file (the runner's override) laid over it when set.
///
/// An override that does not read, or does not parse, is reported and the
/// compiled-in file is used — the same rule the runner applies to it.
pub fn settings() -> &'static Settings {
    static SETTINGS: OnceLock<Settings> = OnceLock::new();
    SETTINGS.get_or_init(|| {
        let compiled = || {
            Settings::from_ini(CONFIG_INI)
                .unwrap_or_else(|e| panic!("the compiled-in config.ini is incomplete: {e}"))
        };
        let Some(path) = std::env::var("APK_PLUGIN_CONFIG").ok().filter(|p| !p.trim().is_empty()) else {
            return compiled();
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => Settings::from_layers(CONFIG_INI, &text).unwrap_or_else(|e| {
                apk_plugin_runner::elog!(error, "🛑 [VISA] APK_PLUGIN_CONFIG={path}: {e}; using the compiled-in config.ini");
                compiled()
            }),
            Err(e) => {
                apk_plugin_runner::elog!(error, "🛑 [VISA] APK_PLUGIN_CONFIG={path} did not read ({e}); using the compiled-in config.ini");
                compiled()
            }
        }
    })
}

/// The `[visa]` section as `{key: "value"}`, by the runner's own ini reader
/// so this crate and the bus agree on what the file says.
fn section(text: &str) -> Map<String, Value> {
    apk_plugin_runner::ini_to_json(text)
        .as_object()
        .and_then(|sections| {
            sections.iter().find(|(name, _)| name.eq_ignore_ascii_case(SECTION)).map(|(_, s)| s.clone())
        })
        .and_then(|s| s.as_object().cloned())
        .unwrap_or_default()
}

/// Typed reads off one section, each error naming its key.
struct Reader<'a>(&'a Map<String, Value>);

impl Reader<'_> {
    fn text(&self, key: &str) -> Result<String, String> {
        self.0
            .get(key)
            .and_then(Value::as_str)
            .map(|v| v.trim().to_string())
            .ok_or_else(|| format!("[{SECTION}] {key} is missing"))
    }

    fn number<T: std::str::FromStr>(&self, key: &str) -> Result<T, String> {
        let text = self.text(key)?;
        text.parse().map_err(|_| format!("[{SECTION}] {key} = {text:?} is not a number"))
    }

    fn ms(&self, key: &str) -> Result<Duration, String> {
        self.number::<u64>(key).map(Duration::from_millis)
    }

    /// Comma-separated; an empty value is an empty list, never a missing key.
    fn list(&self, key: &str) -> Result<Vec<String>, String> {
        Ok(self.text(key)?.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect())
    }

    fn numbers<T: std::str::FromStr>(&self, key: &str) -> Result<Vec<T>, String> {
        self.list(key)?
            .into_iter()
            .map(|v| v.parse().map_err(|_| format!("[{SECTION}] {key}: {v:?} is not a number")))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tunable_is_in_the_shipped_config() {
        let s = Settings::from_ini(CONFIG_INI).expect("config.ini names every tunable");
        // The gateway must be the one that gives up: the socket outlives it.
        assert!(s.gateway_margin > Duration::ZERO);
        assert!(s.probe_io_timeout < s.probe_deadline);
        assert!(!s.bulk_keywords.is_empty());
        assert!(!s.bench_roster.is_empty());
    }

    /// The presence window the runner reads is the trust window, and nothing
    /// longer (RP-11): `presence_inactive_after_s` == `VERIFIED_TTL_SECS`.
    #[test]
    fn the_presence_window_is_the_trust_window() {
        let config = apk_plugin_runner::ini_to_json(CONFIG_INI);
        let (protocols, after) = apk_plugin_runner::presence::settings_from_config(&config, SECTION)
            .expect("config.ini declares presence_protocols");
        assert_eq!(protocols, vec!["visa".to_string()]);
        assert_eq!(after, Some(Duration::from_secs(apkaudio_bench::device_doc::VERIFIED_TTL_SECS)));
    }

    #[test]
    fn an_override_names_only_what_it_changes() {
        let s = Settings::from_layers(CONFIG_INI, "[visa]\nbulk_timeout_ms = 1234\nsocket_ports = 1, 2\n").unwrap();
        assert_eq!(s.bulk_timeout, Duration::from_millis(1234));
        assert_eq!(s.socket_ports, vec![1, 2]);
        assert_eq!(s.write_timeout, Settings::from_ini(CONFIG_INI).unwrap().write_timeout);
    }

    #[test]
    fn a_missing_or_malformed_key_is_named_not_defaulted() {
        let err = Settings::from_ini("[visa]\ntimeout_ms = 5\n").unwrap_err();
        assert!(err.contains("is missing"), "{err}");
        let err = Settings::from_layers(CONFIG_INI, "[visa]\nbulk_timeout_ms = soon\n").unwrap_err();
        assert!(err.contains("bulk_timeout_ms"), "{err}");
    }

    #[test]
    fn a_debug_nab_is_a_question_without_a_question_mark() {
        let s = Settings::from_ini(CONFIG_INI).unwrap();
        assert!(s.wants_reply("*IDN?"));
        assert!(s.wants_reply(":DEBug:REMote TRACe1"));
        assert!(s.wants_reply("DEB:REM STATE"));
        assert!(s.wants_reply(":debug:remote:cfile:readfile STATE01.STA"));
        assert!(s.wants_reply(":DEBug:REMote:CFILe:ReadFILe:Next"));
        // Writes whose status is a separate `?` query stay sets.
        assert!(!s.wants_reply(":DEBug:REMote:CFILe:DelFile X.STA"));
        assert!(!s.wants_reply(":DEBug:REMote:CFILe:WriteFile X.STA"));
        assert!(!s.wants_reply(":FREQuency:CENTer 1E9"));
        // An empty list leaves only the '?' rule.
        let none = Settings::from_layers(CONFIG_INI, "[visa]\nreply_without_query =\n").unwrap();
        assert!(!none.wants_reply(":DEBug:REMote TRACe1"));
    }

    #[test]
    fn the_reply_timeout_follows_the_question() {
        let s = Settings::from_layers(
            CONFIG_INI,
            "[visa]\nbulk_keywords = :DATA?, WAV\ntimeout_ms = 10\nbulk_timeout_ms = 99\n",
        )
        .unwrap();
        assert_eq!(s.write_timeout_for(":waveform:data?"), Duration::from_millis(99));
        assert_eq!(s.write_timeout_for("*IDN?"), Duration::from_millis(10));
        // An empty list makes nothing bulk.
        let none = Settings::from_layers(CONFIG_INI, "[visa]\nbulk_keywords =\n").unwrap();
        assert!(!none.is_bulk(":WAV:DATA?"));
    }
}
