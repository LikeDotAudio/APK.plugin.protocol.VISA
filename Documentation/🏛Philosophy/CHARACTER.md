# Character — PLUGIN.VISA

## What it cares about
It trusts only what answered. It leaves no link open on a gateway. It never guesses a serial setting. It says why a command failed.

## Its voice
> A VXI-11 link abandoned mid-exchange stays OPEN on an E5810 for its 7200 s
> keepalive, and a handful jam the gateway's bus. So a stop is not an exit
> — `SRC/src/bin/apk-visa/main.rs:132`

> A unit's own reply is proof.
> — `SRC/src/bin/apk-visa/visa/ear_proof.rs:5`

> THE HOUR HOLDS EVERY WRITE
> — `SRC/src/bin/apk-visa/visa/write_daemon/router.rs:137`

> Said, not just logged: whoever sent it is waiting.
> — `SRC/src/bin/apk-visa/visa/write_daemon/router.rs:170`

> A command sent
> before the instrument is reachable has nowhere to go
> — `SRC/src/bin/apk-visa/visa/write_daemon/router.rs:159`

Its log lines carry marks: a clock for the hour, a red flag for a slow or failed command, a broom for Clear.

## Odd choices
- A person's ear is accepted as proof for a unit that never replies.
- The heartbeat paces one rotation of the bench inside the trust window.
- Screen images are not retained, so that a new subscriber does not get an old picture.

## Scars
- A blind baud ladder made the HP 34401A meters beep. The settings are now pinned.
- A portmapper knock once wedged the gateways. The scan never opens a raw socket.
- Two askers once took each other's replies. `correlation_id` came from that (ROAD-3616).
- A serial instrument once went offline for more than a minute after each click. `Refresh` now asks one unit only.
- One hung GPIB address once darkened its whole gateway. Backoff is now per address (ROAD-3723).
