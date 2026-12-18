# Local runtime measured on an RX 9070 XT (2026-12)

Base: `beta` @ `bbc81aea9`. This audit records one measurement-only pass on the user's PC with the installed app's bundled `llama-server`. No repo checkout, build, or config edit happened on the test PC. This document was written off the test PC from the numbers the run produced. No code changes in this PR, and no constant changes.

## Machine and settings

| Item | Value |
|---|---|
| Machine | The user's PC. Windows 11 Home 10.0.26300, Ryzen 9 9950X3D, 60,836 MiB RAM. |
| GPU | Radeon RX 9070 XT 16 GB (`gfx1201`), driver 32.0.32031.5009. |
| Engine | The installed app's bundled `llama-server` b12963 (`debcc4d99`), variant `rocm`. The bundle is byte-identical to the official llama.cpp b12963 ROCm zip. |
| HIP runtime | AMD's official ROCm 10.0.0 Python wheels (`rocm`, `rocm-sdk-core`, `rocm-sdk-libraries`, `rocm-sdk-device-gfx1201`) in a separate folder. Only the measurement processes pointed at it. The system `PATH` and the app were not changed. |
| Server flags | `-dev ROCm0 --fit on -np 1 -c 4096`, f16 KV, 16 threads, batch 2048, ubatch 512. |
| Throughput method | Median (min to max) of 5 runs. Each run sends a 466-token prompt and generates 128 tokens. |
| Gate per row | A throughput row was kept only when the log showed `ROCm0` buffers, 0 errors, and a full 128 generated tokens. |
| Models | Only models already on disk. Qwen3-Coder-30B-A3B stands in for Qwen3.6-35B-A3B. Gemma 4 26B-A4B stands in for Gemma 4 31B. |

`pp` is prompt processing and `tg` is token generation, both in tok/s. Rows marked "inferred" are reasoned from the numbers, not measured directly.

## Why the run needed a separate HIP runtime

The bundled ROCm build loads `ggml-hip.dll`, which needs `hipblas.dll` and `rocblas.dll`. The official ROCm zip does not ship them, and the test PC has no HIP SDK. So the installed app loads the HIP backend, fails, and runs every model on the CPU with no error. The first CPU-only numbers are kept in the rows marked `A` as the as-shipped baseline. The GPU rows ran with the AMD runtime above.

`beta` already fixes the cause for new installs (`changelog.d/windows-amd-gpu-engine.md`). The `windows-x86_64-rocm` variant in `crates/nyx-core/data/runtime_engine.json` now lists `"needs": ["hipblas.dll", "rocblas.dll"]`, and `faster_engine_for` in `crates/nyx-core/src/runtime_download.rs` skips that build when the libraries are missing. a machine like this one then gets the standard build, which reaches the GPU through Vulkan. The installed app on the test PC predates that fix.

## Results

Item numbers: 1 swap time, 2 ROCm against Vulkan and MTP, 3 router mode, 4 IQ3_S against Q4_K_M, 5 planned against actual VRAM, 6 governor under sustained load. `A` rows are the as-shipped CPU-only state.

