# R6 technique A/B eval

Model: grok-4.7 (fixed; offline scripted replay)

## Method

A = every optional cost technique off. Each B arm enables exactly one technique via a temp config dir (`tool_output_compact.toml`, `deferred_tools.toml`, `batched_tools.toml`, `prompt_diet.toml`), then an all-on arm of the first three. The stable prompt prefix is always on, in every arm. Same 22 fixture tasks and scripted model replies in every arm. No network, no paid runs.

Input usage is measured, not scripted: the replay captures every outbound request (system messages, then the tools array, then the other input items, as the wire body sends them) and estimates tokens as bytes / 4. The longest part of a request that repeats the start of an earlier request in the same task counts as cached, the way a provider prefix cache would hit; the rest is billable. Output and reasoning tokens still come from the fixtures. Cost uses the offline tick model in `metrics::offline_cost_ticks` (1 tick / billable input + 4 / output + 4 / reasoning). The scratch workspace path is replaced, terminal output (sh or PowerShell, so it differs by platform) counts as a fixed placeholder, and wall time is omitted, so the report is byte-stable.

Columns: **Prefix-stable** = bytes shared with an earlier request / bytes of every request after a task's first. **Schema B/req** = tools-array bytes per model call. **Calls/task** = model calls per task. **Tools/call** = tool calls per model call.

Recommendation rule: **adopt** only if cost per solved task falls and success delta is within ±1 task (noise); **reject** if success leaves noise or cost rises; otherwise **spike** (success within noise, cost flat — needs richer/live measurement before flipping any default).

## Arms

| Arm | Success | Cost/solved | Δ cost/solved | In tokens | Cached | Prefix-stable | Schema B/req | Calls/task | Tools/call | Noise | Rec |
|---|---|---|---|---|---|---|---|---|---|---|---|
| baseline (switches off) | 100.00% (22/22) | 8574.64 | — | 450932 | 263030 | 98.62% | 23705 | 2.45 | 0.31 | — | — |
| R3 tool-output summaries | 100.00% (22/22) | 8574.64 | 0 | 450932 | 263030 | 98.62% | 23705 | 2.45 | 0.31 | yes | spike |
| R4 deferred tools | 100.00% (22/22) | 7483.23 | -1091.41 (-12.73%) | 393097 | 229206 | 98.42% | 19421 | 2.45 | 0.31 | yes | adopt |
| R5 batched read-only | 100.00% (22/22) | 8574.64 | 0 | 450932 | 263030 | 98.62% | 23705 | 2.45 | 0.31 | yes | spike |
| prompt diet (lean prompt, sparse line numbers) | 100.00% (22/22) | 7775.36 | -799.27 (-9.32%) | 408593 | 238275 | 98.48% | 23705 | 2.45 | 0.31 | yes | adopt |
| all on | 100.00% (22/22) | 7483.23 | -1091.41 (-12.73%) | 393097 | 229206 | 98.42% | 19421 | 2.45 | 0.31 | yes | adopt |

## Per-technique notes

- **baseline (switches off)**: 22/22 success, 54 model calls, 450932 input tokens of which 263030 cached (98.62% prefix-stable), 23705 schema bytes per request, cost/solved 8574.64.
- **R3 tool-output summaries**: **spike** (Δ cost/solved 0). no request byte, call or schema change on this fixture set. Fixture tool outputs are a few bytes, below the size that triggers a summary.
- **R4 deferred tools**: **adopt** (Δ cost/solved -1091.41 (-12.73%)). input tokens 450932 → 393097; prefix-stable 98.62% → 98.42%; schema bytes/request 23705 → 19421
- **R5 batched read-only**: **spike** (Δ cost/solved 0). no request byte, call or schema change on this fixture set. R5 runs consecutive read-only calls from one reply in parallel; the model still decides how many calls a reply holds, so requests and model calls stay the same and only wall time (not measured here) can move.
- **prompt diet (lean prompt, sparse line numbers)**: **adopt** (Δ cost/solved -799.27 (-9.32%)). input tokens 450932 → 408593; prefix-stable 98.62% → 98.48%
- **all on**: **adopt** (Δ cost/solved -1091.41 (-12.73%)). input tokens 450932 → 393097; prefix-stable 98.62% → 98.42%; schema bytes/request 23705 → 19421

## Verdict

Recommendations above follow the rule mechanically from the measured requests. They price prompt bytes only: the replay cannot see output quality, real tokenizer counts, provider cache pricing (cached input is billed at 0 here), or wall time. No default is flipped by this report; the user decides which settings to turn on.
