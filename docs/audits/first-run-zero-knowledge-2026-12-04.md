# First run audit: install to a useful chat with no setup decisions

Base: `beta` at `864ded5fd`. Scope: a new user with no technical knowledge, no accounts and no API keys, on a fresh install of the desktop app. This note is the first deliverable of the zero-knowledge first-run work. The "after" column is the target the follow-up PRs are held to; the PR that lands each cut updates the measured number here.

## How the counts are made

- **Screen**: a full-window card or wall the user has to look at before the main window is free.
- **Decision**: a control the user is asked to choose between (a question, a pick, a toggle row, a sign-in). Skipping a screen is one click but zero decisions.
- **Required decision**: one the user cannot get to a first reply without.
- **Click path**: clicks on the fastest honest route to the first reply (every skip counted).
- **Term**: a word in the path a newcomer would not know.

All numbers come from reading the code, not from a timing run.

## What a new user meets today

| # | Where | Source | Screens | Decisions offered |
| --- | --- | --- | --- | --- |
| 1 | Welcome: text size, Skip setup, Tailor it, Just set it up | `ui/src/AutoSetup.tsx` `FirstRun` | 1 | 4 |
| 2 | Setup questions: 3 on the quick pace, up to 8 on the detailed pace, each with a Skip | `crates/nyx-core/src/autotune/questions.rs` `Pace::limit` | 0 to 8 | 0 to 8 |
| 3 | "You're set up": one Undo or Yes row per change, then Done | `AutoSetup.tsx` `Summary` | 1 | 1 per row |
| 4 | Get to know you: Welcome, About, Tone, Life, Review, Done | `ui/src/GetToKnowYou.tsx` `ORDER` | 6 | 6 (Skip for now ends it at step 1) |
| 5 | Finish setting up: Apps, Skills, Local AI, Import, Sandbox, Tour, First task | `ui/src/FirstRunV2.tsx` `FIRST_RUN_V2_ORDER` | 7 | up to 8 apps, 8 skills, 5 import sources, 3 tasks, Next on each |
| 6 | Empty chat: "Sign in to start" with one button and a console link | `ui/src/Chat.tsx` `SignedOut` | 1 (a wall) | 1, required |
| 7 | Local model by hand: Settings, Local AI, get the engine, wait, pick a model, download | `ui/src/LocalAi.tsx`, `ui/src/api.ts` `downloadModels` | 3 pages | 4 or more, required |

Row 5's Local AI step only describes the state and points at Settings; it sets nothing up.

### Before, in numbers

| Measure | Fastest path (skip everything) | Full walk (answer everything) |
| --- | --- | --- |
| Screens before the main window | 7 (Welcome, 3 questions skipped, summary, Get to know you skipped, Finish setting up skipped) | 23 (1 + 8 + 1 + 6 + 7) |
| Decisions offered | 11 (4 + 3 + 1 + 1 + 1 + 1 skip) | 50 or more |
| Clicks to the main window | 7 | 40 or more |
| Then, to a first reply with no account | sign-in wall, then 5 more clicks and a multi-GB wait by hand | same |
| Required decisions | 4: sign in or key, engine, model, download | 4 |
| Terms | 9 (provider-style "API key", keychain, xAI, MCPs, Connectors, Skills, Sandbox, `shell_sandbox.toml`, Engine) | same |

The route to a reply also depends on the chat accepting a local model with no sign-in. That is the router and sign-in nag work tracked on its own card, so this work does not touch `Chat.tsx`'s `SignedOut`, the router, or credentials.

## What is cut or automated

