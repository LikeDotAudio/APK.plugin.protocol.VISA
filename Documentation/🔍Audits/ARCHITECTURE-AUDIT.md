# 🔍 Architecture audit — PLUGIN.VISA (2026-10-30)

Audited against the APK.audio multi-repo architecture standard: coupling, boundaries, duplication, contracts.
← [Audits](INDEX.md) · Improvements: [🛣Roadmap/IMPROVEMENTS.md](../%F0%9F%9B%A3Roadmap/IMPROVEMENTS.md)

## Bounded context
It owns bench-instrument discovery and SCPI execution: VXI-11, raw SCPI sockets, the serial hunter and USBTMC, together with the `apk-visa` agent (scan, heartbeat, Write daemon). Rust crate `apkaudio-visa`, about 4.2k lines in `src/*.rs` plus the `apk-visa` binary tree, 110 tracked files.
**What I sampled:** `SRC/Cargo.toml`, `SRC/src/lib.rs`, `SRC/src/scanner.rs`, `SRC/src/bin/apk-visa/main.rs`, the topic sites under `src/bin/apk-visa/`, `Docker/docker-compose.yml` and `.github/workflows/ci.yml`. I counted the tests.

## Context map
| Talks to | How (topic / endpoint / file / import) | Relationship |
|---|---|---|
| APK.plugin.SDK (`apk-plugin-runner`, `apkaudio-contracts`) | git tag `sdk-v0.5` | Conformist to Published Language |
| LIB.BENCH (`apkaudio-bench`) | git rev; `device_doc`, `dev_id`, `trigger` | Shared Kernel (with the orchestrator's panel builder) |
| INSTRUMENTS/_komand (`apkaudio-known-devices`) | git rev, compiled-in `knownDevices.json`; at run time `APK_INSTRUMENTS_DIR` | Customer–Supplier |
| NODE.BareMetal `Core/Database/bench.json` | `APK_BENCH_ROSTER`, else config.ini `bench_roster` (a list, tried in order; none found is said) | file, located by config |
| DISCOVERY.Engine | workspace member; the image is built there; compose `extends:` `plugin-base.yml`. The engine links `apkaudio-known-devices`, not this crate | Hosted by |
| NODE.BareMetal orchestrator panel builder | reads the retained documents (`devices_from_collected`); pinned by `consumer_contract` | Customer, contract-tested |
| Bus | `APK.audio/System/Protocols/visa/Device/{Type}/{Model}/Dev<id>` (+`/Write`→`/Read`,`/Reply`), `…/Scan/State`, `…/Scan/Log`, `…/Device/{Rescan,Clear,Refresh}`, `Discovery/visa/{id}` | Published Language |

## Scorecard
| Category | Score (0–3) | Finding |
|---|---|---|
| Coupling & Cohesion | 3 | No sibling-repo or cwd lookup in code: library, roster and gateway lists come from env/config.ini and a miss is said. Nothing links this crate but the engine workspace that hosts it. |
| Boundary Integrity | 3 | Transport adapters clean (`vxi11.rs`, `usbtmc.rs`, `serial_hunter/`); one API — the PyO3 surface and its second MQTT layer are retired. |
| Duplication Control | 3 | Every topic through `bus_topics.rs` on the contract; the serial-settings grammar and the serial rule are the shared ones. |
| Testing & Contracts | 3 | ~97 tests incl. the consumer contract (topic shape + document keys the panel builder reads); plugin CI pinned to `@sdk-v0.5`. |
| Change management | 2 | Pins by tag/rev; the standalone build waits on the next SDK tag (it uses contracts 0.2.0 APIs) and LIB.BENCH is pinned by rev, not tag. |
Score key: 3 meets the standard · 2 minor gaps · 1 significant gaps · 0 absent / violated.

## Findings
1. **Good: standalone build and CI.** `SRC/Cargo.toml` takes the runner and contracts from the SDK tag, and LIB.BENCH and known-devices by git rev; `.github/workflows/ci.yml` calls the SDK's `plugin-ci.yml@sdk-v0.5`.
2. **Good: identity is serial, not IP.** The sighting tests file a real serial as `Discovery/visa/visa:3145J01840`, and fall back to an operator asset tag or resource name (`src/bin/apk-visa/visa/sighting.rs`, `src/asset_tags.rs`).
3. **Good: tunables in config.** Every timeout, port, subnet, roster path and the library directory is read from `SRC/config.ini` by `src/settings.rs`.
4. **Needs owner: the next SDK tag.** `bus_topics.rs` (`visa_device`, `visa_write_wildcard`) and `serial_settings` are contracts 0.2.0 APIs not in `sdk-v0.5`, so the standalone build (plugin CI) fails until the SDK is re-tagged and the pin moved. The monorepo build (engine `[patch]`) is green.
5. **Needs owner: LIB.BENCH tag.** `apkaudio-bench` is pinned by `rev = 9b71355…`; repin to `bench-v0.2.0` once the owner tags it (W03 handoff). The optional owned `DocStore` for the listener is moot: the second publisher (`src/mqtt/logic_mqtt_listen.rs`) was retired with the PyO3 surface.
6. **Needs owner decision: `gui/` panels not registered with the runner (RP-15, SDK/contracts audit, re-raised round 3).** Not done, deliberately: (a) the NODE.BareMetal orchestrator's library merges every crate's `gui/manifest.json` (this one included) and presents `Serial_Port` / `Unknown_Instrument` today, so `panel!` here would make two publishers per device on `Gui/Panels/`; (b) both templates bind `device_state` fields (`model`, `port`, `status`, …) that the runner resolves to per-field leaves `<device>/<field>`, while VISA publishes ONE retained document per instrument — the runner's panels would render empty. The move needs the owner to pick one presenter and, if the runner, the templates rewritten to `device_doc` bindings and the orchestrator to drop VISA's families (handoff filed). Recorded in PRINCIPLES "Where the code breaks a rule".

Delivered findings are recorded in [🌍Publishing/DELIVERY.md](../%F0%9F%8C%8DPublishing/DELIVERY.md).
