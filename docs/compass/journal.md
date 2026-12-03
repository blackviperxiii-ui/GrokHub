# Compass: decision journal

## Owns
- Local-first decision backlog / experiment journal: open questions with options, evidence, next experiment, and statuses Open / Investigating / Ready to decide / Decided / Deferred / Abandoned.
- Quiet dismissible due nudges, promote into a Workboard Todo, and promote into a mission: a chat linked by `mission_thread`.
## Quick commands
- `cargo test -p grokhub-core journal::`
- `GROKHUB_CONFIG=$(mktemp -d) cargo test --manifest-path src-tauri/Cargo.toml journal -- --test-threads=1`
## Key files
- `crates/grokhub-core/src/journal.rs`: model plus pure create / edit / search / defer / decide / abandon / evidence / promote / nudge helpers. `promote_to_mission` links a chat and returns a `MissionStart` (title, drafted first message); `mission_entry` finds the decision for a chat; `open_questions` feeds the systems brief.
- `crates/grokhub-core/src/slash/mod.rs`: the `/journal` command.
- `crates/grokhub-core/src/mission.rs`: where a promoted decision's `MissionStart` lands.
## Change recipe
- New `JournalEntry` field: `#[serde(default)]` and skip_serializing_if; add a JSON round-trip unit test for a legacy `{}` row.
- Keep the UI label **Journal**, never "Decisions" alone — the permission inbox already uses decisions_waiting.
## What breaks it
- Using AMR `NodeType::Decision`, `updates.json` Ideas, or `workboard.json` as the primary list store.
- Sending the mission's first message for the user: "To mission" only drafts it in the composer. The chat opens with a mission note (a slash result), so New chat and fresh-home never reuse it as an empty chat.
- Letting the shell lean or decide on an option id the question does not hold, add an option to a closed question, or repeat an option label: `src-tauri/src/journal.rs` refuses each and writes nothing.
- Linking one chat to two decisions: a second "To mission" on a linked decision goes back to its chat.
## What depends on it
- `/journal` slash, `Nav::Journal`, Workboards via `promote_to_board` / `file_idea_todo`, the mission header (`MissionSeed::journal_question`), and the systems brief's decisions section (`open_questions`).
## Non-obvious
- Removals append audit lines on `history` so options and evidence can leave without erasing the record.
- Reopen takes a Deferred or Abandoned question back to Open (the undo for Abandon); a Decided one stays decided.
- Due nudges only paint on the Journal page; dismiss sets `nudge_dismissed` and never auto-decides.
## See also
- app-config, app-module, [amr](amr.md)