| Cut | How | Where it goes instead |
| --- | --- | --- |
| Welcome with four choices | One screen: "Get started" or "Not now". Escape stays. | A larger text size is still one click in Settings, Look & feel |
| Setup questions (up to 8) | None asked on first run. Auto setup still tunes from the device and learns later | Settings, Auto setup |
| "You're set up" summary | The first-run pass runs, the screen closes, and the corner note and Settings, Auto setup keep every change with its Undo | Corner note, Settings, Auto setup |
| Get to know you (6 screens) | No longer opens by itself | Settings, Personal, "Get to know you" |
| Finish setting up (7 screens) | No longer opens by itself | Settings, Personal, "Finish setting up" |
| Hand-made local model (engine, pick, download) | A hardware-fitted model is chosen by the existing picker (`LocalAiView.picker.selected`), the engine and the model download start on their own, with one progress line and a Stop button | Settings, Local AI keeps every control |
| "Sign in to start" as the only first thing | Left to the sign-in card; first run never asks for sign-in or a key | Settings, Account, as an optional extra |
| Jargon in the first-run path | Plain words: "helper on this PC" for the local model, no "engine", "MCP", "sandbox" | Power names stay in Advanced |
| Settings with 20 pages in 6 groups, power pages mixed in | Groups by goal, with one Advanced area holding the power pages | Settings top row |

## After, target

| Measure | Target |
| --- | --- |
| Screens before the main window | 1 |
| Decisions offered | 1 (Get started); Skip and Escape are not decisions |
| Required decisions | 0 |
| Clicks to the main window | 1 (0 when the window is closed with Escape or Skip) |
| Local model | Automatic: engine, then the fitted model, with a progress line and Stop; resumes after a restart; never starts on an install that already has chats; never re-asks after Stop |
| Terms on the path | 0 of the nine; the progress line says "Getting your helper ready on this PC" |

### After, measured (PR "First run: one welcome...")

Counted from the code and the harness walk in that PR (a stubbed desktop with the real page, no real download).

| Measure | Before (fastest) | After |
| --- | --- | --- |
| Screens before the main window | 7 | 1 (the welcome; "Checking this PC" is a moment on the same card, then it closes) |
| Decisions offered | 11 | 2 buttons (Get started, Not now), plus an optional text size button |
| Required decisions | 4 | 0 for the first-run flow itself (a reply with no sign-in waits on the router card) |
| Clicks to the main window | 7 | 1 (Get started or Not now) |
| Terms | 9 | 0 on the first-run path ("helper on this PC") |

What the PR changed:

- The welcome has Get started and Not now. Get started runs the device pass with no questions (`Pace::Instant`), closes the window by itself, and starts the helper download.
- The questions, the "You're set up" summary and the Tailor it path are gone from first run. Changes the pass makes are still listed with Undo in Settings, Auto setup. An offer the pass makes (for example the tray on a battery PC) is not asked at first run; it comes back as a corner note on a later pass.
- Get to know you and the longer wizard no longer open on their own (`auto={false}`); Settings, Personal opens them ("Get to know you", "Finish setting up").
- The helper downloads only after Get started (or after a saved unfinished Get started on the next launch). Not now, an install that has chats, and an install that already has a model download nothing.
- The progress line is one bar with Stop. A download that stops on its own is retried twice quietly (after 20 s and 2 min); a full disk is named plainly and not retried.

## Rails kept

- No confirm cards, parks or approvals are added. The only new control is Stop on a download the user can see.
- Existing installs keep working: the first-run window already never shows when the profile has chats, and the new local setup uses the same rule. Settings, data and saved progress are migrated, not deleted; Get to know you and Finish setting up keep their saved state and open from Settings, Personal.
- Nothing in the first-run path writes to Notion or any dev board, and nothing edits the app's own code or its safety or approval rules.
- Windows, Mac and Linux: the plan uses only the existing hardware reading and catalog (`nyx_core::local_setup::suggest`), so CPU-only machines get a small model, a PC that cannot run one gets no download and no error, and a platform with no engine build (`noBuild`) is left alone.

## Follow-up PRs

1. First run: one welcome, and the fitted local model sets itself up with a progress line.
2. Settings: groups by goal, power pages behind one Advanced area.
3. Plain-language errors for the local setup (disk space, interrupted download) that say what the app is doing.

## Skipped / not verified in this note

- No timed run on a real fresh install; counts are from the code.
- The first reply with no sign-in depends on the router and sign-in card, which are outside this work.
