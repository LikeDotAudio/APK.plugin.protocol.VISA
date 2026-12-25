# Contracts — PLUGIN.VISA

Token `visa`. Root `APK.audio/System/Protocols/visa`. Every topic is built by the contracts crate (`SRC/src/bus_topics.rs:28`).

## Topics written
| Topic | Retained | Kept at |
|---|---|---|
| `Device/<Type>/<Model>/Dev<id>` (one document per instrument) | yes | `SRC/src/bin/apk-visa/visa_scan/pass/attribute.rs:85` |
| `.../Read` text answer | yes | `SRC/src/bin/apk-visa/visa/write_daemon/worker.rs:368` |
| `.../Read` binary block | no | `SRC/src/bin/apk-visa/visa/write_daemon/worker.rs:371` |
| `.../Reply` | no | `SRC/src/bin/apk-visa/visa/write_daemon/reply.rs:14` |
| `.../Write` cleared with an empty payload after a query | yes | `SRC/src/bin/apk-visa/visa/write_daemon/worker.rs:389` |
| `.../Trace/<id>` | only for a traced write | `SRC/src/bin/apk-visa/visa/write_daemon/envelope.rs:65` |
| `Scan/State`, `Scan/Log` | State yes | `SRC/src/bus_topics.rs` |
| `APK.audio/Discovery/visa/<id>` (presence) | yes | `SRC/src/bin/apk-visa/visa/sighting.rs:71` |

The runner adds `config`, `incoming/state`, `incoming/api`, telemetry and the self test.

## Topics read
| Topic | Rule | Kept at |
|---|---|---|
| `Device/+/+/+/Write` | empty payload ignored; held during the hour | `SRC/src/bin/apk-visa/visa/write_daemon/router.rs:136` |
| `Device/Rescan`, `Device/Clear` | a retained message is ignored | `SRC/src/bin/apk-visa/visa/write_daemon/router.rs:59` |
| `Device/Refresh` | payload is one `ASRL` resource; retained ignored | `SRC/src/bin/apk-visa/visa/write_daemon/router.rs:91` |
| `.../EarProof` | the answer of a person; retained ignored | `SRC/src/bin/apk-visa/visa/ear_proof.rs:30` |
| `APK.audio/Time/Hour` | holds writes and probes | `SRC/src/the_hour.rs:30` |

The list of subscriptions is one function (`SRC/src/bin/apk-visa/visa/write_daemon/topics.rs:26`).

## Write and Reply
| Field | Meaning | Kept at |
|---|---|---|
| payload | bare SCPI, or JSON `command`, `correlation_id`, `trace` | `SRC/src/bin/apk-visa/visa/write_daemon/envelope.rs:24` |
| `command`, `resource` | what was sent and where | `SRC/src/bin/apk-visa/visa/write_daemon/reply.rs:109` |
| `raw` / `block` / `done` / `error` | the outcome; `block` is base64 with size and format | `SRC/src/bin/apk-visa/visa/write_daemon/reply.rs:117` |
| `red_flag` | `kind`, `why`, `elapsed_ms`, `limit_ms`, `slow`, `code` | `SRC/src/bin/apk-visa/visa/write_daemon/red_flag.rs:37` |

The `code` values are `visa_command_failed` and `visa_command_slow`, from `contracts/problems/problems.json`.

## Resources
`TCPIP::<host>::<device>::INSTR`, `TCPIP::<host>::<port>::SOCKET`, `ASRL<tty>::INSTR`, `USB<n>::0x<vid>::0x<pid>[::<serial>]::INSTR`. See `SRC/src/instrument.rs:75`.

## Configuration
`SRC/config.ini` `[visa]` holds every tunable. The keys that the code reads are listed in `SRC/agent.toml` `[config] reads`. A missing key stops the agent (`SRC/src/settings.rs:322`). `APK_PLUGIN_CONFIG` replaces any subset.

