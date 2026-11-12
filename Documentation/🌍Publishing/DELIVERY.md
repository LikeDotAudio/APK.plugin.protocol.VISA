# Delivery — PLUGIN.VISA

| | |
|---|---|
| **Source** | this repo, https://github.com/LikeDotAudio/APK.plugin.protocol.VISA.git, submodule at `PODS/POD.THICK/PLUGINS/PLUGIN.VISA`; crate `apkaudio-visa` in the `PODS/POD.THICK/DISCOVERY.Engine/SRC` workspace |
| **Built by** | `PODS/POD.THICK/DISCOVERY.Engine/Docker/Dockerfile` (copies `PODS/POD.THICK/PLUGINS`, `LIBRARY`, `INSTRUMENTS`; `cargo build --release --locked --bins`), image `apk-plugins:local`, binary `apk-visa`; the bench stage stages the `*.gui` / `*.komand` sheets at `/opt/apk/Instruments` |
| **Build-time input** | `PODS/POD.THICK/INSTRUMENTS/_komand/knownDevices.json`, through the `apkaudio-known-devices` crate beside it (git rev from APK.plugin.instruments.VISA; patched to the local folder in the monorepo) — an INSTRUMENTS edit needs this image rebuilt, and a standalone build sees it only once the rev is re-pinned |
| **Also linked by** | nothing (oaRustCore and the orchestrator dropped it; the engine links `apkaudio-known-devices` only) |
| **Container** | `Plugin-VISA`, service `visa`, `extends: plugin-host` (host network), profile `instruments`; host `/dev` read-only at `/host-dev`, tty/USB cgroup rules |
| **Lands** | the node with the instruments; topics on the pod broker. No port, no page, no live URL |

## Test

```bash
cd PODS/POD.THICK/DISCOVERY.Engine/SRC
cargo test -p apkaudio-visa                                        # library + apk-visa binary tests
```

`Documentation/🧩Manual and Artifacts/SMOKE.md` is written by `.apk.scripts/smoke.py`.

## Not automated

- CI: `.github/workflows/ci.yml` calls `plugin-ci.yml@sdk-v0.9`, the tag `SRC/Cargo.toml` takes the runner and contracts by (standalone build against it passing, 2026-10-31).
- Real instruments (GPIB gateway, 34401A meters, USBTMC scopes) are exercised only on the bench.
- Image rebuild, submodule push and root bump (`.apk.scripts/deploy_all.py`) are run by hand.

## Delivered 2026-10-31: portable file names (no `:` `|` or case twins)

- The monorepo now checks out on Windows and macOS: no tracked name holds `<>:"|?*`, a trailing dot or space, a device name or a case-only twin. Colon folders became dot folders (the POD.x convention).
- References to the renamed folders updated (`ORCHESTRATOR.hunter.VISA`). Docs/comments only, no behaviour change.

## Delivered from the 2026-10-30 audit

- **One topic builder** — `src/bus_topics.rs` on `apkaudio_contracts::topics` (`visa_device`, `protocols`, `protocols_scan_log`, `visa_write_wildcard`, `sanitize_segment`), every call site routed through it — delivered by commit a5f1643 (LOOSE-sdk-plugin-visa, RP-07); the consumer test below now pins it too.
- **No cwd-relative or sibling-repo lookups in code** — the bench roster and gateway lists are config.ini `bench_roster` / `gateway_lists` (a5f1643, RP-14), `APK_BENCH_ROSTER` is tried first and a roster found nowhere is said once per hunt naming every path and the cwd (`scanner.rs`); the instrument library is `APK_INSTRUMENTS_DIR`, else config.ini `instruments_dir` — the `CARGO_MANIFEST_DIR/../../../INSTRUMENTS` fallback is gone and a missing library is a 🛑 at boot (`main.rs` `library()`).
- **One API: PyO3 surface retired** — the `python` feature, `pyo3`/`futures`, the cdylib and the modules behind it (`connect`, `get_idn`, `reset`, `status`, `error_check`, `resource_manager`, `proxy`, `mqtt/` with its second MQTT publisher/listener, and `pyvisa_wrapper`'s three PyVISA sessions) are deleted; nothing in the tree enabled the feature (oaRustCore and the orchestrator dropped the crate at PLAN-3316.01 6.6; checked Core's manifests and lock). Git history keeps them. The engine lockfile loses `pyo3`/`futures` from `apkaudio-visa`'s entry (handoff to DISCOVERY.Engine to commit it).
- **Consumer contract test** — `visa_scan/pass/identified.rs` `consumer_contract`: a fake `*IDN?` sighting run through `identify` → `stamp_presence` → `dev_id` → `bus_topics::device_prefix` → `DocStore::put`, asserting the topic shape `Device/{type}/{model}/{dev}`, the `{prefix}/Write` leaf against the write wildcard, and the keys `devices_from_collected` reads (`connected` "1", fresh `verified_at`, `model`, `resource`, `serial`, `status`).
- **Engine depends on known-devices, not on this crate** — already true: DISCOVERY.Engine `SRC/ENGINE/Cargo.toml` names `apkaudio-known-devices` only (its `reporter.rs` mentions `apkaudio_visa::device_doc` in a comment). Nothing further.
- **Shared `APK_SERIAL_SETTINGS` parser** — `serial_hunter::{Flow, LineSettings, parse_settings}` are `apkaudio_contracts::serial_settings` re-exported; `pinned_from` resolves through `SerialPins` (serial > tty > `*`); the `serialport` translation is the extension trait `SerialportLine`. Same serde spelling, so the on-disk cache still reads. PLUGIN.SERIAL_COM uses the same module.
- **LIB.BENCH serial rule** — `identified::usable_serial` asks `apkaudio_bench::device_doc::usable_serial` (all-zeros, none, n/a, na, unknown are placeholders) instead of its own copy.
- **CI pinned** — `.github/workflows/ci.yml` → `plugin-ci.yml@sdk-v0.5`.
- **RP-08 / RP-04 / RP-11 / RP-14** (from the SDK/contracts audit) — delivered by commit a5f1643.
- **RP-08, the example too** — `examples/serial_probe.rs` dials `apk_plugin_runner::broker_address()` (`MQTT_HOST`/`MQTT_PORT`) or `--mqtt host[:port]`, no longer a literal `127.0.0.1:1883`.
- **RP-15 — kept by design** — owner decision 2026-10-31: NODE.BareMetal presents VISA's panels; no `panel!` here (checklist exception, PRINCIPLES).

