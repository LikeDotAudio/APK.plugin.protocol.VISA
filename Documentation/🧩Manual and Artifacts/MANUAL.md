# PLUGIN.VISA (apk-visa) — operator manual

## Purpose
`apk-visa` finds bench instruments and publishes one document for each on the MQTT bus. It sends SCPI commands to the instruments and returns the replies. It uses VXI-11, raw SCPI sockets, USBTMC and serial ports.

## Before you start
- A broker must run. It must be loopback only, or it must require a login.
- You must build the plugin image from the Discovery Engine.
- The instrument sheets in `PODS/POD.THICK/INSTRUMENTS/_komand` must be present.
- Set `sweep_subnets` and `candidates` in `SRC/config.ini` to the networks of your bench.

WARNING: A publish on a `Write` topic operates real hardware. A wrong command can change outputs, voltages or relays. Protect the broker.

WARNING: The scan probes the hosts of the configured subnets. Do not scan a network that you do not control.

CAUTION: A wrong serial setting can make an instrument beep or fail. Set `APK_SERIAL_SETTINGS` to the settings of your instruments.

## Install and start
1. Open a shell at the root of APK.audio.
2. Run `COMPOSE_PROFILES=instruments docker compose -f PODS/POD.THICK/PLUGINS/PLUGIN.VISA/Docker/docker-compose.yml up -d --build`.
3. Read the retained topic `APK.audio/System/Protocols/visa/incoming/state`.
4. Read `APK.audio/System/Protocols/visa/Scan/State` to follow the scan.

## How to operate
Find the instruments:
1. Publish `1` to `APK.audio/System/Protocols/visa/Device/Rescan`, without the retain flag.
2. Subscribe to `APK.audio/System/Protocols/visa/Device/#`.

Query an instrument:
1. Subscribe to the `Reply` topic of the instrument.
2. Publish `*IDN?` to its `Write` topic, without the retain flag.
3. Read the answer on `Reply`. A text answer also stays on `Read`.

To match the answer to your request, publish `{"command":"*IDN?","correlation_id":"a1"}`. The reply carries the same id.

WARNING: The `Clear` trigger deletes every retained device topic.

Delete the discovered devices:
1. Publish `1` to `APK.audio/System/Protocols/visa/Device/Clear`.
2. Publish a new `Rescan`.

To read one serial port again, publish its resource, such as `ASRL/dev/ttyUSB0::INSTR`, to `Device/Refresh`.

For a unit that does not reply, such as a listen-only router, the document asks if you heard the relays. Answer on its `EarProof` leaf.

## The screen
The desktop draws one panel for each instrument. This repository ships the templates for a silent serial port and for an unknown instrument. The templates for known instruments are in the INSTRUMENTS repositories.

![The blocks and fields of the two shipped panel templates](../%F0%9F%93%B8Shots/PLUGIN.VISA-panel-templates.png)

The picture lists the contents of the two templates. It is not the rendered panel.

## Troubleshooting
| Problem | Cause | Action |
|---|---|---|
| The container restarts | A key is absent from `config.ini` | Read the log; it names the key |
| `bounced: no connected resource` | The instrument is not connected yet | Send a `Rescan` |
| `held: the hour` | All instruments are shut down at the hour | Wait until the given time |
| `red_flag` on a reply | The command failed or was slow | Read `error` and `instrument_errors` |
| A `gpibN` board gives an error | The image has no `linux-gpib` | Use a LAN gateway resource |
| A serial instrument is shown as `Serial_Port` | It did not answer | Check the cable and the line settings |

## Limits
- The plugin pins or negotiates the serial settings. The default pin is `9600 7E2` for every port.
- The scan runs once at start and on request, unless you set `APKAUDIO_VISA_SCAN_INTERVAL_SECS`.
- There is no authorisation for each topic. The broker is the only protection.
