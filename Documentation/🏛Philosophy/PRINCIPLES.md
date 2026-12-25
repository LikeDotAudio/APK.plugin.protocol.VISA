# Principles — PLUGIN.VISA

What `apk-visa` keeps, each with the code that keeps it. Ecosystem rules are the root's
([Doctrine](../../../../../../Documentation/%F0%9F%8F%9BPhilosophy/Doctrine/readme.Doctrine.md), [Bare Metal](../../../../../../Documentation/%F0%9F%8F%9BPhilosophy/Bare%20Metal/readme.Bare%20Metal.md),
[Refusal over fabrication](../../../../../../Documentation/%F0%9F%8F%9BPhilosophy/Doctrine/readme.Refusal%20over%20fabrication.md)); cited, not copied. Paths under `SRC/`.

| Principle | Kept by |
|---|---|
| **Native, not wrapped; one API.** VXI-11, raw SCPI sockets, USBTMC and serial are Rust; the PyO3 surface and its second MQTT layer are retired, so the crate is the agent's library only. | `Cargo.toml` (rlib, no `python` feature); `src/vxi11.rs`, `src/usbtmc.rs`, `src/serial_hunter/` |
| **Every tunable in `config.ini`, no default in code.** A missing key stops the agent at boot, by name. Where the bench roster may be is a key too. | `settings::settings` (`src/settings.rs`), read first in `run_visa_agent` (`src/bin/apk-visa/main.rs`); `bench_roster`, `gateway_lists` |
| **Topics come from the contract.** No `"APK.audio/…"` literal: the device prefix, triggers, write filter, scan log/state and harvest marker are built by `apkaudio_contracts::topics`. | `src/bus_topics.rs` and its tests |
| **Every session backs off.** The write daemon's reconnect is paced by `broker_backoff::step` and resubscribes on each ConnAck. | `visa/write_daemon/router.rs` |
| **No literal broker.** Every session, the hand-run `serial_probe` example included, dials `MQTT_HOST`/`MQTT_PORT` (the example also takes `--mqtt host:port`). | `apk_plugin_runner::broker_address` in `examples/serial_probe.rs` |
| **The orchestrator presents VISA's panels, by owner decision (2026-10-31).** `gui/Serial_Port` and `gui/Unknown_Instrument` are bound and presented retained at `Gui/Panels/<device>` by NODE.BareMetal's merged-manifest builder (`instruments/present.rs`); this crate registers no `panel!`, so a device has one presenter. Recorded as the RP-15 exception in the root SDK-contracts checklist. | `SRC/gui/manifest.json`; no `panels = [` in `src/` |
| **A topic names where the instrument is, never the order it was heard.** `Device/{Type}/{Model}/Dev<id>`: GPIB/serial address (a cable) or USB/LAN serial (a lease moves, the serial does not). | `apkaudio_bench::dev_id` (`PODS/POD.THICK/LIBRARY/LIB.BENCH/SRC/src/dev_id.rs`) used by `visa_scan/pass/attribute.rs:83`, `declared.rs:53`, `unknown.rs:61` |
| **Identity is a serial, never a port.** No serial of its own (HP 34401A answers `0`) → the operator's declared asset tag. | `AssetTags::tag_for` (`src/asset_tags.rs:101`); placeholder serials in `src/bin/apk-visa/visa_scan/pass/identified.rs:28` |
| **Serial settings are declared or negotiated, never guessed.** `APK_SERIAL_SETTINGS` pins ports and skips the ladder (the blind ladder made the 34401As beep). | `apkaudio_contracts::serial_settings` (`SerialPins`, `parse_settings`) via `src/serial_hunter/pinned.rs`; `ladder.rs`; compose default `*=9600 7E2` |
| **Unreachable is dead; trust decays.** Presence only for an instrument that just answered as itself; the heartbeat re-verifies inside the trust window. | `claim_presence` (`src/bin/apk-visa/visa/sighting.rs`), `visa/heartbeat/pacing.rs`, `verdict.rs`; the runner's tracker from config.ini `presence_protocols = visa`, `presence_inactive_after_s = 300` (test `the_presence_window_is_the_trust_window`) |
| **Leave the hardware as you found it.** Links destroyed on every path out; SIGTERM waits up to `shutdown_grace_ms` for in-flight exchanges. | `close_links`, run by the runner's `at_stop` (`src/bin/apk-visa/main.rs:138`), `vxi11::request_stop`/`in_flight` |
| **As fast as the links allow; slow or failed is a red flag.** `write_workers` threads take the oldest job whose link (`instrument::link_key`: a gateway host, a socket, a tty, a USB device) is free — one slow instrument holds only its own link. Every exchange is timed (`elapsed_ms` on `/Reply`); a failure, or one past `slow_command_ms` / `slow_bulk_command_ms`, carries `red_flag` and logs 🚩, and OsApi `red_flags.py` keeps it as a ticket. | `worker.rs`, `red_flag.rs` (`src/bin/apk-visa/visa/write_daemon/`) |
| **A failed Write asks the instrument why.** The error queue is drained onto `/Reply`; `*CLS` after `failures_before_clear` in a row. | `diagnose_failure` (`src/bin/apk-visa/visa/write_daemon/diagnose.rs:44`) |
| **Unknown is said, not guessed.** An unrecognised `*IDN?` is `Unknown_Instrument`; a mute port `Serial_Port`. | `src/known_devices.rs`, `src/serial_publish/mod.rs`, `visa_scan/pass/unknown.rs` |
| **Silence is checked.** The agent awaits the scan task, so a scan task that returns or panics ends the agent (runner exit 70/101); the scan ticks `apk_plugin_runner::tick()` at every pass stage and every 15 s between passes, arming the 120 s stall exit. | `run_visa_agent` (`main.rs`), `visa_scan/pass/mod.rs`, `visa_scan/wait.rs` |
| **The catalogue is a dependency, not a walk.** `knownDevices.json` arrives through the `apkaudio-known-devices` crate in its own repository (INSTRUMENTS), named by git rev; nothing searches the tree above this crate, so the repository builds alone. | `SRC/Cargo.toml`, `src/known_devices.rs` |

## Where the code breaks a rule

- **Write topics execute SCPI on real hardware** with no per-topic authorisation in this crate; safety rests on
  the broker being loopback or authenticated.
