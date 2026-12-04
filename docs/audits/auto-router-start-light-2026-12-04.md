# Auto router: start light, work up (audit, 2026-12-04)

Base: `beta` @ `864ded5fd`. This note was written before the change, then updated with the table of what the change does.

## What the router did before

| piece | where | what it covers |
|---|---|---|
| Hosted route | `route/mod.rs` `Router::choose`, `ladder.rs` | model, effort and cost class per call. Pure, no machine load. |
| Which local model loads | `route/local_swap.rs` `target` / `plan` | the Settings pick, then step-downs for a low battery, a game, memory that no longer fits, a light task kind, a chat tier (Speed or Performance), a task the pick is bad at. |
| Machine load | `route/local_scale.rs` (`Scale`, `Room`, `Need`), `local_sampler.rs` | free VRAM and RAM, system CPU %, battery, governor (`saving`), a game (`gaming`). |
| Swap safety | `local_swap::plan` | cooldown (`SWAP_COOLDOWN_SECS` 120), never swap while a reply runs, a bigger model loads after the reply (`Plan::Later`). |
| Logs | `local_gov.rs` `governor.jsonl`, health log | governor events and loads. Not the routing decision. |

## What was solid

- A pure swap plan with literal tests, a cooldown, an in-flight guard and a record of why a stand-in is loaded.
- Memory, battery and game pressure already step the pick down. Nothing here was rebuilt.

## What was missing (the gaps this change closes)

1. **No start-light.** Balanced chat with dynamic on stays on the Settings pick: the need is Normal and `best_for` ignores chat turns. A "hey" loads or keeps the biggest pick.
2. **No task classifier for chat.** Only task kinds (code, vision and so on) existed. A quick question and a long proof looked the same.
3. **Other apps' CPU load never lightened a turn.** Only the governor's `saving` or a game did.
4. **No adaptive grace window.** A swap back down was either never or after the idle timer.
5. **No escalation on a retry.** "That's wrong" or the same message again changed nothing about the model.
6. **No routing log** and **no (class x resources) tests.**

## What this change adds (PR 1)

- `route/light_start.rs`: a pure policy. Rules sort the turn into a class (casual, quick Q&A, summarize, coding, agentic, hard reasoning, general), the load into a pressure (idle, normal, busy, starved) and the pair into a tier (light, standard, heavy). No model runs to classify. A turn the rules can't place is marked ambiguous, for the time-capped triage that comes next.
- `local_swap::start_light`: only the light tier changes the pick. It picks the lightest model on disk, keeps a warm lighter model, and keeps a warm big model through the adaptive grace window. A turn above the light tier leaves a light stand-in at once. Standard and heavy tiers fall through to the existing logic.
- Retry escalation: a retry or "try again" starts one tier up, and a starved machine stops at standard.
- The steps of one turn after a tool result reuse the turn's start, so no swap happens between them.
- `{config}/local/routing.jsonl`: one local-only line per turn and model with class, pressure, free MB, CPU, battery, tier, model, reason and escalated. It holds no words from the turn. 7 days kept.
- Literal-value tests for every (class x pressure) cell, the grace figures, the classifier and the plan.

## Before / after (from the plan tests, a 12B pick with 8,399 MB run size and a 2B at 3,888 MB on disk)

"Before" is `local_swap::plan` with no start (what beta does). "After" is the same plan with the turn's start.

| class | pressure | tier | before | after | heavy loaded? |
|---|---|---|---|---|---|
| casual / quick Q&A | idle | light | pick (12B) | 2B | no |
| casual / quick Q&A | normal | light | pick | 2B | no |
| casual / quick Q&A | busy | light | pick | 2B | no |
| casual / quick Q&A | starved | light | pick | 2B | no |
| summarize / general | idle, normal | standard | pick | pick | yes (as before) |
| summarize / general | busy, starved | light | pick | 2B | no |
| coding / agentic / hard | idle | heavy | pick | pick (then Performance step-up as before) | yes |
| coding / agentic / hard | normal, busy | standard | pick | pick | yes |
| coding / agentic / hard | starved | light | pick | 2B | no |

A casual turn with a 12B warm stays on it for the grace window (120 s default, 240 s after a question, 20 s after a thanks, 60 s after a rhetorical line, a half on a busy machine, none on a starved one), then steps down. A coding turn on the 2B loads the 12B at once, ignoring the swap cooldown.

## Measured figures

Not measured here. This box has no GPU and no GGUF files, so real warm-up, swap, first-token and handoff times could not be taken. Catalog-derived estimates only: loading the pick costs about 8.4 GB of memory traffic against about 3.9 GB for the lightest, so a start on the lightest model should load in roughly 45% of the time and a swap up costs one full load of the pick. The thresholds (`BUSY_CPU_PCT` 60, `STARVED_CPU_PCT` 90, `BUSY_FREE_MB` 6,144, `STARVED_FREE_MB` 3,072, the grace figures) are starting values and are not yet tuned from hardware. They are constants with tests, so a measured change is a one-line edit.

## Not in PR 1 (next PRs)

- A second server loading beside the running one, with a handoff (decided against, see Step 5).
- Measured warm-up, swap, first-token and handoff figures.

## Step 1: escalation on a weak answer

