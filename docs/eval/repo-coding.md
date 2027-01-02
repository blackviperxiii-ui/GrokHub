# Repo coding evals

Two suites measure how well the agent codes in a project chat. Both open the chat the way the app does: a git repository bound to the chat, the project chat's system prompt with the always-on coding skills, the shipping permissions and no turn cap. The shared setup is in `crates/nyx-agent/src/eval/repo_coding/mod.rs`. When the app changes how it opens a project chat, change that file to match.

## Scripted suite

The scripted suite needs no model and no toolchain. A scripted model plays fixed steps and each case checks what the harness did with them. Stand-in `go`, `cargo`, `npm`, `python3` and other toolchains answer from the files in the case.

```sh
cargo test -p nyx-agent --lib repo_coding::scripted::suite -- --nocapture
```

| Variable | Effect |
|---|---|
| `REPO_EVAL_ONLY=b10-` | Runs only cases whose id contains the text |
| `REPO_EVAL_OUT=/abs/report.json` | Writes the JSON report and a `.trace.txt` beside it |
| `REPO_EVAL_RECORD=1` | Writes each outcome into its case file |
| `REPO_EVAL_TRACE=1` | Prints every case's trace |

Each case is one file in `crates/nyx-agent/tests/fixtures/repo_coding/cases/`. `recorded` holds the outcome last seen on `beta`. The suite fails only when a case recorded as `pass` fails. A case recorded as `fail` that now passes is listed as improved, and the change that fixed it sets `recorded` to `pass`. The steps and expectations a case can use are documented in `crates/nyx-agent/src/eval/repo_coding/scripted.rs`.

## Live eval

The live eval gives a real model 20 original tasks, five each in Rust, TypeScript, Python and Go. There are eight multi-file fixes, four features, four refactors, two fixes inside a nested workspace and two reviews. Tests the model never sees grade the result. The example lives in `nyx-code` so each try runs with the app's real push and merge guard.

```sh
# List the tasks, or check that every reference solution passes and every untouched fixture fails.
cargo run -p nyx-code --example repo_eval -- --list
cargo run -p nyx-code --example repo_eval -- --check

# Grok, with an API key or the app's saved sign-in.
GROKHUB_EVAL_API_KEY=... cargo run -p nyx-code --example repo_eval -- --budget-usd 5 --out grok.md
cargo run -p nyx-code --example repo_eval -- --auth signin --budget-usd 5 --out grok.md

# OpenRouter.
GROKHUB_EVAL_OPENROUTER_KEY=... cargo run -p nyx-code --example repo_eval -- \
  --provider openrouter --provider-model vendor/model --budget-usd 5 --out router.md

# A model server on this computer or your network.
GROKHUB_EVAL_LOCAL_URL=http://127.0.0.1:8080 cargo run -p nyx-code --example repo_eval -- \
  --provider local --provider-model coder --context 32768 --out local.md
```

| Flag | Meaning |
|---|---|
| `--budget-usd N` | Spend cap, at most 5.00. Required except for `local` |
| `--k N` | Tries per task, run round by round. Default 1 |
| `--only a,b` | Only tasks whose id contains one of these |
| `--model M`, `--effort E` | Grok model and reasoning effort |
| `--context N` | Context window in tokens. A local model is assumed to have 32768, so pass the window your server uses |
| `--task-mins N` | Time limit per try. Default 20 |
| `--max-calls N` | Model call limit per try. Default 80 |
| `--call-timeout-secs N` | Limit per model call. Default 240 |
| `--deadline-mins N` | No new try starts after this |
| `--out report.md` | Writes the report and `report.md.json` after every try |
| `--resume` | Keeps the tries already in `report.md.json` |

A local run shapes each request as the app does for an on-device model: a lean prompt, a starting set of tools with the rest loadable, and a fit to the context window. Name a model from the app's catalog with `--provider-model` to get that model's own prompt profile and tool budget.

Providers, the spend cap, retries and the per-call timeout come from `crates/nyx-agent/src/eval/live.rs`. Each try gets a fresh temp repository and config folder. The model has the same access it has in a project chat, so run it on a machine where that is acceptable.

### Grading

- A try **passes** when the hidden tests pass and every file rule holds. Refactors add rules that the shared code moved into the new function.
- A review passes when the answer names the faulty function and the fault, and no file changed.
- A try that reaches its time or call limit is stopped and graded as it stands. **Finished** counts the tries that ended on their own without an error, so a harness that keeps a solved task going shows up as a gap between the two.
- A try cut off by the budget or a rejected key is left out of the results. `--resume` runs it again.
- Tasks take turns across languages, so a run cut short still covers each one.
- Rust needs `cargo`, Go needs `go`, Python needs `python3` (`python` on Windows) and TypeScript needs Node 22.18 or later, which runs TypeScript directly. No task downloads dependencies. Tasks whose toolchain is missing are listed as skipped.

Compare two runs on the same model and limits. One try per task is noisy, so treat a difference of one task in 20 as noise.

### Adding a task

Add a `.txt` file to `crates/nyx-agent/tests/fixtures/repo_coding/tasks/` and run `--check --only <id>`. The file opens with `key: value` lines and continues with sections headed `=== <section> <path>`.

- Keys: `lang`, `kind`, `ask`, optional `dir` (the folder grading runs in), `must` and `must-not` (`<path> <regex>`), and `finds` (a regex the answer must match).
- Sections: `repo`, `change` (uncommitted edits), `hidden`, `solution` and `answer`.
- Hidden tests go in `tests/hidden.rs`, `hidden_check.py`, Go tests named `TestHidden...`, or any TypeScript test file.

## Baseline

The first baseline is partial. It covers three tasks on one small local model, with limits well below the defaults. Use it as evidence that the eval runs end to end. Record a full run on your own model before comparing harness changes.

- Code: `beta` at `c5e7e7ff6` plus this eval.
- Model: Qwen3-4B (4-bit GGUF) served by llama.cpp `llama-server` b13695 on 4 CPU cores, with thinking off and at most 400 output tokens per call.
- Limits: `--context 16384 --max-calls 12 --task-mins 9 --call-timeout-secs 480 --k 1`.

| Task | Result | Stop | Calls | Tool calls | Input tokens | Output tokens | Seconds |
|---|---|---|---|---|---|---|---|
| ts-fix-grades | fail | end_turn | 6 | 6 | 30858 | 202 | 144 |
| py-fix-prefs | fail | call_limit | 12 | 11 | 69652 | 1181 | 428 |
| rs-review-tail | fail | call_limit | 12 | 10 | 70916 | 800 | 338 |

In total 0 of 3 passed and 1 of 3 finished, averaging 10 calls, 57142 input tokens, 727 output tokens and 303 seconds per try. In `ts-fix-grades` the model repeated a `repo_map` call with a wrong path until the turn ended. In `py-fix-prefs` it read the faulty code and then repeated `todo_write` calls. In `rs-review-tail` it named the fault and then edited the file.

Not recorded yet:

- Any online model (Grok or OpenRouter).
- The other 17 tasks on a local model, including every Go, feature and refactor task.
- A local run with the default limits of 80 calls and 20 minutes, or with a larger model.
