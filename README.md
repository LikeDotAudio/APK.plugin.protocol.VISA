# APK:plugin:VISA

VISA — instrument discovery and SCPI, in Rust: a native VXI-11 client, raw SCPI sockets and the serial hunter. No Python at run time.

| | |
|---|---|
| **Recipe** | `Docker/docker-compose.yml` — service `visa`, container `Plugin-VISA`, profile `instruments`, the default plugin image `apk-plugins:local` (built by `DISCOVERY.Engine/Docker/Dockerfile`, target `plugins`) |
| **Binary** | `apk-visa` (`SRC/src/bin/apk-visa/`) on `apk-plugin-runner`: the scan, the heartbeat, the Write daemon and the Rescan / Clear / Refresh triggers. Was the orchestrator's `services/visa*.rs` until PLAN-3316.01 step 6.6 |
| **Source** | `SRC/` (this repository — https://github.com/LikeDotAudio/APK.plugin.protocol.VISA.git) — `apkaudio-visa` (one API: the `apk-visa` agent's library; the PyO3 `python` feature was retired 2026-10-30), `SRC/gui`, `SRC/examples` |
| **Workspace** | `PODS/POD.THICK/DISCOVERY.Engine/SRC/Cargo.toml` (member `members/PLUGIN.VISA`). Nothing else links it: oaRustCore and the orchestrator dropped it (PLAN-3316.01 step 6.6) and read the bench through `LIBRARY/LIB.BENCH`; the engine takes `apkaudio-known-devices`, not this crate |
| **Needs** | `PODS/POD.THICK/INSTRUMENTS/_komand/knownDevices.json` at BUILD time, through the `apkaudio-known-devices` crate (git rev from APK.plugin.instruments.VISA; patched to the local folder in the monorepo); at RUN time the declared sheets under `APK_INSTRUMENTS_DIR`, else config.ini `instruments_dir` (the image stages the `*.gui` / `*.komand` files at `/opt/apk/Instruments`), and the host `/dev` (bound read-only at `/host-dev`) + the tty and USB cgroup rules in the compose file for serial and USBTMC. Nothing else: the probe and the write are native |
| **Transports** | `TCPIP::<host>::<device>::INSTR` and `TCPIP::<host>::INSTR` (VXI-11, `SRC/src/vxi11.rs`: portmapper GETPORT, create_link / device_write / device_read / device_clear / destroy_link, replies matched by xid, the link destroyed on every path out and on SIGTERM), `TCPIP::<host>::<port>::SOCKET` (raw SCPI, newline terminated), `ASRL…::INSTR` (the serial hunter, at declared or negotiated settings — never a guess; `APK_SERIAL_SETTINGS`, compose default `*=9600 7E2`, pins every port and skips the ladder), `USB<n>::0x<vid>::0x<pid>[::<serial>]::INSTR` (USBTMC through the kernel's `usbtmc` driver, `/dev/usbtmcN` matched to the resource through sysfs — `SRC/src/usbtmc.rs`). A local `GPIB…` board returns a clear error: the image carries no linux-gpib; a GPIB instrument behind a LAN gateway is `TCPIP::<gateway>::gpibN,M::INSTR` |
| **Config** | `SRC/config.ini` `[visa]` holds EVERY tunable — timeouts, portmapper / fallback / SOCKET / gateway ports, BULK keywords, sweep subnets and concurrency, mDNS types, extra `candidates`, where the bench roster and gateway lists may be (`bench_roster`, `gateway_lists`), and the presence window the runner's tracker reads (`presence_protocols`, `presence_inactive_after_s` = the 300 s trust window). No defaults in code (`SRC/src/settings.rs`); `APK_PLUGIN_CONFIG` overrides any subset |
| **Bus** | `APK.audio/System/Protocols/visa/Device/{Type}/{Model}/Dev<id>` (`<id>` from `apkaudio_bench::dev_id`; one retained document per instrument, `/Write` → `/Read` + `/Reply`; a mute port is `Serial_Port`, an unrecognised `*IDN?` is `Device/Unknown/Unknown/Dev<id>`), `…/Scan/State` (retained; each live one is the orchestrator's cue to redraw the Discovered tab), `…/Scan/Log`, `…/Device/Rescan`, `…/Device/Clear`, `…/Device/Refresh` (one ASRL resource), `Discovery/visa/{id}` presence (the runner's tracker), and the runner's `config` / `incoming/{state,api,telemetry,selftest*}` |

| **Asset tags** | `asset_tags` in `config.ini` or `APK_ASSET_TAGS`: `locator=TAG; …`. An instrument with no serial of its own (the HP 34401A meters answer serial `0`; the HP 3235 answers nothing) is filed under the tag the operator declares, matched by USB adapter serial, then USB port path, then tty name, then resource (`SRC/src/asset_tags.rs`). The tag rides as `asset_tag` beside the instrument's own `serial` |
| **GUI** | `SRC/gui/manifest.json` declares the two families this crate emits itself — `Serial_Port` (tab `13_Serial`) and `Unknown_Instrument` (tab `14_Unknown`) — with their panels in `SRC/gui/` |

Was `APK:BareMetal/PLUGINS/PLUGIN:protocol:VISA`. Publishing to its Write topics executes SCPI on real hardware, which is why every broker port on this bench is loopback unless it is authenticated.

**Documents**: [Manual](Documentation/%F0%9F%A7%A9Manual%20and%20Artifacts/MANUAL.md) · [Contracts](Documentation/%F0%9F%A4%9DStandards%20and%20Protocols/CONTRACTS.md) · [Character](Documentation/%F0%9F%8F%9BPhilosophy/CHARACTER.md) · [Ideas](Documentation/%F0%9F%92%A1Notes%20and%20Ideas/DEVELOPMENT-IDEAS.md)

## Run, build, test

```bash
COMPOSE_PROFILES=instruments docker compose -f 'PODS/POD.THICK/PLUGINS/PLUGIN.VISA/Docker/docker-compose.yml' up -d --build

# From PODS/POD.THICK/DISCOVERY.Engine/SRC (the workspace root):
cargo test -p apkaudio-visa                                 # the library and the apk-visa binary's tests
cargo run -p apkaudio-visa --example serial_probe            # one serial hunt by hand; writes nothing to MQTT by default
```

| Environment | What |
|---|---|
| `APK_INSTRUMENTS_DIR` | the instrument library; else config.ini `instruments_dir` (`/opt/apk/Instruments`). No fallback into a sibling checkout: a hand run sets it to `PODS/POD.THICK/INSTRUMENTS`, and a missing directory is said at boot |
| `APK_BENCH_ROSTER` | the bench roster file, tried before config.ini `bench_roster`; none found is said once per hunt |
| `APK_VISA_NO_SCAN=1` | skip the first sweep and come up on what the bus already holds |
| `APKAUDIO_VISA_SCAN_INTERVAL_SECS`, `APKAUDIO_VISA_HEARTBEAT_SECS` | scan and heartbeat pacing |
| `APK_SERIAL_DEV_DIR`, `APK_SERIAL_SETTINGS`, `APK_SERIAL_DENYLIST` | where the host's ttys are, pinned line settings (grammar and rule: `apkaudio_contracts::serial_settings`, shared with PLUGIN.SERIAL_COM), ports never touched |
| `APK_ASSET_TAGS` | operator asset tags (above) |
| `APK_PLUGIN_CONFIG` | a `config.ini` replacing the compiled-in one |

## When something goes wrong

- A `config.ini` missing a key stops the agent at boot, naming the key (`settings::settings()` is read before the
  scan starts); the runner exits non-zero and Docker restarts it.
- **SIGTERM closes links before it exits.** New exchanges are refused, in-flight ones go straight to
  `destroy_link`, and the process waits up to `shutdown_grace_ms` — because a VXI-11 link abandoned mid-exchange
  stays open on an E5810 for 7200 s (`close_links`, `SRC/src/bin/apk-visa/main.rs`).
- **A failed Write asks the instrument why.** The error queue is drained with `error_query` (up to
  `error_drain_max`) and what it holds rides on `/Reply` as the reason; after `failures_before_clear` failures in
  a row on one instrument, `clear_command` (`*CLS`) is sent (`visa/write_daemon/diagnose.rs`).
- Every instrument is re-verified by the heartbeat; one that stops answering as itself loses its presence claim
  (`visa/heartbeat`, `visa/sighting.rs`).
- The scan loop runs as a spawned task the agent watches: a scan task that returns or panics ends
  the agent, and the runner exits so the container restarts. The loop calls `apk_plugin_runner::tick()` at every
  pass stage and every 15 s between passes, so a pass wedged past `APK_PLUGIN_STALL_SECS` (120 s) is an exit too.

## Philosophy

- **Native, not wrapped.** The probe and the write are Rust — VXI-11, raw SCPI sockets, USBTMC through the
  kernel, the serial hunter — with no Python at all (the PyO3 feature is retired)
  (`SRC/Cargo.toml`, `SRC/src/bin/apk-visa/main.rs`).
- **Every tunable is in `config.ini`, no default in code** (`SRC/src/settings.rs`).
- **Identity is a serial, never a port.** An instrument with no serial is named by the operator's declared asset
  tag rather than by the port it happens to be on (`SRC/src/asset_tags.rs`). The device *topic*
  `Device/{Type}/{Model}/Dev<id>` takes `<id>` from `apkaudio_bench::dev_id` — the GPIB/serial address (a cable,
  the operator's wiring) or a USB/LAN serial — never scan order (`visa_scan/pass/*.rs`, `resource_manager.rs`).
- **Serial settings are declared or negotiated, never guessed.** A blind baud ladder made the HP 34401A meters
  beep; `APK_SERIAL_SETTINGS` pins them (`SRC/src/serial_hunter/`, `Docker/docker-compose.yml`).
- **Unreachable is dead, trust decays.** Presence is claimed only for an instrument that just answered as itself,
  and the heartbeat paces one rotation of the bench inside the trust window (`visa/sighting.rs`,
  `visa/heartbeat/pacing.rs`).
- **Leave the hardware as you found it.** Links are destroyed on every path out, including SIGTERM.
- **Unknown is said, not guessed.** An `*IDN?` reply not in the knowledge base is filed as `Unknown_Instrument`;
  a mute port as `Serial_Port` (`SRC/src/known_devices.rs`, `SRC/src/serial_publish/mod.rs`).
- **Writing SCPI touches real hardware.** The Write topics execute on instruments, which is why every broker on
  this bench is loopback unless it is authenticated.

## Wiki

The depth — principles, architecture, delivery, smoke results — is in the wiki: [Documentation/README.md](Documentation/README.md).

## Plans

Plans live only in `Documentation/🛣Roadmap/roadmap.htm` at the root of APK.audio.

---

*© 2026 — Written & Maintained by Anthony P. Kuzub. MIT Licence.*

<!-- wiki:smoke -->
**Smoke test** — ✅ PASS 2/2 since 2026-10-30 12:51 EDT — [results](Documentation/%F0%9F%A7%A9Manual%20and%20Artifacts/SMOKE.md)
<!-- /wiki:smoke -->
