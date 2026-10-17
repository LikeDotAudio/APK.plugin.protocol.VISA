# APK:plugin:VISA

VISA — instrument discovery and SCPI, in Rust: a native VXI-11 client, raw SCPI sockets and the serial hunter. No Python at run time.

| | |
|---|---|
| **Recipe** | `Docker/docker-compose.yml` — service `visa`, container `Plugin-VISA`, profile `instruments`, the default plugin image `apk-plugins:local` (built by `DISCOVERY.Engine/Docker/Dockerfile`, target `plugins`) |
| **Binary** | `apk-visa` (`SRC/src/bin/apk-visa/`) on `apk-plugin-runner`: the scan, the heartbeat, the Write daemon and the Rescan / Clear / Refresh triggers. Was the orchestrator's `services/visa*.rs` until PLAN-3316.01 step 6.6 |
| **Source** | `SRC/` (this repository — https://github.com/LikeDotAudio/APK.plugin.protocol.VISA.git) — `apkaudio-visa` (feature `python` for oaRustCore only — `apk-visa` never enables it), `SRC/gui`, `SRC/examples` |
| **Workspace** | `discovery/SRC/Cargo.toml`; oaRustCore (Core) still depends on it by path for its Python module. The orchestrator does NOT: it reads the bench through `LIBRARY/LIB.BENCH` |
| **Needs** | `INSTRUMENTS/_komand/knownDevices.json` at BUILD time (`build.rs`); at RUN time the declared sheets under `APK_INSTRUMENTS_DIR` (the image stages the `*.gui` / `*.komand` files at `/opt/apk/Instruments`), and the host `/dev` + tty cgroup rules for serial VISA. Nothing else: the probe and the write are native |
| **Transports** | `TCPIP::<host>::<device>::INSTR` and `TCPIP::<host>::INSTR` (VXI-11, `SRC/src/vxi11.rs`: portmapper GETPORT, create_link / device_write / device_read / device_clear / destroy_link, replies matched by xid, the link destroyed on every path out and on SIGTERM), `TCPIP::<host>::<port>::SOCKET` (raw SCPI, newline terminated), `ASRL…::INSTR` (the serial hunter, at declared or negotiated settings — never a guess). `USB…` and local `GPIB…` return a clear error: the image carries no USBTMC or linux-gpib backend |
| **Config** | `SRC/config.ini` `[visa]` holds EVERY tunable — timeouts, portmapper / fallback / SOCKET / gateway ports, BULK keywords, sweep subnets and concurrency, mDNS types, extra `candidates`. No defaults in code (`SRC/src/settings.rs`); `APK_PLUGIN_CONFIG` overrides any subset |
| **Bus** | `System/Protocols/visa/Device/…` (one retained document per instrument, `/Write` → `/Read` + `/Reply`), `…/Scan/State` (retained; each live one is the orchestrator's cue to redraw the Discovered tab), `…/Scan/Log`, `…/Device/Rescan`, `…/Device/Clear`, `…/Device/Refresh` (one ASRL resource), `Discovery/visa/{id}` presence, and the runner's `config` / `incoming/{state,api,telemetry,selftest*}` |

Was `APK:BareMetal/PLUGINS/PLUGIN:protocol:VISA`. Publishing to its Write topics executes SCPI on real hardware, which is why every broker port on this bench is loopback unless it is authenticated.

---

*© 2026 — Written & Maintained by Anthony P. Kuzub. MIT Licence.*
