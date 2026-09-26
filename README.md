# APK:plugin:VISA

VISA — instrument discovery and SCPI, as a Rust crate with a Python face.

| | |
|---|---|
| **Recipe** | `Docker/docker-compose.yml` — service `visa`, container `Plugin-VISA`, profile `instruments`, image `apk-plugins-python:local` (built by `discovery/Docker/Dockerfile`) |
| **Binary** | `apk-visa` (`SRC/src/bin/apk-visa/`) on `apk-plugin-runner`: the scan, the heartbeat, the Write daemon and the Rescan / Clear / Refresh triggers. Was the orchestrator's `services/visa*.rs` until PLAN-3316.01 step 6.6 |
| **Source** | `SRC/` (this repository — https://github.com/LikeDotAudio/APK.plugin.protocol.VISA.git) — `apkaudio-visa` (feature `python` for oaRustCore), `SRC/gui`, `SRC/examples`, `SRC/Test` |
| **Workspace** | `discovery/SRC/Cargo.toml`; oaRustCore (Core) still depends on it by path for its Python module. The orchestrator does NOT: it reads the bench through `LIBRARY/lib:BENCH` |
| **Needs** | `INSTRUMENTS/_komand/knownDevices.json` at BUILD time (`build.rs`); at RUN time the declared sheets under `APK_INSTRUMENTS_DIR` (the image stages the `*.gui` / `*.komand` files at `/opt/apk/Instruments`), `python3` + pyvisa for the probe and the write, and the host `/dev` + tty cgroup rules for serial VISA |
| **Bus** | `System/Protocols/visa/Device/…` (one retained document per instrument, `/Write` → `/Read` + `/Reply`), `…/Scan/State` (retained; each live one is the orchestrator's cue to redraw the Discovered tab), `…/Scan/Log`, `…/Device/Rescan`, `…/Device/Clear`, `…/Device/Refresh` (one ASRL resource), `Discovery/visa/{id}` presence, and the runner's `config` / `incoming/{state,api,telemetry,selftest*}` |

Was `APK:BareMetal/PLUGINS/PLUGIN:protocol:VISA`. Publishing to its Write topics executes SCPI on real hardware, which is why every broker port on this bench is loopback unless it is authenticated.

---

*© 2026 — Written & Maintained by Anthony P. Kuzub. MIT Licence.*
