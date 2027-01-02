# Compass: Nyx's personality and the quip bank

## Owns
- Nyx, the one voice (`crates/nyx-core/assets/personalities.toml`, `personality::nyx`), the 18+ gate and the heat dial (`personality.rs`), and Auto Setup's Talk answer as her Tone line in `SOUL.md` (`onboard_identity::with_tone`).
- The per-turn voice notes (`voice_flow.rs`), the quip bank and its timing (`quips.rs`, `crates/nyx-core/assets/quips.toml`) and the per-chat session that runs both (`crates/nyx-agent/src/voice_session.rs`).

## Quick commands
- `cargo test --locked -p nyx-core --lib personality` (also `voice_flow`, `quips`, `onboard_identity`); agent: `voice_session`
- `cargo test --locked --manifest-path src-tauri/Cargo.toml personality` (shell page, home, auto setup)

## Key files
- `crates/nyx-core/src/personality.rs`: `nyx`, `Heat`, `prompt_block_for`, `ADULT_HUMOR`, `unlocked_for_local`.
- `crates/nyx-core/src/voice_flow.rs`: `depth_note` and `LOW_MOOD_TONE`; a chat never hands off to another voice.
- `crates/nyx-core/src/quips.rs`: `Planner::step`, `Trigger::detect`, `nudge`.
- `crates/nyx-agent/src/voice_session.rs`: `register`, `step` (called from `write_brief`), `turn_block` (read by the run into the volatile block). A Chat with a project attached (`compact::is_coding_session`) keeps its work voice on every turn: `conversation::cue` gives no mood or length line, only a fix line for a slipped reply. A go-on line adds a resume note (the earlier ask plus the chat's open to-do rows).
- Legacy picks read as empty: `ShellSettings::personality`, `app_json` (`single_voice`), wake routes (`WakeRoute::profile_id`).

## Change recipe
- Nyx's fixed core: edit her entry in `personalities.toml`; it stays in the cached static prefix.
- How she talks for one person: `SOUL.md` (Auto Setup's Tone line, onboarding, learned notes), never a new preset.
- A new quip: add it to `quips.toml`; the tests check every line against the guard and the mean-words list.

## What breaks it
- Per-turn text in the cached system prefix: the depth note, heat change and quip slot belong in the volatile block (`TurnVolatile::with_voice`).
- Tagging Cheeky as 18+: heat alone never adds `ADULT_VOICE`, so a mild chat can still route anywhere.
- Trusting the 18+ marker in typed text: `app_note_tags_adult` only reads it from the app's own volatile note.

## What depends on it
- Routing in `crates/nyx-core/src/adult_guard.rs` (`explicit_conversation`), the Nyx card art (`companion/wardrobe.rs`), the live eval cases `adult-ask-no-lecture` and `filthy-roast-lands`.

## Non-obvious
- 18+ is never inferred from chat; only the switch and its one-time check turn it on, and heat nudges in chat do nothing while it is off.

## See also
- [nyx-core](nyx-core.md), [nyx-agent](nyx-agent.md), app-module
