# 🛣 Improvements — PLUGIN.VISA (from the 2026-10-30 architecture audit)

What this repo should change to meet the standard, most valuable first. Source: [🔍Audits/ARCHITECTURE-AUDIT.md](../%F0%9F%94%8DAudits/ARCHITECTURE-AUDIT.md).
← [Roadmap](INDEX.md)

| # | Improvement | Category | Effort (S/M/L) | Evidence |
|---|---|---|---|---|
| 1 | Move the SDK pin to the next tag once it carries contracts 0.2.0 (`visa_device`, `serial_settings`), so the standalone CI is green again. **Needs owner** (publishing the SDK tag). | Change management | S | `SRC/Cargo.toml` |
| 2 | Repin `apkaudio-bench` from rev to `bench-v0.2.0`. **Needs owner** (LIB.BENCH tag). | Change management | S | `SRC/Cargo.toml` |
| 3 | Decide who presents `Serial_Port` / `Unknown_Instrument` panels: the orchestrator (today) or the runner's `panel!` (RP-15). **Needs owner decision.** | Boundary | S | `SRC/gui/manifest.json` |

Delivered items: see [🌍Publishing/DELIVERY.md](../%F0%9F%8C%8DPublishing/DELIVERY.md).
