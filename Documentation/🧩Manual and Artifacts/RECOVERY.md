# Recovery — one hung unit behind a shared GPIB gateway

What to do when one address behind the E5810 at 44.44.44.222 stops answering, and how to tell whether the plugin has set it aside or the GPIB bus itself is jammed (ROAD-3723).

← [Wiki home](../README.md)

## What the plugin does on its own

Every VXI-11 exchange takes its **gateway's** turn: there is one GPIB bus behind the E5810, so only one exchange is in flight at a time (the golden rule). Since ROAD-3723 the **backoff after a failure belongs to the address that failed**:

- **The address hangs** (its link is made, then the write or read never comes back). The plugin sends `device_abort` on the link's abort channel, so the gateway gives up that call, then clears and destroys the link. Only that address is then left alone, for 2 s doubling to 60 s (`host_backoff_ms`, `host_backoff_max_ms`). Every other address on the gateway is still asked after the 250 ms gap. The log says `🪢 [VISA] 44.44.44.222/gpib7,30: failed N in a row — this address left alone … ms; the gateway's other addresses go on`.
- **The gateway fails** (no connection, no link, or it closes the connection). Every address on it backs off, and the log says `🪢 [VISA] 44.44.44.222: failed N in a row — left alone … ms`.

Before ROAD-3723, every failure counted against the whole gateway. Each time the 66000A timed out, the E5810 went quiet for longer, up to 60 s. The scopes, asked with ordinary deadlines, gave up while still waiting in the queue and were never sent. The 4263A's tickets at 02:48:39 UTC on 2026-11-12 show this: three tries gave up in the same second, after waiting 9.99, 16.49 and 24.07 s.

## Read the red flags first

Open `/api/os/captures/red-flags` (the capture recorder's book) and look at the units on 44.44.44.222:

| What the tickets say | What it means |
|---|---|
| `terminated (link closed)` on **every** address in the same second (e.g. 01:44:09 UTC 2026-11-12: gpib7,6, 11, 16, 23 and all of 30,x) | The **gateway** dropped its connections, whether it rebooted, reset its links or ran out of them. None of the instruments is at fault. |
| Failures on **one** address only, others answering | That unit is hung or off. The plugin isolates it, see above. |
| `write error 15` on **several** addresses while one unit is known hung (e.g. 30,x then 6 and 16 at 02:01–02:05 UTC) | Probably one device holding the GPIB handshake lines, which stalls the bus for everyone. Software cannot fix this. Go to the steps below. |

## Owner's steps, in this order

1. **Leave the plugin alone.** Do not restart Plugin-VISA or DISCOVERY.Engine first. The plugin already destroys every link it opens. A restart only drops the in-flight exchanges and starts every unit's backoff again.
2. **Power-cycle the hung instrument only.** For the 66000A, that means the whole mainframe: all eight modules share GPIB 30 (Dev730-N). Turn it off, wait 10 s, turn it on, and let it finish its self-test. If it is a source, check its outputs before you walk away. It powers up in its own default state, and the plugin never turns outputs on.
3. **Check whether the others came back.** Within one heartbeat wake (60 s, `activity_wake_ms`) the scopes at 6 and 16 should answer again. If they do, the hung unit was jamming the bus. If it is still dark, pull its GPIB cable at the stack and watch the others again.
4. **Only if the bus is still jammed with the hung unit unplugged, power-cycle the E5810** (44.44.44.222). Take its power off for 10 s, then wait until it is ready again, about a minute. The plugin rediscovers the gateway through its portmapper on its own. Never power-cycle the other instruments on the bus, because they were not the problem.
5. **Do not run Certify (or any sweep) on a unit behind the gateway while another unit on it is hung.** Every exchange still waits its turn on the one bus, and a sweep's red flags then blame the wrong unit (see `mainframe-modules-share-gpib`).