| # | Item | Model / condition | Settings | Result | Runs, spread | Limiter / note |
|---|---|---|---|---|---|---|
| 1 | Swap TTFT, warm | Qwen2.5-Coder-7B | GPU, 36-tok prompt, 1 tok out | 3.85–4.38 s spawn→first token (load 3.79–4.30 s) | 3 rounds, interleaved | Load-bound. File stayed in the OS cache every round, so no cold number exists for this model. |
| 1 | Swap TTFT, warm | Devstral 24B | same | 12.22 s | 1 (round 0, file cached by the run before) | Report's 2–8 s (RTX 4070, 8–20B) does not hold at 24B. |
| 1 | Swap TTFT, cold (inferred) | Devstral 24B | same | 41.53, 44.57 s | 2 (rounds 1–2, after the 7B and A3B evicted it from cache) | Inferred: 13.35 GB in ~41 s ≈ 0.32 GB/s mmap page-fault read rate. `--no-mmap` not tried. |
| 1 | Swap TTFT, warm | Qwen3-Coder-30B-A3B | same | 17.95 s (load 15.21 + first request 2.74) | 1 | The first request pays MoE expert pages faulting in from mmap. |
| 1 | Swap TTFT, cold (inferred) | Qwen3-Coder-30B-A3B | same | 52.75, 54.80 s (first request 5.9 s) | 2 | Same cache eviction as Devstral. |
| 1 | Swap TTFT, KV snapshot | Qwen2.5-Coder-7B | 1,718-tok prompt; llama-server `/slots` save/restore | no snapshot 3.45–4.82 s (median 3.47) vs snapshot 3.05–3.10 s (median 3.09); restore 0.04–0.05 s; file 94 MB | 3 each | Saves ~0.4 s, which is the prefill at ~3,800 tok/s. Nyx's `local_kv.rs` path itself is not measured. |
| 1 | Swap TTFT, KV snapshot | Qwen3-Coder-30B-A3B | same | no snapshot 14.67–15.48 s (median 15.24) vs snapshot 10.66–10.85 s (median 10.72); restore 0.05–0.08 s; file 161 MB | 3 each | Saves ~4.5 s, which is the prefill at ~390 tok/s (MoE experts partly on CPU). |
| 2 | ROCm decode / prompt | Qwen2.5-Coder-7B | GPU, 29/29 layers, ROCm0 4,535 MiB | pp 4,062 (2,681–4,114) tok/s; tg 108.0 (106.7–108.7) tok/s | 5 | Inferred: 4.17 GB × 108 ≈ 450 GB/s, ~70% of the card's 640 GB/s, so decode is memory-bandwidth bound. |
| 2 | ROCm decode / prompt | Devstral 24B | GPU, 41/41 layers, ROCm0 14,178 MiB planned | pp 679 (608–686); tg 28.49 (28.43–28.62) | 5 | Bandwidth bound, plus 1.5 GB silently in shared memory (row 5). |
| 2 | ROCm decode / prompt | Seed-OSS-36B | GPU, fit gave 45/65 layers, 6,655 MiB weights on CPU | pp 274 (261–284); tg 5.55 (5.35–5.70) | 5 | Bound by the CPU-resident layers. Only 11% above SLOW_TOK_S and below the 12 tok/s floor. |
| 2 | ROCm decode / prompt | Qwen3-Coder-30B-A3B | GPU, 49 layers (10 overflowing, experts → CPU 3,213 MiB) | pp 898 (712–929); tg 50.24 (49.89–50.46); rested repeat tg 45.61 (45.04–46.03); router-alone 52.3–53.9 | 5 + 5 + 3 | Session-to-session spread is ~±10%, larger than any within-session spread. |
| 2 | ROCm decode / prompt | Gemma 4 26B-A4B | GPU, 31 layers (5 overflowing) | pp 923 (690–967); tg 45.14 (44.27–49.90) | 5 | — |
| 2 | ROCm + MTP | Gemma 4 26B-A4B + MTP BF16 drafter | `--spec-type draft-mtp` | tg 37.48 (29.80–40.43), **17% slower than plain**; acceptance 0.77–0.80, mean accepted length 3.2 | 5 | Draft generation took 10.9 s over 198 calls (~55 ms each). With the drafter, the total of 16,184 MiB exceeds the ~13.4 GB dedicated budget, so drafts run from shared memory. |
| 2 | Vulkan vs ROCm | any | — | **Unmeasured** | — | The bundle ships no Vulkan backend. The official b12963 Vulkan zip exists but is outside "bundled engine only". |
| 2 | Backend `local_profile.rs` picks | — | — | **Unmeasured** (code not read on the test PC) | — | The app's `local_tune.json` keys every arm `RX 9070 XT \| ROCm`, even while it actually ran on CPU. |
| 3 | Router `--models-max 2`, second load | A3B first, then Devstral 24B | router, `--fit on`, ctx 4096, ROCm0 | Neither shrinks nor offloads. The second child's fit saw 16,140 MiB free (same as the empty card), planned 41/41 layers and changed nothing. Both claim full ROCm0 buffers (14,478 + 13,302 MiB on a 16 GB card). | 1 load sequence | On Windows, HIP's free-memory query ignores other processes' allocations, so `--fit` cannot react. |
| 3 | Router, cost of co-load | same | same | Windows paged both: dedicated A3B 13,399 → 6,871 MB, Devstral 6,966 MB (13,356 alone). First reply from the second model 66.8 s (11.4 s alone). Decode A3B 27.9–28.7 (alone 52.3–53.9); Devstral 6.04–6.33 (alone 28.5). | 3 decodes each | The governor flipped to `throttle` ("memory is running low") at 19:07:23 during this test. |
| 4 | Qwen3.6-35B-A3B UD-IQ3_S vs Q4_K_M | — | — | **Unmeasured**: the model is not on disk in any quant, and no IQ3_S of any A3B is on disk. Quality check not run. | — | — |
| 5 | Planned vs actual VRAM, dense | Devstral 24B | GPU, `--fit on` | llama fit plan: 14,178 MiB on device ("will leave 1,961 MiB free"). Actual: 13,376 MiB dedicated + 1,500 MiB shared. Dedicated is 5.7% under plan; the rest spilled to shared memory with no message. | 2 loads | HIP reported 16,140 MiB free while other apps held ~2.1 GB, and Windows capped the process at ~13.4 GB dedicated. The Nyx planner's own figure is **unmeasured**. |
| 5 | Planned vs actual VRAM, MoE | Qwen3-Coder-30B-A3B | GPU, `--fit on` | llama fit plan: 15,083 MiB (49 layers, 10 overflowing). Actual: 13,406 MiB dedicated + 2,471 MiB shared. Dedicated is 11.1% under plan. | 2 loads | Same cause. Outside a 5% bar. |
| 5 | Gemma 4 31B baseline | — | — | **Unmeasured**: not on disk. `local_tune.json` still references `Huihui-gemma-4-31B-it-qat-q4_0…Q4_K.gguf` (18,687,062,272 bytes), but the file is absent. | — | — |
| 5 | Nearest Gemma baseline | Gemma 4 26B-A4B Q4_K (QAT q4_0) | quant Q4_K; offload 31/31 (5 overflowing, experts → CPU 2,429 MiB); ctx 4096; KV f16 380 MiB; backend ROCm0; threads 16; batch 2048 / ubatch 512 | pp 923, tg 45.1 tok/s; dedicated 12,931 MiB vs plan 14,893 | 5 | — |
| 6 | Governor under sustained decode | Qwen3-Coder-30B-A3B | 40 × 1,024 tokens (15.4 min), then 30 × 1,024 | `governor.jsonl` made no transitions during either run. Run 1 tg: 45.8–51.8 for the first 20 requests, then 39.3–46.6 (−18%). Run 2: 42.6–50.6 with no trend. | 2 runs | The drop did not reproduce. GPU temperature and clock are not readable without new tools, so cause unknown (inconclusive). Every governor reason seen is memory, game or battery, never thermal. |
| A | As shipped (no hipblas): CPU only | 7B / Devstral / Seed-36B / A3B / Gemma A4B | engine as installed, 16 threads, 0 MB VRAM | tg 10.48 (7.17–10.90), repeat 11.11 / 3.83 / 2.50 / 23.04 / 17.75; pp 276 / 98 / 62 / 263 / 228 | 5 each | Inferred: 4.36 GB × 10.5 ≈ 46 GB/s of DDR5, so RAM-bandwidth bound. |
| A | As shipped: CPU MTP | Gemma 4 26B-A4B | `draft-mtp` | tg 22.84 vs 17.75 plain (+29%) | 5 | MTP helps on CPU and hurts on this GPU (row 2). |
| A | As shipped: CPU swap and snapshot | 7B / Devstral / A3B | short prompt; 1,718-tok snapshot | swap 4.2–4.8 / 11.8–30.3 / 14.9–33.4 s; snapshot 7B 8.3–11.3 → 2.7 s, A3B 14.7–17.9 → 9.4–10.9 s | 3 each | — |

