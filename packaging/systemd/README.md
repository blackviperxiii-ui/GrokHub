# Nyx Agent systemd user units

## Start at login

The app starts at login through its own switch: **Settings → Start at login**
(on Linux this writes an autostart entry that runs `nyx-agent --autostart`,
which opens in the tray). It needs no systemd unit.

`scripts/install.sh --user` moves an old cabin install over: when the cabin's
`grokhub.service` was enabled, it is turned off and the shell's autostart entry
is written in its place, so the switch shows as on.

## Fleet links with the app closed

Optional. This keeps paired computers connected while the app is closed. Pair
them in the app first.

```bash
nyx-agent --install-fleet-service
nyx-agent --remove-fleet-service   # turns it off again
```

On Linux this installs `nyx-fleet.service`. The service gives port 18766 back
while the app is open and takes it again when the app quits.

## Old standalone hub

`nyx-hub.service` runs the standalone `nyx-hub` on the same port and state file
as the app. While it runs, sharing in the app can't start, so
`scripts/install.sh --from-source` stops and disables it. The unit file stays
installed for manual use on a computer that doesn't run the app.
