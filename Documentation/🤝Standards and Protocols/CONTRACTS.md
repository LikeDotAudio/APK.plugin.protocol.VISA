# Contracts — PLUGIN.VISA

Token `visa`. Root `APK.audio/System/Protocols/visa`. Every topic is built by the contracts crate (`SRC/src/bus_topics.rs:28`).

## Topics written
| Topic | Retained | Kept at |
|---|---|---|
| `Device/<Type>/<Model>/Dev<id>` (one document per instrument) | yes | `SRC/src/bin/apk-visa/visa_scan/pass/attribute.rs:108` |
| `.../Read` text answer | yes | `SRC/src/bin/apk-visa/visa/write_daemon/worker.rs:373` |
| `.../Read` binary block | no | `SRC/src/bin/apk-visa/visa/write_daemon/worker.rs:371` |
| `.../Reply` | no | `SRC/src/bin/apk-visa/visa/write_daemon/reply.rs:31` |
| `.../Write` cleared with an empty payload after a query | yes | `SRC/src/bin/apk-visa/visa/write_daemon/worker.rs:391` |
| `.../Trace/<id>` | only for a traced write | `SRC/src/bin/apk-visa/visa/write_daemon/envelope.rs:65` |
| `Scan/State` (`scanning` or `idle`), `Scan/Log` (JSON log line, QoS 0) | State yes, Log no | `SRC/src/bin/apk-visa/visa/narration.rs:29-78`, `SRC/src/bus_topics.rs:68-74` |
| `APK.audio/Discovery/visa/<id>` (presence) | yes | `SRC/src/bin/apk-visa/visa/sighting.rs:71` |

The runner adds `config`, `incoming/state`, `incoming/api`, telemetry and the self test.

## Topics read
| Topic | Rule | Kept at |
|---|---|---|
| `Device/+/+/+/Write` | empty payload ignored; held during the hour | `SRC/src/bin/apk-visa/visa/write_daemon/router.rs:136` |
| `Device/Rescan`, `Device/Clear` | a retained message is ignored | `SRC/src/bin/apk-visa/visa/write_daemon/router.rs:56-104` |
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
`SRC/config.ini` `[visa]` holds every tunable. The keys that the code reads are listed in `SRC/agent.toml` `[config] reads`. A missing key stops the agent (`SRC/src/settings.rs:325-327`). `APK_PLUGIN_CONFIG` replaces any subset.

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
| Input files | file, read | `instruments_dir`, `bench_roster`, `known_devices`, `declarations`, `gateway_lists`: search paths in `config.ini` | `SRC/config.ini`, `SRC/src/settings.rs:252-256` |
| E5810 gateway web pages (TCP `gateway_http_port` 80) | HTTP client | `gateway_find_page` walks the bus; `gateway_expire_page` frees a stale lock | `SRC/src/scanner.rs:115-207`, `SRC/src/instrument.rs:715` |

## Device document fields
| Fields | When | Kept at |
|---|---|---|
| `manufacturer`, `model`, `serial`, `firmware`, `raw_idn` | parsed from `*IDN?` | `SRC/src/instrument.rs:141` |
| `resource`, `status`, `device_type`, `notes` | identified unit | `SRC/src/bin/apk-visa/visa_scan/pass/identified.rs:11-23` |
| `connected`, `reachable`, `last_online`, `online_since`, `verified_at` | presence; the heartbeat sets `status` `identified` or `unreachable` | `SRC/src/bin/apk-visa/visa_scan/pass/identified.rs:65-104`, `SRC/src/bin/apk-visa/visa/heartbeat/daemon.rs:281-328` |
| `status` `declared`, `listed` or `unreachable`, `evidence`, `always_on` | declared units and silent units on a gateway bus | `SRC/src/bin/apk-visa/visa_scan/pass/declared_presence.rs:69-118`, `SRC/src/bin/apk-visa/visa_scan/pass/unknown.rs:64-77` |
| `declared`, `declaration`, `declaration_state` (`seen` or `mismatch`), `problem` (`declaration_mismatch`), `problem_detail` | a unit in `declared.json` | `SRC/src/bin/apk-visa/visa_scan/pass/identified.rs:38-54`, `SRC/src/bin/apk-visa/visa_scan/pass/declared.rs:119-121` |
| `asset_tag`, `presence_topic` | unit without a serial; present unit | `SRC/src/bin/apk-visa/visa_scan/pass/attribute.rs:49-105` |
| `port`, `line_state`, `evidence`, `adapter`, `usb_serial`, `line_settings` | serial ports; `status` is `identified`, `unidentified`, `port-busy` or `skipped` | `SRC/src/serial_publish/mod.rs:101-155`, `SRC/src/serial_hunter/finding.rs:24-30` |
| `activity` | `busy`, `ready`, `standby` | `SRC/src/activity.rs:30-34`, `SRC/src/bin/apk-visa/visa/write_daemon/worker.rs:161-164` |
| `error` | the instrument error queue, joined with `\|` | `SRC/src/bin/apk-visa/visa/write_daemon/worker.rs:322-327` |
| `ear_check` (`asked_at`, `command`, `question`, `answer_topic_leaf`, `answer`, `answered_at`), `ear_proven_at` | listen-only unit; `status` `proven by ear` after a yes | `SRC/src/bin/apk-visa/visa/ear_proof.rs:78-89`, `SRC/src/bin/apk-visa/visa/ear_proof.rs:175-183` |
| `last_chime`, `last_chime_at`, `last_chime_ok` | top-of-the-hour commands | `SRC/src/bin/apk-visa/visa/declared_registry.rs:148-151` |

