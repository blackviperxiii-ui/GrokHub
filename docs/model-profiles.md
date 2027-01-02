# Built-in model profiles

The router starts every cloud model from a profile, so it doesn't have to learn each one from scratch. Live measurement then adjusts the priors as calls come in.

- **Cloud models:** `crates/nyx-core/data/model_profiles.toml`, compiled into the app.
- **Grok 5 beta:** `crates/nyx-core/data/model_profiles_grok5.toml`, loaded after that file with the same schema. It stores list prices, and its aliases come only from the account's own xAI listing.
- **Local models:** `crates/nyx-core/data/local_catalog.toml` (skills and badges), updated through the signed catalog feed.

## What a row holds

Each `[[model]]` row is one model, keyed by its wire id (`grok-4.7`, `claude-sonnet-5.5`, `deepseek/deepseek-v4.1-flash-1214`). Every field except `key` is optional, and a missing field means unknown, never zero.

| Field | Meaning |
| --- | --- |
| `provider` | `xai`, `anthropic` or `openrouter` |
| `aliases` | Other ids for the same model (`claude-sonnet-5-5`, `grok-code-fast-1`) |
| `mirror` | The model's OpenRouter id, for the updater's cross-check |
| `tier` | `frontier`, `flagship`, `workhorse`, `fast`, `paid` or `free` |
| `intelligence` | Artificial Analysis Intelligence Index (0-100) |
| `roles` | Purpose tags the scorer reads (`long`, `free_code`, `never_default`, …) |
| `caps` | Capability priors, 0-100: chat, code, tools, reasoning, long_context, vision, audio, search (web search and research; search also has its own sourced file, below) |
| `lane` | Grok lane picker seeds (set on the derived lane caps; `speed_floor` only raises speed) |
| `prompt`, `cached`, `cache_write`, `completion` | USD cents per 100M tokens ($1 per 1M = 10_000) |
| `prompt_long`, `completion_long`, `long_threshold` | The long-prompt price step |
| `context`, `max_output` | Window and output cap, in tokens |
| `input`, `output` | Modalities |
| `tools`, `structured`, `reasoning` | Tool calling, structured output, reasoning |
| `efforts`, `default_effort` | Reference only; efforts are applied from a provider's own listing |
| `thinking_off` | `false` when adaptive thinking is always on: Nyx never asks to turn it off and sends Low effort with a larger `max_tokens` instead |
| `trains`, `retains`, `moderated` | Data policy |
| `expires`, `hosts`, `probation`, `speed_tps` | Lifecycle and speed priors |
| `source`, `verified` | Where the facts came from and the day they were checked |
| `best_for` | Task tags the model fits (`chat`, `code`, `reasoning`, `chat_quick`, …) |
| `avoid_for` | Task tags to skip when a better fit exists |
| `speed_tier` | `instant`, `fast`, `standard`, or `slow` |
| `cost_efficiency` | How far the price goes for the capability (0–100) |
| `tool_reliability` | Prior that tool calls land correctly (0–100) |
| `why` | Concise routing rationale the scorer and hybrid quote |
| `uncensored` | Dedicated uncensored/abliterated route target (local subset only; cloud rows omit it) |
| `estimate` | Fields that are judgment, not a provider's stated fact |
| `pin` | Fields that beat a provider's listing |
| `gone_since` | The day the provider stopped listing the model |
| `note` | Free text. The file has no comments, because the updater rewrites it |

## Which value wins

1. A user override (see below).
2. A pinned profile field.
3. The provider's own listing (xAI API, OpenRouter, Anthropic).
4. The profile.

Direct xAI prices and windows come only from the xAI API listing, or from the profile when only Grok Build lists the model. A row never mixes the two, and an xAI API row with nothing in it stays a ghost.

## Updating

- **Automatic:** `.github/workflows/model-profiles.yml` runs every Monday. It pulls OpenRouter's public `/api/v1/models` list, updates the facts on OpenRouter rows (prices, window, max output, modalities, tool support, expiry), adds new free models on probation, stamps `gone_since` on models that left the list, and opens a PR to beta. The job refuses to write when the list is missing most rows, which means a bad fetch.
- **By hand:**
  ```
  python3 .github/scripts/model_profiles.py check    # print drift
  python3 .github/scripts/model_profiles.py write    # apply it
  python3 .github/scripts/model_profiles.py format   # canonical layout after a hand edit
  ```
  Direct Claude and xAI rows have no public price list. Check them against the providers' pricing pages, set `verified`, and run `format`. `check` reports when a direct row differs from its OpenRouter mirror.
- **A new model:** add a row with the provider's facts, set `source` and `verified`, put judgment values in `caps` and list `caps` under `estimate`. The tests in `model_registry::builtin` and `test_model_profiles.py` check the file.

- **Order of the free models:** the top-level `free_chain` list names the OpenRouter `:free` ids that "Free — automatic" tries, in order, with `openrouter/free` last. The updater preserves it. An id OpenRouter stopped offering is skipped, and models that train on prompts are skipped unless the account and the user's privacy setting allow them. A `free_chain` in `profile_overrides.toml` replaces the whole order.
- **Retiring a superseded OpenRouter model:** remove its profile and add the exact wire id to the top-level `retired` list. The updater preserves this list and skips these ids and all `~` floating aliases in both new-free and new-paid discovery. The registry also excludes them from Auto discovery and retires existing cached records, so an available alias cannot silently become a separate measured model. Keep pinned versions and distinct direct/failover routes. Retirements are a bundled-catalog policy, not a user price or capability override.

