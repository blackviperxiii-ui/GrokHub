# Home cold-start root cause fix

- Home now renders its shell, chips, and slot frames immediately via `get_home_layout` while slow hardware, library, and system tiles load independently behind it via `get_home_slot`.
- Moved Windows PC hardware, temperature, startup apps, drive, Steam library, audio, and clip probes into a single-flight background warmer so Home and Chat reads never block or hold static mutexes across child processes.
- Bounded OS probe commands (`nvidia-smi` 3s, `vulkaninfo` 4s, `powershell` 5s, `reg` 2s) with `output_within`, switched Windows `ram_mb`/`free_disk_mb` in `local_ai` to native APIs, and added a CI ratchet guard (`27-unbounded-commands.sh`).
- Deduplicated Chat landing PC snapshot polling between `ChatSide` and `ChatSnapshot`, added always-on `startup.log` timing marks, and queued early startup notifications until the webview signals `ui_ready`.
