# Architecture — PLUGIN.VISA

## Use it

- Start: `COMPOSE_PROFILES=instruments docker compose -f 'PODS/POD.THICK/PLUGINS/PLUGIN.VISA/Docker/docker-compose.yml' up -d --build` (or with the other plugins by node role).
- Read: one retained document per instrument at `APK.audio/System/Protocols/visa/Device/{Type}/{Model}/Dev<id>`;
  presence at `APK.audio/Discovery/visa/{id}`; `…/visa/Scan/State` and `…/Scan/Log`.
- Command: publish SCPI to `…/Device/{Type}/{Model}/Dev<id>/Write`; the answer lands on `/Read`, the outcome on `/Reply`.
- Trigger: `…/Device/Rescan` (a new pass), `…/Device/Clear`, `…/Device/Refresh` (one ASRL resource).
- By hand: `cargo run -p apkaudio-visa --example serial_probe` (one serial hunt, no MQTT by default).

## Inside

```
apk-visa (SRC/src/bin/apk-visa/main.rs)
  apk_plugin_runner::serve(token "visa", config.ini, self_test_json)
    run_visa_agent: settings() (fail fast) → tokio runtime
      select { scan task, stop_on_sigterm }  (scan task ends → agent returns/panics → runner exits)
      visa_scan::spawn(library, broker, no_scan) → JoinHandle
        boot/   client (MQTT), services (heartbeat, write daemon, triggers), adopt (retained tree)
        agent   loop: pass::run_pass (tick per stage) → wait (interval or Rescan, tick every 15 s)
      stop_on_sigterm: request_stop → wait in_flight → exit
pass::run_pass (visa_scan/pass/mod.rs:59)
  known      where instruments were last time (retained topics)
  warm       re-probe those first; gateway listings
  sweep      subnets, mDNS, candidates, USBTMC
  attribute  *IDN? → knownDevices → Device/{Type}/{Model}/Dev<id> document + presence
  identified one row per physical instrument across transports
  serial     the serial hunter's findings (Serial_Port when mute)
  declared   operator-declared sheets under APK_INSTRUMENTS_DIR
  unknown    Device/Unknown/Unknown/Dev<id>
  settle     clear what no longer answers; Scan/State
visa/write_daemon: router → queue → worker (vxi11 / socket / usbtmc / serial) → reply, diagnose
visa/heartbeat:    pacing → probe → verdict → sighting (presence)
```

| Path (under `SRC/`) | Owns |
|---|---|
| `src/vxi11.rs`, `src/instrument.rs` | ONC-RPC VXI-11 client, raw SOCKET, link lifecycle |
| `src/usbtmc.rs`, `src/usb_enumerator.rs` | `/dev/usbtmcN` matched to `USB…::INSTR` via sysfs |
| `src/serial_hunter/` | serial port discovery, pinned settings, ladder, `*IDN?` over serial, cache |
| `src/known_devices.rs` | the `knownDevices.json` knowledge base, baked in at build from the `apkaudio-known-devices` crate (INSTRUMENTS/_komand) |
| `src/asset_tags.rs` | operator asset tags by USB serial / port path / tty / resource |
| `src/settings.rs`, `config.ini` | every tunable, the roster paths, and the presence keys the runner reads |
| `src/bus_topics.rs` | every topic `apk-visa` names, built by the contract (`topics::{visa_device, protocols, protocols_scan_log, visa_write_wildcard}`) |
| `src/self_test.rs` | the runner's self test |
| `src/bin/apk-visa/` | the agent (scan, heartbeat, write daemon, triggers) |
| `src/pyvisa_wrapper.rs` | the error-queue reader the self test asks (the PyO3 sessions, `mqtt/`, `connect.rs`, `resource_manager.rs` … were retired with the `python` feature, 2026-10-30) |
| `src/bus_topics.rs` | every topic `apk-visa` names, on `apkaudio_contracts::topics` |
| `visa_scan/pass/identified.rs` `consumer_contract` | the test that pins the topic shape and document keys the orchestrator's panel builder reads |
| `gui/` | `manifest.json` and panels for the two families this crate emits: `Serial_Port`, `Unknown_Instrument` |
