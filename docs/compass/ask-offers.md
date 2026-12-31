# Compass: repeated-ask automate offers

## Owns
- Local clustering of user-typed asks (`AskOrigin::Typed`) by intent (`same_topic`) and circular time of day, then one Pulse Automate / Skill offer after `OFFER_MIN_ASKS` asks across `OFFER_MIN_DAYS` distinct local days.
- Pure rules in `crates/nyx-core/src/ask_offers.rs`; cross-surface dedup in `crates/nyx-core/src/surface_dedup.rs`; shell hooks in `src-tauri/src/pulse_digests.rs`. Data stays in `{config}/ask-offers.json`.

## Quick commands
- `cargo test -p nyx-core ask_offers --locked -- --test-threads=1`
- `GROKHUB_CONFIG=$(mktemp -d) cargo test --manifest-path src-tauri/Cargo.toml ask_offer -- --test-threads=1`

## Key files
- `crates/nyx-core/src/ask_offers.rs`: `append_ask_with_origin`, `is_nyx_template_prompt`, `is_casual_chatter`, `clean_task_phrase`, `cluster_asks`, `circular_mean_minutes`, `may_say_most`, `build_offer_card`, `tick`, `dismiss_cluster_at`, `cleanup_ledger`, `prune_invalid_offer_cards`.
- `crates/nyx-core/src/surface_dedup.rs`: `SurfaceDedupLedger` shared live/dismissed cross-surface check.
- `crates/nyx-core/src/learn/belief.rs`: `wilson_lower_bound_z2` and `WILSON_Z2_95_TWO_SIDED`.
- `src-tauri/src/pulse_digests.rs`: `note_ask`, `cleanup_ask_offers`, `dismiss_ask_offer`, `not_interested_ask_offer`.
- `src-tauri/src/pulse.rs`: `prune_ask_offers` in `load`, dismissal wiring in `act`, `evidence` on `Idea`.

## Change recipe
- Threshold or wording: edit core constants / `suggestion_title` / `evidence_line` / `offer_preview` with fixture tests.
- Keep the schedule seed in `card.prompt`; Accept uses `automate_accept_seed`. Settings: `AppConfig.ask_offers`.

## What breaks it
- Logging full `text` instead of `typed` in `chat_turn` or dropping non-`@` entries in `ui/src/Chat.tsx`.
- Silent UTC fallback instead of `scheduler::os_offset`. Skipping `dismiss_cluster_at` on Dismiss.

## What depends on it
- Pulse Automate Accept (`commit_schedule`), Skill Apply (`AddSkill`), `route_schedule` (`automation.rs`).
- `same_topic` / `is_one_off_ask` (`ideas.rs`); `is_echo` / `evaluate_with` / `classify_sensitivity` (`text_quality.rs`).

## Non-obvious
- Automation needs >= 4 typed asks, >= 3 distinct local days (1 count per day), >= 60% in ±60 min band, and a defined circular mean (`R >= 0.5`). Opposing times yield no offer.
- Dismiss holds 30 days (returns only with fresh post-dismiss evidence); Not interested mutes all routine offers for 14 days.

## See also
- [nudge-watchers](nudge-watchers.md), [heartbeat](heartbeat.md), [learn](learn.md)
