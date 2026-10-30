# Principles — PLUGIN.VISA

What `apk-visa` keeps, each with the code that keeps it. Ecosystem rules are the root's
([Doctrine](../../../../../../Documentation/%F0%9F%8F%9BPhilosophy/Doctrine/readme.Doctrine.md), [Bare Metal](../../../../../../Documentation/%F0%9F%8F%9BPhilosophy/Bare%20Metal/readme.Bare%20Metal.md),
[Refusal over fabrication](../../../../../../Documentation/%F0%9F%8F%9BPhilosophy/Doctrine/readme.Refusal%20over%20fabrication.md)); cited, not copied. Paths under `SRC/`.

| Principle | Kept by |
|---|---|
| **Native, not wrapped.** VXI-11, raw SCPI sockets, USBTMC and serial are Rust; `pyo3` is an optional feature `apk-visa` never enables. | `Cargo.toml` `[features] python`; `src/vxi11.rs`, `src/usbtmc.rs`, `src/serial_hunter/` |
| **Every tunable in `config.ini`, no default in code.** A missing key stops the agent at boot, by name. | `settings::settings` (`src/settings.rs:221`), read first in `run_visa_agent` (`src/bin/apk-visa/main.rs`) |
| **A topic names where the instrument is, never the order it was heard.** `Device/{Type}/{Model}/Dev<id>`: GPIB/serial address (a cable) or USB/LAN serial (a lease moves, the serial does not). | `apkaudio_bench::dev_id` (`PODS/POD.THICK/LIBRARY/LIB.BENCH/SRC/src/dev_id.rs`) used by `visa_scan/pass/attribute.rs:73`, `declared.rs:46`, `unknown.rs:59`, and the pyo3 path `src/resource_manager.rs` |
| **Identity is a serial, never a port.** No serial of its own (HP 34401A answers `0`) → the operator's declared asset tag. | `AssetTags::tag_for` (`src/asset_tags.rs:101`); placeholder serials in `sweep_identity` (`src/resource_manager.rs:25`) |
| **Serial settings are declared or negotiated, never guessed.** `APK_SERIAL_SETTINGS` pins ports and skips the ladder (the blind ladder made the 34401As beep). | `src/serial_hunter/pinned.rs`, `ladder.rs`; compose default `*=9600 7E2` |
| **Unreachable is dead; trust decays.** Presence only for an instrument that just answered as itself; the heartbeat re-verifies inside the trust window. | `claim_presence` (`src/bin/apk-visa/visa/sighting.rs:66`), `visa/heartbeat/pacing.rs`, `verdict.rs` |
| **Leave the hardware as you found it.** Links destroyed on every path out; SIGTERM waits up to `shutdown_grace_ms` for in-flight exchanges. | `stop_on_sigterm` (`src/bin/apk-visa/main.rs:99`), `vxi11::request_stop`/`in_flight` |
| **A failed Write asks the instrument why.** The error queue is drained onto `/Reply`; `*CLS` after `failures_before_clear` in a row. | `diagnose_failure` (`src/bin/apk-visa/visa/write_daemon/diagnose.rs:44`) |
| **Unknown is said, not guessed.** An unrecognised `*IDN?` is `Unknown_Instrument`; a mute port `Serial_Port`. | `src/known_devices.rs`, `src/serial_publish/mod.rs`, `visa_scan/pass/unknown.rs` |
| **Silence is checked.** The agent selects on the scan task and SIGTERM, so a scan task that returns or panics ends the agent (runner exit 70/101); the scan ticks `apk_plugin_runner::tick()` at every pass stage and every 15 s between passes, arming the 120 s stall exit. | `run_visa_agent` (`main.rs`), `visa_scan/pass/mod.rs`, `visa_scan/wait.rs` |
| **The catalogue is a dependency, not a walk.** `knownDevices.json` arrives through the `apkaudio-known-devices` crate in its own repository (INSTRUMENTS), named by git rev; nothing searches the tree above this crate, so the repository builds alone. | `SRC/Cargo.toml`, `src/known_devices.rs` |

## Where the code breaks a rule

- **Write topics execute SCPI on real hardware** with no per-topic authorisation in this crate; safety rests on
  the broker being loopback or authenticated.
