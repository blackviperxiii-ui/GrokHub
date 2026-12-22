# Compass: Pulse runs itself (interests box and sources)

## Owns
- The feed box ("What should your feed cover?") as the one thing a person steers, and the source lists behind it (the Pulse source lists in app.json), both kept up to date by `reconcile` with no card and no setting.
- The generic free starter list (`PACKS`) and the file of what Pulse did, `{config}/pulse-auto.json` (`AutoState`).

## Quick commands
- `GROKHUB_CONFIG=$(mktemp -d) cargo test -p nyx-core pulse_auto pulse_starter -- --test-threads=1`
- `GROKHUB_CONFIG=$(mktemp -d) cargo test --manifest-path src-tauri/Cargo.toml pulse_auto -- --test-threads=1`

## Key files
- `crates/nyx-core/src/pulse_auto.rs`: `reconcile`, `learned_topics`, the box line sync, `AutoState`.
- `crates/nyx-core/src/pulse_starter.rs`: `PACKS`, each area's keywords and sources; the first source is its lead.
- `crates/nyx-core/src/pulse_sources.rs`: `source_name`, `LIST_PER_RUN` rotation in `requests_for`.
- `src-tauri/src/pulse_auto/mod.rs`: `run` (called from `write_post`) and `follow_place`.

## Change recipe
- New area or feed: add it to `PACKS` and keep it canonical, free and verified (`pulse_starter` tests check form and duplicates).
- Thresholds (`BIAS_DROP`, `ADD_MIN_WEIGHT`, `MORE_MAX`): change the constant and the literal values in the `pulse_auto` tests.

## What breaks it
- Removing a source Pulse did not add: `Managed` is the only list `reconcile` may drop from; a person's own entries never are.
- Writing a box line the person deleted or reworded: `suppressed` and `auto_more` keep the box edits stable.

## What depends on it
- Settings no longer shows source switches; they stay in `SourceSettings`, default on, and only this module changes the lists.
- `follow_place` in `src-tauri/src/pulse.rs`, and the daily drop and release radar defaults (on until saved otherwise).

## Non-obvious
- The first pass follows every area when the setup answers name none, else the named areas plus one lead each; later passes add at most `ADD_PER_RUN` sources.
- Long lists are read in turns of `LIST_PER_RUN`, and seeding interleaves areas so the first turn already mixes them.
- Card Mute writes the pack label (for example Programming). `named_in` then treats that pack as blocked, so a later pass does not add those sources back. Undo Mute clears that mute and restores the managed sources Mute dropped.

## See also
- [nyx-core](nyx-core.md), [nudge-watchers](nudge-watchers.md)

Explicit topic mutes take precedence over every rank boost and filter search candidates after context blending. Eligible posts are ranked before assigning Today slots, while the date cutoff and per-source cap still apply. Source feedback and writer bookkeeping share a short cache transaction; no network/model work holds the transaction lock.
