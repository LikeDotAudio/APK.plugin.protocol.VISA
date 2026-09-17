# APK:plugin:VISA

VISA — instrument discovery and SCPI, as a Rust crate with a Python face.

| | |
|---|---|
| **Recipe** | none yet — no `Docker/`. VISA still runs inside the orchestrator (PLAN-3316.01 step 6.5) |
| **Source** | `SRC/` (this repository — https://github.com/LikeDotAudio/APK.plugin.protocol.VISA.git) — `apkaudio-visa` (feature `python` for oaRustCore), `SRC/gui`, `SRC/examples`, `SRC/Test` |
| **Workspace** | `APK:plugins:Build/SRC/Cargo.toml`; the orchestrator and oaRustCore depend on it by path |
| **Profile** | `instruments`, once it is a container |
| **Needs** | `APK:data:INSTRUMENTS/SRC/_komand/knownDevices.json` at BUILD time — `build.rs` walks up to find it and compiles it in |

Was `APK:BareMetal/PLUGINS/PLUGIN:protocol:VISA`. Publishing to its Write topics executes SCPI on real hardware, which is why every broker port on this bench is loopback unless it is authenticated.

---

*© 2026 — Written & Maintained by Anthony P. Kuzub. MIT Licence.*