Verified: `cargo test -p apkaudio-visa` in `DISCOVERY.Engine/SRC` — 81 lib + 16 bin tests pass. Part of the plugin image `apk-plugins:local` (container Plugin-VISA).
- **SDK bus session** (W02) — the four hand-built `MqttOptions` (scanner, write daemon, heartbeat, boot harvest) are `apk_plugin_runner::session::Session::new("visa", <role>)`: credentials, keep-alive and a per-process client id from the runner (the fixed `apkaudio-visa-*` ids could collide between two nodes on one broker). Verified: 81 + 16 tests pass.
- **Pinned by tag** — SDK `sdk-v0.6` (repinned by the peer, 9d296e1) carries contracts 0.2.0 and the runner session; `apkaudio-bench` moved from `rev = 9b71355…` to `tag = "bench-v0.2.0"`. Verified: `cargo test -p apkaudio-visa` in the engine (81 + 16) and a standalone `git archive` tree against the tags (81 + 16), so plugin CI is green again.
- **SDK repinned to `sdk-v0.7`** (c7a1dcf) — `SRC/Cargo.toml` takes the runner and contracts, and `.github/workflows/ci.yml` calls `plugin-ci.yml`, at the same tag; it ships `docker/plugin-volumes.yml`, so plugin CI's standalone compose check resolves. Verified 2026-10-31: `git archive HEAD` alone, `cargo test` against GitHub — 81 lib + 16 bin tests pass; plugin-ci's compose step reproduced (`plugin-base.yml` + `plugin-volumes.yml` from `sdk-v0.7`, `docker compose config -q`) passes.
- **SDK `sdk-v0.9`** (PLAN-3432.01) — `SRC/Cargo.toml` takes the SDK at `tag = "sdk-v0.9"`; `.github/workflows/ci.yml` calls `plugin-ci.yml@sdk-v0.9`. Verified 2026-10-31: the tree alone (`git archive`, no `.cargo` patch) against GitHub, `cargo test --workspace --locked` in `SRC` — 97 pass; one `apkaudio-contracts` in the lock.

## Delivered 2026-11-11 – 2026-11-12

From this repository's own commits (the commit message is the record):

- fix(visa): a /Write may carry its asker's id and its /Reply says it back (ROAD-3616) (`c52d867`)
- feat(visa): opt-in per-job exchange trace for 🐞 Retry with debug (`faa396d`)
- fix(visa): a socket query that gives up sends DCL on its model's LAN control port (ROAD-3673) (`0c1e3e0`)
- fix(visa): one holder per serial port — the boot scan waits for the write daemon's exchange instead of racing its open (ROAD-3712) (`67f825e`)
- fix(visa): one hung GPIB address no longer darkens its gateway — per-address backoff, device_abort on the abort channel (ROAD-3723) (`22baf36`)
- fix(visa): a restart is not the instrument, a dead gateway is one gateway ticket (ROAD-3732) (`7f47983`)
- pin sdk-v2.4 (ROAD-3731: contracts 2.4.0 published) (`f8f39c7`)
- ROAD-3731: error/warn prints go through apk_plugin_runner::elog! (31 lines) so they reach System/Log/<token>/<level> (`bd05438`)
- instrument.rs: inline tests moved to instrument/tests.rs (ROAD-3758) (`b6000fc`)
- vxi11.rs: framing and turn-taking split into vxi11/xdr.rs and vxi11/link.rs (ROAD-3758) (`da8b1d6`)
- ROAD-3779: every loopback test gets its own host, so the turn table never couples them (`eda2ef5`)

## Releases
- **Released `2.0.0`, tag `v2.0.0`** (2026-11-01, ROAD-3452, the owner's V2) — on `sdk-v2.0` (contracts 2.0.0); every manifest says 2.0.0; GitHub release `v2.0.0`.
