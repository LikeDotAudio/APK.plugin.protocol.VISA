# Development ideas — PLUGIN.VISA

These are directions that the code and history show. They are not a plan. Plans live only in the root `roadmap.htm`.

- **One link, one queue.** Workers take the oldest job whose link is free (`SRC/src/instrument.rs:64`). A slow instrument holds only its own link.
- **Trust is earned by an answer.** A busy unit's last real answer counts as its verification (ROAD-3743).
- **Declared over discovered.** Listen-only units, on-connect commands and ear questions come from their sheets, not from lists in the code.
- **Faults are tickets.** A slow or failed exchange is filed against the gateway, not the unit (ROAD-3732).
- **Traced exchanges.** A write with `trace` publishes its steps, so that a person can see where a command stopped.
- **Small files.** Large files were split with no change in behavior (ROAD-3758).
