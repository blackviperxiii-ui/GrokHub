# Loadout custom local model (LoRA fine-tune): scout

Card 0.12. Research only: no code, no training run, no spend, no sign-ups or keys.
Date checked: 2026-12-02. Base: `beta` at `90dbefb8147dee34b80a429c8f691d9c4a3f1065`.

Every claim below carries a link that was opened on the date above. A claim with no
link is marked **(estimate)** or **(unverified)** and says how to settle it.

---

## Recommendation: prototype, not full go

Run one bounded prototype before committing to a real fine-tune. Three facts decide it:

1. **The idea is plausible.** The one public data point for "fine-tune a small model on
   tool-call trajectories" is Salesforce's xLAM-2. Its 8B model scores **46.68%** on the
   official BFCL V4 board against **42.57%** for Qwen3-8B (FC), and **70.00%** against
   **41.75%** on the multi-turn column
   ([board CSV](https://gorilla.cs.berkeley.edu/data_overall.csv),
   [paper](https://arxiv.org/abs/2504.03601)). Multi-turn tool use is what Loadout's
   local executor does. xLAM-2 is `cc-by-nc-4.0`, so it can't be our base
   ([model card](https://huggingface.co/Salesforce/Llama-xLAM-2-8b-fc-r)); it only shows the
   method works.
2. **The cost is small; the risk is the toolchain, not the money.** A training run is
   about 1 to 5 rented GPU-hours, roughly $1 to $9 at checked prices (section 3).
3. **Training on the user's own PC is blocked today.** Native Windows has no
   `bitsandbytes`, so only 16-bit LoRA runs there, and a 9B model needs 24 GB for that.
   WSL2 can do QLoRA, but the reports on this GPU class are mixed (section 4).

**Sized follow-up card (if approved): "Loadout LoRA prototype", one PR plus a report, no
product surface.**

| Step | What | Spend |
|---|---|---|
| A | On the PC, prove the toolchain on a ~3B model: Unsloth 16-bit LoRA on native Windows, export the adapter to GGUF, load it with `llama-server --lora`. Then try QLoRA on a 9B in WSL2 for 50 steps. Record what breaks. | $0 |
| B | Build 300 to 1,000 verified trajectories from synthetic Loadout tasks run against an online model through the existing live eval harness (section 2). | Under the harness's own $5-per-run cap, a few runs |
| C | Rent one 48 GB or 80 GB GPU for under 10 hours. Train a QLoRA adapter on the primary base, with the fallback base in reserve. | Under $25 hard cap |
| D | Evaluate stock versus adapter on the held-out tasks (section 5). Ship nothing; write the numbers. | $0 |

**Go gate for a real fine-tune:** the adapter beats the stock model on held-out
tool-call pass^k by a margin set before the run, with no drop on the regression set, and
the adapter loads on the shipping GGUF in `llama-server`. Anything else is **skip**.

---

## 1. Base model

Hard filters: 7 to 14B class, permissive license, tools in the chat template, a GGUF
path in `llama.cpp`, and a Q4 build that fits a 16 GB card with room for context.

| Candidate | Size | License | Context | Tool-call evidence | 16 GB fit (Q4) |
|---|---|---|---|---|---|
| **Qwen3.5-9B** | 9B | Apache-2.0 | 262,144 | BFCL-V4 **66.1**, TAU2 **79.1** (vendor-reported) | Catalog `run_mb` 6,896 |
| Gemma 4 12B | ~12B | Apache-2.0 | 256K | Tau2 **69.0** (vendor-reported); no BFCL number | Catalog `run_mb` 8,399 |
| Qwen3-14B | 14.8B | Apache-2.0 | 32,768 native, 131,072 with YaRN | BFCL V4 official **41.03%** (FC) | About 9 GB weights at Q4 (estimate) |
| Hermes 4 14B | 14B, Qwen3-14B base | Apache-2.0 | Qwen3-14B's | Tool-call format built in; no BFCL number | As Qwen3-14B |
| gpt-oss-20b | 21B, 3.6B active | Apache-2.0 | Not checked | No official BFCL row; Qwen's card shows `--` for it | Runs within 16 GB (MXFP4) |
| Ministral 3 14B | 14B | Apache-2.0 | 256k | No BFCL row | Not checked |

Sources: [Qwen3.5-9B card](https://huggingface.co/Qwen/Qwen3.5-9B) (license, the
BFCL-V4 and TAU2 rows, 262,144 context),
[Gemma 4 12B card](https://huggingface.co/google/gemma-4-12B-it) (license, 256K, Tau2),
[Qwen3-14B card](https://huggingface.co/Qwen/Qwen3-14B),
[Hermes 4 14B card](https://huggingface.co/NousResearch/Hermes-4-14B),
[gpt-oss-20b card](https://huggingface.co/openai/gpt-oss-20b),
[Ministral 3 14B card](https://huggingface.co/mistralai/Ministral-3-14B-Instruct-2512),
[official BFCL V4 board CSV](https://gorilla.cs.berkeley.edu/data_overall.csv).
`run_mb` is from `crates/grokhub-core/data/local_catalog.toml` in this repo.

What the table does not say, stated plainly:

- **The numbers are not comparable across columns.** The Qwen3.5 and Gemma 4 figures come
  from the vendors' own cards and the vendors' own harness settings. The Qwen3-14B figure
  is from the official board. The official board has no row for Qwen3.5, Gemma 4,
  gpt-oss-20b, Ministral 3 or Hermes 4. Run the same held-out set on every finalist
  before picking.
- **The board's multi-turn column is the one that matters here, and it's low for stock
  models.** Qwen3-14B (FC) scores 34.75%, Qwen3-8B (FC) 41.75%, Gemma-3-12b-it 5.75%
  ([CSV](https://gorilla.cs.berkeley.edu/data_overall.csv)). That is the headroom a
  fine-tune would go after.

**Primary: Qwen3.5-9B.** It has the strongest published tool-call numbers in the size
class, it already ships in the catalog, and the catalog measures 68 tok/s on the 16 GB
tier (`tok_s_tier` T3). **Fallback: Qwen3-14B or Hermes 4 14B**, because they use plain
attention, which has the least risky LoRA export path.

**Risk on the primary (unverified).** Qwen3.5 uses a hybrid linear-attention design.
`llama.cpp` converts the model itself
([`conversion/qwen.py`](https://github.com/ggml-org/llama.cpp/blob/master/conversion/qwen.py),
class `Qwen3_5TextModel`), but no source I found says its LoRA adapters convert and
load cleanly. The prototype's step A must settle this first. If it fails, switch to the
fallback base before spending anything.

**Catalog caveat.** The catalog's Qwen3.5 and Gemma 4 entries are community abliterated
builds, not the stock weights. An adapter trained on stock weights and loaded on an
abliterated GGUF is not guaranteed to behave the same. Decision for the maintainer:
train on the same weights that ship, or ship a stock build for the LoRA profile.

---

## 2. Training data plan and privacy

**Principle: no new product surface.** Loadout's rule is zero new asks, parks or
toggles, and the product never writes to Notion. So the plan adds nothing to the app.
Everything below is an offline script a maintainer runs by hand.

### What exists today

Local logs hold little. The trajectory file keeps only the commands, pass or fail, and a
200-character excerpt with secrets redacted (`TRAJECTORY_EXCERPT_CHARS`, `clip_excerpt`
in `crates/grokhub-core/src/trajectory.rs`), and rotates at 2 MiB. `outcomes.jsonl` and
the run metrics hold per-task results and tokens, with no reply text. `PRIVACY.md`
says the app has no telemetry and data stays on the computer. **These logs are not
training-grade**: they lack tool arguments, tool results and full replies.

### Sources, in order of preference

1. **Synthetic tasks (default).** Run Loadout-style tasks against an online model
   through the router's planner/executor path, in a throwaway workspace and config, with
   the existing live eval harness
   (`crates/grokhub-agent/src/eval/live.rs`: fresh workspace per try, cost cap
   `MAX_BUDGET_USD` of $5 per run). No user data enters the set. The harness already
   scores each try with literal checks (`all`, `any`, `none`, `file_after`, required
   tool calls), so "correct" is machine-decided.
2. **The maintainer's own chat logs (off by default, explicit OK per export).** There is
   no recorder today, so this needs a new local-only capture, which would be a product
   change and its own card. Not part of the prototype.
3. **Other people's data: never.** There is no collection, upload or telemetry path, and
   none is proposed.

### Selecting correct runs only

Keep a trajectory only if all of these hold:

- The task's own literal checks passed, and the file or tool side effects are what the
  task expects.
- The run did not end in an error, a cancel or an escalation to a bigger model.
- The tool calls validate against the tool schema (the repo's `schema_check` already
  does this for the local path).
- A second pass drops any trajectory whose reply contains anything the redaction step
  below changed, so a repaired trajectory never trains the model.

### Redaction

Reuse what exists: `redact_secrets` and `redact_for_share`
(`crates/grokhub-core/src/redact.rs`) and `redact_pii` (`crates/grokhub-core/src/pii.rs`,
emails, phones, cards, SSN-shaped numbers, street addresses). Add what is missing:
home-folder paths rewritten to `/home/user`, and a name list. Synthetic tasks only
contain invented names, so the name list matters for source 2 alone. Then fail closed:
an unredacted hit drops the whole trajectory instead of masking it.

### Storage, retention, deletion

- Training sets and adapters stay on the maintainer's computer in a folder outside the
  repo, never committed. A rented training box gets only the redacted JSONL, and is
  wiped when the run ends.
- Keep a set until the adapter it trained is replaced, then delete it. Source 2 files
  are deleted right after the run that used them.
- Deletion is deleting the folder. No remote copy exists to chase.

### Volume

Unsloth's own guidance: at least 100 rows as a floor, 1,000 or more rows preferable
([datasets guide](https://unsloth.ai/docs/get-started/fine-tuning-llms-guide/datasets-guide)).
Plan 300 to 1,000 for the prototype and 1,000 to 3,000 for a real run.

---

## 3. Cost

Nothing was spent. Prices checked 2026-12-02.

| Provider | GPU | Price per hour | Source |
|---|---|---|---|
| Runpod | A100 PCIe 80 GB | $1.79 secure, from $1.19 community | [pricing](https://www.runpod.io/pricing) (page dated 2026-11-09) |
| Runpod | H100 PCIe | $2.89 secure, from $1.99 community | same |
| Lambda | A6000 48 GB | $1.09 | [pricing](https://lambda.ai/pricing) |
| Lambda | A100 40 GB | $1.99 | same |

**Training hours (estimate).** The inputs are assumptions, so the prototype must
measure them:

- 1,000 trajectories at about 4,000 tokens each is 4M tokens per epoch. Three epochs is
  12M tokens.
- A 9B QLoRA run at 2,000 to 4,000 tokens per second on a 48 GB or 80 GB card takes
  about 0.8 to 1.7 hours. A 3,000-trajectory run at the low end of that throughput
  takes about 5 hours.
- Plan 3 to 5 runs (data fixes, hyperparameters): **5 to 25 GPU-hours**.

**Rental cost (estimate).** 5 to 25 hours at $1.09 to $1.79 is **about $5 to $45**. The
prototype's hard cap is $25 with the first run expected under $10.

**Data generation.** Online-model cost per trajectory is not something I could check
without running the harness. The live harness prints a cost column per task and enforces
the $5 per-run cap, so the prototype reads the real number from its first run.

---

## 4. Where it trains

Target machine: Windows 11, RX 9070 XT (RDNA4, `gfx1201`, 16 GB), Ryzen 9 9950X3D
(which has an integrated GPU), 58 GB RAM.

**VRAM math.** Unsloth's published minimums
([requirements](https://unsloth.ai/docs/get-started/fine-tuning-for-beginners/unsloth-requirements)):

| Model | QLoRA (4-bit) | LoRA (16-bit) |
|---|---|---|
| 3B | 3.5 GB | 8 GB |
| 7B | 5 GB | 19 GB |
| 9B | 6.5 GB | 24 GB |
| 14B | 8.5 GB | 33 GB |

These are absolute minimums at short sequence length, so real jobs need headroom.
A 9B QLoRA fits 16 GB at 2 to 4K tokens. No 7B or larger 16-bit LoRA fits.

**Native Windows.** ROCm 7.2.1 PyTorch supports the card on Windows 11
([AMD matrix](https://rocm.docs.amd.com/projects/radeon-ryzen/en/latest/docs/compatibility/compatibilityrad/windows/windows_compatibility.html)),
and AMD's playbook trains on it with Unsloth. The same playbook says
`bitsandbytes` has no Windows ROCm build and uses `adamw_torch`, not 4-bit
([AMD playbook](https://developer.amd.com/playbooks/unsloth-llms-finetuning)). So native
Windows means **16-bit LoRA only**: 3B fits, 7B and up do not. One community write-up
runs stable 7.2.1 wheels natively on this exact GPU class, and warns that nightly wheels
lack the `gfx1201` kernels
([report](https://raw.githubusercontent.com/cantascendia/rocm-rdna4-windows/main/README.md);
single machine, treat as one data point).

**WSL2 or Linux.** Unsloth's AMD page lists `gfx1201` as fully supported on Windows,
WSL and Linux ([Unsloth AMD](https://unsloth.ai/docs/basics/amd)), and its table gives
QLoRA numbers for 9B and 14B. That is the vendor's claim for the toolchain, not a
measurement on this PC. Reports on the PC class itself are mixed:

- ROCm 7.2 works on an RX 9070 XT under WSL2 with `librocdxg`, but ROCm 10.1 wheels hang
  on the first kernel and trip the Windows GPU timeout
  ([ROCm issue 13291](https://github.com/ROCm/rocm-systems/issues/13291)).
- A Ryzen with an integrated GPU can make WSL2 report the wrong architecture
  (`gfx1036` instead of `gfx1201`)
  ([TheRock issue 9779](https://github.com/ROCm/TheRock/issues/9779)). The 9950X3D has an
  iGPU, so this applies.
- Pin ROCm 7.2.x, not 10.x, for the attempt.

**Answer.** Not as-is for a 7 to 14B model. Native Windows can't hold 16-bit LoRA at
that size, and WSL2 QLoRA is plausible but unproven on this machine. Step A of the
prototype settles it in a few hours at no cost. If WSL2 QLoRA works, the PC can train a
9B adapter for free and the rental falls away. If not, rent (section 3). Training also
takes the GPU for hours, so it cannot overlap with gaming.

---

## 5. Eval: held-out tasks against the current local profile

- **Baseline:** the stock model running as today's local profile (`slim_profile.rs`,
  the local executor in `route/hybrid.rs`), same GGUF, same prompt, same tools.
- **Treatment:** the same model plus the adapter, loaded with
  `llama-server --lora adapter.gguf` or applied per request through the `lora` field
  ([server docs](https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md)).
  Adapters can load at scale 0 and be switched on later, so one server serves both arms.
- **Harness:** the live eval already has a `LocalClient` that sends every call to the
  local model server with tools included
  (`crates/grokhub-agent/src/eval/live_shape.rs`), and 38 tasks, 20 of them in the
  regression set (`live_tests.rs`). Keep these 38 **out of the training pool**: generate
  training tasks from separate templates, so the eval stays held out.
- **Metrics:** pass@1 and pass^k per task (the harness's own report), tool-call schema
  validity rate, escalation rate to the planner, and the regression-set delta.
- **Optional outside check:** run the same base through BFCL's multi-turn category to
  compare against the public board
  ([BFCL](https://gorilla.cs.berkeley.edu/leaderboard.html)).
- **Gate:** as stated in the recommendation; margin fixed before the run.

---

## Skipped / not verified

- No training, conversion or load was run, so nothing here proves an adapter works.
- The Qwen3.5 LoRA-to-GGUF path is **unverified**; no source found either way.
- BFCL V4 numbers for Qwen3.5-9B and Gemma 4 12B are vendor-reported and not on the
  official board.
- WSL2 QLoRA on this PC is **unverified**. The sources conflict between the vendor's
  support table and community hang reports.
- Training throughput (tokens per second) and trajectory length are **estimates**.
- Online-model cost per trajectory was not measured.
- Context length for gpt-oss-20b and Ministral 3 14B's Q4 fit were not checked; both
  rank below the primary on the evidence gathered.
- Rental prices are list prices on the page dates above, and community-cloud
  availability was not checked.
