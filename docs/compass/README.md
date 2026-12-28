# Compass files

Short maps of the places agents get lost in this repo. Read the one for the module you are about to edit before you open its code. Each file is 25–35 lines and answers the same questions: what it owns, quick commands, the 3–5 key files, the usual change recipe, what breaks it, what depends on it, and the non-obvious rules (many of them only written in code comments or source-scanning tests).

The format follows Meta's "compass, not encyclopedia" write-up (Engineering at Meta, 2026-04-06, "How Meta Used AI to Map Tribal Knowledge in Large-Scale Data Pipelines"). Repo-wide rules stay in `CLAUDE.md` and `AGENTS.md`; these files only add per-module knowledge.

| Compass | Covers |
| --- | --- |
| [nyx-core](nyx-core.md) | `crates/nyx-core/`: the shared brain, re-exports, script-text tests |
| [amr](amr.md) | `crates/nyx-core/src/amr/`: agent memory repo M0 and `/recall` |
| [slash](slash.md) | slash parsing and the picker rows (core) |
| [nyx-agent](nyx-agent.md) | `crates/nyx-agent/`: the native Lab engine |
| [harness](harness.md) | `crates/nyx-agent/src/harness/`: Spike-0 approval gate, paths A/B/C/E |
| [subagent](subagent.md) | `crates/nyx-agent/src/subagent.rs`: helpers, `spawn_subagent` and the typed work order |
| [repair](repair.md) | `crates/nyx-agent/src/repair/`: Spike-8b read-only diagnose, `/diagnose`, apply later |
| [indexers](indexers.md) | `crates/nyx-agent/src/indexers/`: Spike-8a local indexers, scope nodes, Forget these |
| [journal](journal.md) | decision backlog / experiment journal (`decisions.json`, `/journal`) |
| [router](router.md) | Router R0–R1: model registry, passive health, model profiles, automatic effort (ladder, holdout guard), `/why` |
| [self-improve](self-improve.md) | Spike-7: task outcomes, the weekly self-review, skill drafts, the replay gate, revert offers |
| [mission](mission.md) | foreground mission read model (`MissionView`) and Work-tree paint |
| [nudge-watchers](nudge-watchers.md) | Command Centre card 42: proactive Pulse nudges from local watchers |
| [board-watch](board-watch.md) | Board watcher: `BoardProvider`, Notion, GitHub, and Obsidian adapters, lease |
| [pc-health](pc-health.md) | Opt-in PC health while gaming: temps, throttle flags, post-session tips |
| [learn](learn.md) | `crates/nyx-core/src/learn/`: the learning engine's signal stream, beliefs, confidence ladder and files |
| [ask-offers](ask-offers.md) | Repeated local asks → one Automate / Skill offer (intent × hour) |
| [pulse-auto](pulse-auto.md) | Pulse runs itself: the interests box and the sources behind it update on their own, plus the free starter list |
| [pulse-weather](pulse-weather.md) | Pulse Weather: early-AM Open-Meteo forecast and US NWS alerts |
| [print-alerts](print-alerts.md) | Command Centre card 60: LAN 3D printer finish/fail Pulse alerts |
| [creality](creality.md) | `crates/nyx-core/src/creality/`: 3D printer router, print checks, and the tap-gated print3d tools |
| [print-ledger](print-ledger.md) | `crates/nyx-core/src/print_ledger.rs`: the filament and resin ledger, print history and cloned slices |
| [print3d](print3d.md) | `crates/nyx-core/src/print3d/`: the paint in a 3MF, read, kept through edits, and written back |
| [print3d-pipeline](print3d-pipeline.md) | `crates/nyx-core/src/print3d/` and `sidecars/mesh-worker/`: OrcaSlicer CLI, `lib3mf` I/O, mesh worker |
| [blender](blender.md) | `crates/nyx-core/src/blender/` and `addons/blender/`: headless runs, four-view previews, the live bridge add-on |
| [cad](cad.md) | `crates/nyx-core/src/print3d/cad.rs`, `gen3d.rs`, `crates/nyx-agent/src/tools/cad.rs`: OpenSCAD, `build123d`, Gen3D |
| [home-assistant](home-assistant.md) | Order 973: first-class Home Assistant list/read/control with consent |
| [home-lan](home-lan.md) | Order 0.143: read-only Matter/Thread mDNS scan and Thread doctor |
| [matter-sidecar](matter-sidecar.md) | Order 0.144: Matter controller sidecar, lazy download, sealed fabric credentials |
| [matter-backend](matter-backend.md) | Order 0.145: Matter home tools, Add a device, multi-admin join |
| [hub-mode](hub-mode.md) | Order 0.146: hub detect join/primary, PC-on notice, login service |
| [thread-otbr-bridge](thread-otbr-bridge.md) | Order 0.147: USB RCP Spinel probe, per-OS OTBR, optional Matter bridge |
| [hobby-paths](hobby-paths.md) | Know me hobby learning paths: opt-in tips, progress, Pulse cards |
| [personalities](personalities.md) | voices, the 18+ heat dial, dynamic chat and the quip bank |
| [voice](voice.md) | voice mode: open mic, streaming speech-to-text, spoken replies, barge-in |
| [heartbeat](heartbeat.md) | the 15 s pulse, the proactive-act throttle, scheduled jobs and Halt |
| [desktop-mcp](desktop-mcp.md) | `crates/nyx-desktop/src/` and `crates/nyx-core/src/desktop_mcp.rs` |
| [self-manage](self-manage.md) | `crates/nyx-agent/src/self_manage/`: Grok's own skill, connection, and automation tools |
| [skill-curator](skill-curator.md) | Track use, retire stale self-made skills (archive/restore, never delete), weekly Pulse |
| [nyx-hub](nyx-hub.md) | `crates/nyx-hub/`: LAN `/v1` hub and pairing |
| [mesh-sync](mesh-sync.md) | Peer-to-peer mesh sync: paged deltas, item log, mesh links |
| [install-scripts](install-scripts.md) | `scripts/install.sh` and friends, plus the tests that pin their text |
| [versions-and-channels](versions-and-channels.md) | version bumps, beta/stable channels, the build label |

## Keeping them true

`crates/nyx-core/tests/compass_paths.rs` runs in the normal `cargo test --workspace` CI job. It fails when a backtick-quoted repo path (anything under `crates/`, `scripts/`, `docs/`, `packaging/`, `research/`, `screenshots/`, `.cursor/`, `.github/`, or a root file such as `CLAUDE.md`) no longer exists, when a backtick-quoted identifier (snake_case, CamelCase, SCREAMING_CASE, or a::b paths) no longer appears in those dirs or root files (the compass files and the test itself do not count), when a relative link breaks, when a file leaves 25–35 lines or drops a section, or when this table misses a file.

Run it with `cargo test -p nyx-core --test compass_paths`. When it fails, fix the compass file in the same PR that moved the code. Write concrete paths (no `<placeholders>` or globs inside a repo path) so the check can see them.