## Findings

1. **The installed app runs on the CPU and records ROCm.** On the test PC today, every local model runs on the CPU without an error. `tune_key` in `crates/nyx-agent/src/route/local_autoconfig.rs` takes the backend that `choose_backend` picked, not the backend that loaded, so `local_tune.json` keys every arm `RX 9070 XT | ROCm`. `machine_key` in `crates/nyx-agent/src/route/local_bench.rs` names the GPU and has no backend part, so `bench_cache_v2.json` stores a 6.1 tok/s decode under the RX 9070 XT key that was measured on the CPU.
2. **`--fit` over-plans by about 2 GB on Windows.** HIP reports 16,140 MiB free even while other apps hold about 2.1 GB of the card. Windows caps one process at about 13.4 GB of dedicated memory. The rest of the plan spills into shared memory with no message. Devstral 24B lands 5.7% under its plan in dedicated memory and the A3B lands 11.1% under, outside a 5% bar.
3. **Router mode does not protect the second model.** With `--models-max 2`, the second child's fit sees the same 16,140 MiB as an empty card. It plans full offload and changes nothing. Windows then pages both models: the A3B drops from about 52 to 28 tok/s, Devstral drops from 28.5 to 6.2 tok/s, and the governor moves to `throttle` with "memory is running low".
4. **MTP hurts on this GPU and helps on the CPU.** With the BF16 drafter, Gemma 4 26B-A4B decodes 17% slower on the GPU because the drafter pushes the total past the dedicated budget into shared memory. On the CPU, the same drafter makes decode 29% faster.
5. **A cold swap of a large model is mostly disk read.** A 13.35 GB Devstral load from a cold page cache took about 41 s, about 0.32 GB/s through mmap page faults (inferred). A warm swap of the same model took 12.2 s. `--no-mmap` was not tried.
6. **KV snapshots save the prefill and nothing else.** A restore takes 0.04 to 0.08 s. The 7B saves about 0.4 s and the A3B saves about 4.5 s, which matches each model's prefill time for the 1,718-token prompt. The `local_kv.rs` path itself was not exercised.

