# Learning sequence hook (Phase 3 GRU — documentation only)

This document defines the dependency-free interfaces a future CPU-only
`candle-core` / `candle-nn` **0.11.1** GRU would plug into. **No neural
runtime is linked today.** Statistical shadow models and a future GRU both
write the same `shadow` table under different `name` values.

## Read interface over `events`

Ordered sequences are keyed by salted hashes of conversation / run ids
(`hash_subject("ep", …)`). Readers must:

1. Filter `recording_gen` to the current generation (Forget invalidates older).
2. Use only events with `at_ms` **before** the decision being scored.
3. Honour `feature_schema_ver` (`nyx_core::learn::sequence::FEATURE_SCHEMA_VERSION`).
4. Split time-ordered train / held-out windows per user (no cross-user mix).
5. Treat `outcome_kind = censored` as non-updating for yes/no counters.

Shared helpers: `nyx_core::learn::sequence` (`Decay3`, `SeqState`,
`FeatureSnapshot`, circular time, lag-1/lag-2 backoff).

## Shadow predictor interface

```text
predict(snapshot: FeatureSnapshot, eligible: [ActionId]) -> (ActionId, p_calibrated)
```

- Input is the same fixed-size snapshot routing already logs.
- Output is a choice among **already-eligible** arms (pins, privacy, stakes,
  2-strike, local-only filters already applied).
- Write to `shadow(name, rule_choice, model_choice, model_p, feature_schema_ver, …)`.
- Statistical learner name today: `route_sequence`.
- Future GRU name (inactive): `route_sequence_gru`.

## `models` table weights

Columns: `name`, `version`, `schema`, `trained_ms`, `n`, `brier`, `ece`,
`blob`, `active`. Future candidates start with `active = 0`. Promotion uses
`nyx_core::learn::calibration` and `decide`, never a user-facing toggle.

## Future GRU candidate (not shipped)

- CPU-only `candle-core` / `candle-nn` 0.11.1 (MIT/Apache-2.0).
- Periodically retrained on stored history (not one-event online updates).
- Example size: one-layer GRU, input = hidden = 32 → **6,336** parameters
  (**25,344** bytes weights only).
- Entry / graduation gate: `nyx_agent::route::gru_gate` (pure Rust thresholds).
- Must share calibration, drift fallback, hard safety invariants, retention,
  and unified Forget. Remain shadow-only until the gate and canary pass.

## Entry conditions (summary)

See `gru_gate::may_enter_shadow` / `may_graduate`: ≥ 2,000 settled OPE-eligible
decisions across ≥ 28 local days, Brier/ECE plateau, residual lag-2/3 signal
with bootstrap CI excluding 0; graduation needs paired DR **and** SNIPS lift
lower bounds > 0, ECE ≤ statistical, p95 ≤ 1 ms, ≤ 1 MB, zero safety
regressions, canary passed.

Neural models likely need hundreds to thousands of labelled sequences per
user before beating the statistical layer (**inferred**, untested).