## User overrides

`{config}/models/profile_overrides.toml` uses the same schema (`schema = 1`, then `[[model]]` rows). An override row's fields replace the built-in row's and are pinned, so they beat listings too. A key the profiles don't have adds a row. A file that doesn't parse is ignored as a whole. The router reads it when the model registry loads.

## Local models

Every on-device chat model in `crates/nyx-core/data/local_catalog.toml` carries a profile too, read into `LocalModel::profile`:

- `params_b`, `active_b`: billions of parameters, all and active per token (they differ for a mixture of experts).
- `ctx_max`: the context window it was trained for, known before the download.
- `tok_s_tier`: estimated tok/s on each hardware tier's reference GPU (T1 6 GB, T2 8 GB, T3 16 GB, T4 24 GB), only on tiers whose VRAM holds it. The hot-swap lineup (`model_lineup::est_tok_s`) starts from the figure for this PC's tier; the setup wizard's default still uses `tok_s`, and a speed test replaces either.
- `gaming_safe`: at most 4.5 GiB at the default context and quality 38 or more. A game swaps to the lightest gaming-safe model below the one in use, and to the lightest one when none is.
- Selection metadata (same shape as cloud): `best_for`, `avoid_for`, `speed_tier`, `cost_efficiency`, `tool_reliability`, `why`.
- `uncensored = true`: dedicated route target for refusal-prone (Explicit 18+) asks. Only a subset of abliterated chat rows set this — coding specialists and the weakest gaming-safe rows do not. The auto-router sends refusal-prone asks there first; `refusal_retry` stays the safety-net after an online refusal.
- Tool calling, memory need, quality and tier were already on the row (`badges`, `run_mb`, `min_budget`, `skills`, `tier`); `LocalModel::tools()` reads the badge.

Rows can also carry sourced facts, read by `local_setup::facts(id)` (types in `crates/nyx-core/src/local_facts.rs`):

- `scores`: published benchmark results, each with its `benchmark`, `precision`, `source` and who reported it (the vendor or the official board). A quantized file nobody has measured is `Unknown`. Never copy a full-precision score onto a quant.
- `license_record`: the upstream licence next to the GGUF repo's tag, so a mismatch shows.
- `engine_issues`: open llama.cpp bugs that affect tool calls. `hold-tool-turns` keeps the model off code turns until the installed engine build reaches `fixed_in`. `not-coding-default` lets it code only when no clear model scores as well.
- `coding_from`: the memory from which the row can fill the lineup's Coding slot (`model_lineup::Goal::Coding`). The highest-scoring row that fits wins. Settings → Local AI adds the slot to the lineup download; a coding model already on disk takes code turns either way while Dynamic is on.
- `general_model`: a general model that also fills the Coding slot on small computers, so its family's names aren't read as coders.

Everything above is an estimate until measured: `estimate` lists the fields, and a field moves to `measured` once someone measures it. To add or change a model, set its `params_b`, `active_b` and `ctx_max`, then:

```
python3 .github/scripts/local_profiles.py write   # derive tok_s_tier, gaming_safe, estimate
python3 .github/scripts/local_profiles.py check   # what CI runs
```

Raise the catalog's `version` with any change, so a newer signed catalog reaches older apps.

## Comparing cloud and local models

`Registry::scores(id)` returns the same six figures for any model in the registry: `speed_tps`, `intelligence`, `reasoning`, `code`, `search` and `chat`. Each is `None` when nothing is known, never 0.

- **Cloud models** take them from the card the profile filled: `caps`, `intelligence` and `speed_tps`.
- **Local models** take them from the catalog's `skills`: chat → `chat`, code → `code`, reason → `reasoning`, long → `long_context`, quality → `intelligence`. The live local tier also carries the last speed test's tok/s and first-token time (`speed_tps`, `ttft_ms`). A local tier id with no catalog row has no scores.
- **Search** comes from `crates/nyx-core/data/model_search_scores.toml` (see below), for both cloud and local chat rows, only when a listing or pin left it unknown.

The route scorer doesn't weigh a local card's scores yet, so local picks rank as they did before.

## Search scores

`caps.search` is the model's web-search / research prior (0–100). It lives in a separate sourced file so the weekly profile updater never touches it:

- File: `crates/nyx-core/data/model_search_scores.toml` (compiled in; schema 1).
- Each `[[model]]` row: `key` (a `model_profiles.toml` key or a local catalog id), `search`, `source` (https URL), `verified` (`YYYY-MM-DD`), `estimate` (true when the score is judgment).
- No evidence → no row. Unknown stays `None`; never invent a bare 0 without a source that says the model cannot call tools.
- Precedence for cloud fill: listing or pinned value → profile `caps.search` → this file. Local catalog cards take the file when the catalog row has one.

### Rubric

| Band | When | `estimate` |
| --- | --- | --- |
| High (≈78–98) | Strong native web / browse tooling (xAI `web_search`+`x_search`, Anthropic `web_search`, OpenAI Responses `web_search`, Gemini Google Search grounding, Kimi official web search) | false |
| Mid (≈45–65) | Tool calling without a provider-native search tool (cabin / OpenRouter function tools, local llama.cpp tool calls) | true |
| Zero | Confirmed no tool calling (provider listing) | false |