A scan also clears `Write` and `Read` of each instrument with a retained empty payload (`SRC/src/bin/apk-visa/visa_scan/pass/attribute.rs:111-112`). A device that is gone gets a retained empty document (`SRC/src/bin/apk-visa/visa/publish.rs:74-77`). The old per-field leaves are cleared too (`SRC/src/bin/apk-visa/visa/publish.rs:81-88`).

## More Write, Reply and Trace fields
| Field | Meaning | Kept at |
|---|---|---|
| `correlation_id` | string or number; echoed in the Reply and in each trace step | `SRC/src/bin/apk-visa/visa/write_daemon/envelope.rs:28-34` |
| `elapsed_ms`, `held`, `stopped`, `gateway_failed` | timing and why a command was not run | `SRC/src/bin/apk-visa/visa/write_daemon/worker.rs:128-316` |
| `failures_in_row`, `cleared`, `instrument_errors`, `error_queue_unread` | diagnosis of a failed command | `SRC/src/bin/apk-visa/visa/write_daemon/diagnose.rs:20-27` |
| `red_flag.scope`, `red_flag.gateway` | the gateway failed, not the unit | `SRC/src/bin/apk-visa/visa/write_daemon/red_flag.rs:50-53` |
| `trace` (Reply) and `seq`, `t_ms`, `step` (each `Trace/<id>` message) | only with `"trace": true` | `SRC/src/trace.rs:55-69`, `SRC/src/bin/apk-visa/visa/write_daemon/reply.rs:68-75` |
| `block.bytes`, `block.format` (`bmp`, `png`, `tiff`, `jpeg`, `gif`, `hoyi`, `binary`), `block.base64` | binary reply | `SRC/src/bin/apk-visa/visa/write_daemon/reply.rs:122-156` |

A command with `?`, or with a header in `reply_without_query`, waits for an answer (`SRC/src/settings.rs:289-295`). A `*RST` or `RESET` asks for a new scan (`SRC/src/bin/apk-visa/visa/write_daemon/worker.rs:180-189`). The `EarProof` payload is `{"heard": true}` with optional `asked_at` and `answered_at`, or a bare `1`, `0`, `true`, `false`, `yes`, `no`, `heard`, `not heard` (`SRC/src/bin/apk-visa/visa/ear_proof.rs:118-137`).

`Time/Hour` payload: `phase` (`running`, `boom`, `reconnecting`, `self_test`) and `until` (ISO 8601). It ends itself 2 s after `until` (`SRC/src/the_hour.rs:30-91`).

## Instrument sheets and declarations (files)
| Contract | Detail | Kept at |
|---|---|---|
| Sheet block `declared` | `always_on`, `listen_only`, `on_connect`, `on_the_hour` (KOMAND command names), `on_the_hour_gap_ms`, `ear_check` | `SRC/src/bin/apk-visa/visa_scan/pass/declared.rs:248-277` |
| `declared.json` | `declarations.<locator>`: `model`, `tag`, `declared_by`, `declared_at`, `note`, `confirmed_by`, `confirmed_at` | `SRC/src/declarations.rs:130-156` |
| `knownDevices.json` | per model: `manufacturer`, `type`, `notes`, `lan_control_port` | `SRC/src/known_devices.rs:7-21` |
| bench roster | JSON `devices[].resource` | `SRC/src/scanner.rs:495-514` |
| gateway list | JSON array of addresses | `SRC/src/scanner.rs:385-389` |
| `asset_tags` / `APK_ASSET_TAGS` | `locator=TAG; ...`; locator is a USB adapter serial, port path, tty or resource | `SRC/src/asset_tags.rs:81-147` |
| `gui/manifest.json`, `gui/*/` | panels `Serial_Port` (tab `13_Serial`, BIM `protocol/serial-port`) and `Unknown_Instrument` (tab `14_Unknown`, BIM `protocol/unknown-instrument`) | `SRC/gui/manifest.json` |