| Environment | Effect |
|---|---|
| `APK_INSTRUMENTS_DIR`, `APK_DECLARATIONS`, `APK_BENCH_ROSTER` | instrument sheets, declared units, roster file |
| `APK_SERIAL_DEV_DIR`, `APK_SERIAL_SETTINGS`, `APK_SERIAL_DENYLIST` | tty folder, pinned line settings, ports never touched |
| `APK_ASSET_TAGS` | `locator=TAG; ...` for units with no serial |
| `APK_VISA_NO_SCAN` | skip the first sweep |
| `APKAUDIO_VISA_SCAN_INTERVAL_SECS` | repeat the scan; compose sets 0 |
| `APKAUDIO_VISA_HEARTBEAT_SECS` | heartbeat pause; default 20 |

## Command line
`cargo run -p apkaudio-visa --example serial_probe` runs one serial hunt. It writes nothing to MQTT by default. `--mqtt host:port` selects a broker (`SRC/examples/serial_probe.rs`).

## Ports and container
- 127.0.0.1:8222 `GET /status`, `GET /telemetry` (`SRC/agent.toml`).
- Container `Plugin-VISA`, profile `instruments`, `/dev` read-only at `/host-dev`, device cgroup rules for USB and serial (`Docker/docker-compose.yml`).

## External standards
VXI-11 (ONC RPC, portmapper), raw SCPI sockets, SCPI and IEEE 488.2 common commands, USBTMC, mDNS service discovery for LXI.

## Shared contracts
`apkaudio-contracts` and `apk-plugin-runner` from APK.plugin.SDK; `apkaudio-known-devices` from APK.plugin.instruments.VISA (`SRC/Cargo.toml`). The presence window is `presence_inactive_after_s = 300`.

## Additions: boot harvest, cache file, input files, gateway pages

| Contract | Direction | Detail | Kept at |
|---|---|---|---|
| `APK.audio/System/Protocols/visa/Harvest/{nonce}` | publish and subscribe, not retained | payload `1`. Sent after the two SUBACKs; when it comes back, all retained documents have arrived | `SRC/src/bus_topics.rs:79`, `SRC/src/bin/apk-visa/visa/harvest.rs:68-95` |
| `Device/#` | subscribe (boot) | only retained, non-empty device documents are adopted | `SRC/src/bin/apk-visa/visa/harvest.rs:70-105` |
| `$XDG_CACHE_HOME/apkaudio/serial_ladder.json` (else `$HOME/.cache/…`, else `/tmp/.cache/…`) | file, read and written | the last line settings that worked, one for each USB adapter; pinned settings outrank it | `SRC/src/serial_hunter/cache.rs:16-58` |
| Input files | file, read | `instruments_dir`, `bench_roster`, `known_devices`, `declarations`, `gateway_lists`: search paths in `config.ini` | `SRC/config.ini`, `SRC/src/settings.rs:252-254` |
| E5810 gateway web pages (TCP `gateway_http_port` 80) | HTTP client | `gateway_find_page` walks the bus; `gateway_expire_page` frees a stale lock | `SRC/src/scanner.rs:136-205`, `SRC/src/instrument.rs:715` |

## Names in the source that are not contracts

The source holds these names. Each one is not a contract, for the reason given.

| Name | File and line | Why |
|---|---|---|
| `APK.audio/System/Protocols/visa/Device/DMM/34401A/DevttyUSB2` | `SRC/src/bin/apk-visa/visa_scan/pass/serial.rs:76` | test value in unit test code: instance of pattern `APK.audio/System/Protocols/<protocol>/Device/<device path>` |
| `APK.audio/System/Protocols/visa/Harvest/12-34` | `SRC/src/bus_topics.rs:100` | test value in unit test code: instance of pattern `APK.audio/System/Protocols/visa/Harvest/{nonce}` |
| `APK.audio/System/Protocols/visa/Device/Power_Supply/E3631A/Dev730-4` | `SRC/src/bus_topics.rs:108` | test value in unit test code: instance of pattern `APK.audio/System/Protocols/<protocol>/Device/<device path>` |