## Constants against the measurements

None of these constants change in this PR.

| Constant | Measured | Verdict |
|---|---|---|
| Performance floor 12 tok/s | As shipped (CPU only), the 7B decodes 10.5–11.1 tok/s and Devstral 3.8. Only the A3B (23.0) and Gemma A4B (17.8) clear 12. On GPU, Seed-36B (5.55) and any co-loaded router pair (Devstral 6.0–6.3) fall under. | **Contradicted** for the as-shipped state: an 8B model does not reach the floor on the test PC today. |
| SLOW_TOK_S 5.0 | CPU: Devstral 3.83 and Seed 2.50 are below 5.0. GPU: Seed-36B 5.55 is 11% above; co-loaded Devstral 6.0–6.3. | Not contradicted. Borderline on GPU for models larger than the card. |
| Swap cooldown 120 s | Worst swap to first token: 54.8 s (cold A3B, GPU). Warm: 3.9–18 s. | Not contradicted. It is 2.2× the worst case and 7–30× a warm swap. |
| Grace seconds (`GRACE_*_SECS` in `light_start.rs`) | Not measured. They time the user's replies, not the engine. | Not tested. |
| Engine build in `runtime_engine.json` | The measurement plan cited b12977. `beta` @ `bbc81aea9` pins b13368, with b12977 kept for Intel Macs only. The test PC runs b12963 from an older install. | The planned b12977 is out of date. The installed engine on the test PC is older than the pin, so the measurements describe the shipped app, not `beta`. |

## Not measured

| Item | Reason |
|---|---|
| Vulkan against ROCm (item 2) | The installed bundle ships no Vulkan backend. The official b12963 Vulkan zip exists, but it is outside "installed app only". |
| Backend that `choose_backend` picks (item 2) | The run did not read code on the test PC. On `beta`, `BACKEND_ORDER` puts `Rocm` before `Vulkan`, and the only production caller passes `&\|_\| true` as `bench_ok` (see `local-tuning-2026-12-04.md`). |
| Qwen3.6-35B-A3B IQ3_S against Q4_K_M, and its quality check (item 4) | The model is not on disk in any quant, and no IQ3_S build of any A3B model is on disk. |
| Hybrid KV planned against actual VRAM for the Qwen3.6 row (item 5) | Same model is missing. Dense and MoE stand-ins are in the item 5 rows. |
| KV rung top-p agreement against q8/q8 | Not run in this pass. |
| Gemma 4 31B baseline (item 5) | Not on disk. `local_tune.json` still names a 31B GGUF of 18,687,062,272 bytes that is absent. Gemma 4 26B-A4B is the nearest baseline. |
| The Nyx planner's own VRAM figure (item 5) | It needs the app's code or UI. The rows compare llama.cpp's fit plan with the driver's numbers. |
| Thermal cause of the 18% decode drop (item 6) | The drop did not reproduce in the second run. Reading GPU temperature or clocks needs tools that were not installed. Every governor reason seen was memory, game, or battery, never thermal. |
| `local_kv.rs` snapshot path (item 1) | The run used `llama-server`'s `/slots` save and restore directly. |

## Follow-up fixes the findings point to

These are not built here. Each needs its own change.

- Key `tune_key` and the bench cache on the backend that loaded, and drop or relabel the CPU-measured `RX 9070 XT` entries already stored.
- On Windows, size `--fit` from the per-process dedicated limit and the memory other apps hold, not from HIP's free figure.
- In router mode, plan the second model against what the first one holds, or refuse the co-load.
- Gate MTP on the GPU on dedicated headroom, so the drafter never lands in shared memory.
- Re-check the Performance floor of 12 tok/s against CPU-only machines once the engine fix reaches installed apps.
- Re-run items 2, 4, and 5 on `beta`'s b13368 Vulkan build with Qwen3.6-35B-A3B and Gemma 4 31B on disk.