## Wire protocols and hardware
| Contract | Detail | Kept at |
|---|---|---|
| Portmapper | UDP `portmapper_port` 111, program 100000 v2 GETPORT; fallback TCP 1024 | `SRC/src/vxi11.rs:50-53`, `SRC/src/vxi11.rs:216-239` |
| VXI-11 | core 395183 v1: create_link 10, write 11, read 12, clear 15, destroy_link 23; abort channel 395184 v1 | `SRC/src/vxi11.rs:56-67` |
| Raw socket | command plus `\n`; reply ends on a newline or a whole `#` or `HOYI` block; `DCL` on a model's LAN control port after a lost query | `SRC/src/instrument.rs:364-423`, `SRC/src/instrument.rs:590-600` |
| USBTMC | `/dev/usbtmc*` found through `/sys/class/usbmisc`; USBDEVFS_RESET and USBTMC clear ioctls | `SRC/src/usbtmc.rs:27-96`, `SRC/src/usbtmc.rs:137-240` |
| Serial | ports from `/sys/class/tty`, `/proc/consoles` excluded; baud and framing ladder; `*IDN?`, `ID?`, `U0X` | `SRC/src/serial_hunter/triage.rs:29-106`, `SRC/src/serial_hunter/ladder.rs:18-42` |
| Discovery | mDNS types, subnet sweep and `route_probe` | `SRC/config.ini` (`mdns_service_types`, `sweep_subnets`), `SRC/src/scanner.rs:356-378` |

## Lifecycle
SIGTERM stops new exchanges and waits at most `shutdown_grace_ms` for open links (`SRC/src/bin/apk-visa/main.rs:138-155`). The agent exits when the scan task ends (`SRC/src/bin/apk-visa/main.rs:115-127`). The heartbeat stops if `APKAUDIO_VISA_HEARTBEAT_SECS` is 0 (`SRC/src/bin/apk-visa/visa/heartbeat/daemon.rs:32-41`). `serial_probe` also takes a publish root as an argument; with it, the example publishes retained `<root>/Device/...` rows (`SRC/examples/serial_probe.rs:30-110`).

## Source comment that is wrong
The comment at `SRC/config.ini:2` says the config is published at `APK.audio/System/Config/visa`. The comment at `SRC/config.ini:13-14` says `APK.audio/System/Protocols/visa/config`. The two do not agree.

## Names in the source that are not contracts

The source holds these names. Each one is not a contract, for the reason given.

| Name | File and line | Why |
|---|---|---|
| `APK.audio/System/Protocols/visa/Device/DMM/34401A/DevttyUSB2` | `SRC/src/bin/apk-visa/visa_scan/pass/serial.rs:76` | test value in unit test code: instance of pattern `APK.audio/System/Protocols/<protocol>/Device/<device path>` |
| `APK.audio/System/Protocols/visa/Harvest/12-34` | `SRC/src/bus_topics.rs:100` | test value in unit test code: instance of pattern `APK.audio/System/Protocols/visa/Harvest/{nonce}` |
| `APK.audio/System/Protocols/visa/Device/Power_Supply/E3631A/Dev730-4` | `SRC/src/bus_topics.rs:108` | test value in unit test code: instance of pattern `APK.audio/System/Protocols/<protocol>/Device/<device path>` |

## Audit coverage
Read, line by line: `SRC/src/**` (library, `bin/apk-visa`, `vxi11`, `serial_hunter`, `serial_publish`), `SRC/examples/serial_probe.rs`, `SRC/Cargo.toml`, `SRC/agent.toml`, `SRC/config.ini`, `SRC/gui/manifest.json`, the compose file, CI and `.gitignore`. Comment lines were skipped in most files. In large files, trailing test modules were not read.

Sampled only: the panel files in `SRC/gui/Serial_Port/` (`cad.json` and `probe.json` are copies of the `.cad.json` and `.probe.json` files).

Not read: `SRC/src/instrument/tests.rs`, `SRC/src/serial_publish/tests.rs`, `SRC/src/vxi11/tests.rs`, `SRC/src/bin/apk-visa/visa/test_support.rs`, `SRC/src/test_hosts.rs`, the DXF files, the panel files in `SRC/gui/Unknown_Instrument/`, `README.md`, the other documents, and the shared SDK crates.
