# Delivery — PLUGIN.VISA

| | |
|---|---|
| **Source** | this repo, https://github.com/LikeDotAudio/APK.plugin.protocol.VISA.git, submodule at `PODS/POD.THICK/PLUGINS/PLUGIN.VISA`; crate `apkaudio-visa` in the `PODS/POD.THICK/DISCOVERY.Engine/SRC` workspace |
| **Built by** | `PODS/POD.THICK/DISCOVERY.Engine/Docker/Dockerfile` (copies `PODS/POD.THICK/PLUGINS`, `LIBRARY`, `INSTRUMENTS`; `cargo build --release --locked --bins`), image `apk-plugins:local`, binary `apk-visa`; the bench stage stages the `*.gui` / `*.komand` sheets at `/opt/apk/Instruments` |
| **Build-time input** | `PODS/POD.THICK/INSTRUMENTS/_komand/knownDevices.json`, through the `apkaudio-known-devices` crate beside it (git rev from APK.plugin.instruments.VISA; patched to the local folder in the monorepo) — an INSTRUMENTS edit needs this image rebuilt, and a standalone build sees it only once the rev is re-pinned |
| **Also linked by** | `NODE.BareMetal/SRC/Core` (oaRustCore, feature `python`) and `Core/ORCHESTRATOR:hunter:VISA`, by path |
| **Container** | `Plugin-VISA`, service `visa`, `extends: plugin-host` (host network), profile `instruments`; host `/dev` read-only at `/host-dev`, tty/USB cgroup rules |
| **Lands** | the node with the instruments; topics on the pod broker. No port, no page, no live URL |

## Test

```bash
cd PODS/POD.THICK/DISCOVERY.Engine/SRC
cargo test -p apkaudio-visa                                        # library + apk-visa binary tests
PYO3_PYTHON=python3 cargo test -p apkaudio-visa --features python --lib   # also the pyo3 path
```

`Documentation/🧩Manual and Artifacts/SMOKE.md` is written by `.apk.scripts/smoke.py`.

## Not automated

- No CI workflow in this repo; the `python` feature is built by nothing but oaRustCore, which the NODE.BareMetal image builds and installs.
- Real instruments (GPIB gateway, 34401A meters, USBTMC scopes) are exercised only on the bench.
- Image rebuild, submodule push and root bump (`.apk.scripts/deploy_all.py`) are run by hand.