After each final reply (no tool calls left) `light_start::weak_answer` judges it with rules only, no model: empty, cut off by the token budget, a refusal (`nyx_core::local_refusal::is_refusal`), a short "I don't know" / "I'm unable" opener (160 characters or fewer), under 12 characters to a 120-character ask, or a loop (four or more sentences, a quarter or fewer unique). `note_reply` records the time; the next new person turn within `WEAK_WINDOW_MS` (10 minutes) starts one tier up through the same `step_up` a retry uses, and the decision line carries `"weak": true` with `escalated`. The mark is used once. A good short reply, or one that made tool calls, is never weak. Helper turns (titles, summaries) read the log without bumping the turn counter, so they neither use up nor reset the mark.

Not measured: the share of real replies the detector flags. The opener list and the length limits are starting values with literal tests.

## Step 2: the grace window on the idle swap-back timer

Before, the grace window was only read when the next turn arrived. A big model that finished its work then sat until the idle unload (600 s by default). Now `local_sidecar::tick_swap_back`, called from the sampler tick beside `tick_scale`, reads the last turn's start: once the time since the last reply reaches `light_start::swap_back_after` (the turn's grace window; none when the machine is now starved; halved when it turned busy since), and `local_swap::swap_back` finds a lighter model on disk, it stops the big one and loads the lightest in the background (`StandIn::StartLight`), so the next quick turn finds a warm light model. It does nothing while a reply runs, inside the 120 s swap cooldown, with Keep loaded on, with a forced model, with dynamic routing off, or during a game (the game path owns that).

Not measured: the warm-up of the light model after a swap back and whether the window lengths feel right on real hardware (starting values).

## Step 3: quiet-hours unload and re-warm

The quiet-hours rule already existed for automations: Settings → Behavior holds an optional window (`HH:MM` start and end, empty means none) and the shell reads it against the window's own clock (`quiet_now` in `src-tauri/src/lib.rs`, `nyx_core::quiet_hours_active`). This step hooks the local model into that same window; it adds no setting.

The shell gives the sampler a reader (`local_sampler::set_quiet_probe`, set in `src-tauri/src/local_governor.rs`), read on the slow tick (about every 10 s). While the window is on, `local_sidecar::tick_quiet_unload` stops a model that has sat idle for the base grace window (120 s, `light_start::quiet_unload_due`), whatever its size, unless Keep loaded is on, a request is running, or the model is covering for the cloud. The swap-back load and the habit warm-up stay off while quiet, so nothing re-loads the model overnight. The first request after the unload (or after the window) goes through the normal start-light path, which loads the lightest model for a quick turn; that is the re-warm on first activity. A quiet unload does not teach the learned idle timer, since the window, not the person, ended the session.

Not done here: a window auto-detected from usage patterns. With no saved window there are no quiet hours and nothing changes. A model that is not loaded at the first request pays one cold load of the light model (an estimate, not measured here).

## Step 4: time-capped triage for ambiguous turns

`light_start::classify` already flagged a long message it could not sort as `ambiguous`; nothing used the flag. Now `start_for_turn` (`local.rs`) asks `light_start::triage_wanted`: a person's new message, text only, with the machine Idle or Normal (never Busy or Starved). If so, `local_triage::triage` sends one question to the already-warm server: a 600-character slice of the message, "one word out of casual, quick, summarize, coding, reasoning, general", 4 tokens, temperature 0, thinking off, over loopback with a 1.5 s hard cap (`local_triage::CAP`, enforced both by the HTTP timeouts and by a thread with a channel deadline).

Deterministic fallback: triage only runs when a server is up, idle and not starting or paused (`local_sidecar::idle_endpoint`, `try_lock`, never waits) and the warm model is the lightest on disk. It never loads, swaps or waits for a model. A late reply, an error, an empty reply, a first word that is not exactly one of the six labels, or any of the gates failing leaves the classifier's result untouched (`light_start::after_triage`), so the turn starts as it did before this step. The answer can place a turn in a class but cannot mark it Agentic (that comes from the route class). The decision line gains `"triaged": true|false`; it never holds the user's words.

Not measured: how often the label agrees with a bigger model, and the real latency of the one-word call (the cap is a ceiling, not a measurement).

## Step 5: background pre-load of a heavier model, with a handoff

Not built, on purpose. The card asked for it only if it stayed small, and a true handoff does not.

What already covers the cost of a step up:
- A step up above the light tier loads the Settings pick (or the Performance model for hard work). `local_sidecar::tick_prewarm` already reads the pick, its drafter, the game stand-in and the last task's best model into the OS cache once a minute whenever that file is not the one running, so the load after a weak answer or a retry reads from memory, not the disk. `WARM_LOAD_PCT` already lets a task pick load at once when most of its file is cached.
- A step up that is not urgent already loads in the background once the chat is quiet (`tick_scale`, `PENDING_STEP_UP`), and `local_swap::plan` returns `Later` so a reply in hand never sits through a reload.

What a true handoff (start the heavy server beside the light one, switch the slot when it answers, retire the light one) would add: a second live server in the sidecar, a "preloading" flag that the request path, the idle unload, the governor, a game stop, the quiet-hours unload and the swap-back tick all have to honor, a leak path if the app stops mid-load, and memory for both models at once (about 3.9 GB plus 8.4 GB for the catalog's 2B and 12B). It would touch the load path every other step relies on, and its gain cannot be measured on this box, so it stays out until figures from real hardware show the read-from-cache load is still too slow.

Not measured: the load time of a pick read from cache against one read from disk, and the first-token time after a handoff. These stay catalog-derived estimates in the Measured figures section.
