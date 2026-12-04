# Local-model auto-tuning audit (2026-12-04)

Base: `beta` @ `864ded5fd`. Phase 1: audit and measure only, no tuning code changed. The only code in this PR is the read-only example `crates/nyx-agent/examples/tuning_matrix.rs`, which prints the planner's choices so later PRs can show before and after as literal values.

Decision on record: no custom GPU kernels. Speed comes from the engine's own kernels (`llama-server`, pinned at b12963 in `crates/nyx-core/data/runtime_engine.json`) and from the app picking the right launch for each machine.

## 1. What each tuning module already does

| Module | What it does today |
|---|---|
| `nyx_core::local_profile` (`LocalProfile`, `Backend`, `choose_backend`) | Reads GPUs, VRAM, RAM, CPU cores (P/E split on Intel Linux and Apple), SIMD, power, thermals, disk kind. `choose_backend(p, available, bench_ok)` walks `BACKEND_ORDER` (Cuda, Rocm, Metal, Vulkan, Sycl, Cpu), takes the first one the engine ships that runs on every target GPU and passes `bench_ok`. The only production caller (`backend_for`, `local_autoconfig.rs`) passes `&\|_\| true`, so the speed gate is unwired. |
| `nyx_core::runtime_download` (`selected_manifest_for`, `faster_engine_for`) | Picks the engine archive once from GPU vendor and driver: CUDA when the NVIDIA driver is new enough, ROCm for a discrete RDNA1+ card on Windows, else Vulkan; Metal on Apple Silicon. |
| `local_autoconfig` | The planner. From profile, GGUF header, governor state and overrides it sizes GPU layers (`-ngl`), MoE expert offload (`--fit`, `--n-cpu-moe`), context (`CTX_STEPS` 131072 down to 4096, capped 32k Normal / 64k coding / 8k Throttle / 8k CPU / 16k partial offload), KV type (q8 first, q4 when it reaches a longer context), threads, slots, mlock. Launch failures back off through `after_oom`, and a GPU crash is retried once on the CPU (`retry_on_cpu`, saved as `Tuned{cpu_only}` in `autotune.json`). |
| `local_perf` | One-shot fallback defaults before the hardware read: threads by RAM, ctx 4096 / 8192 / 16384 by RAM, idle unload. |
| `local_flags` | Reads `llama-server --help` once per binary, passes only flags the build knows, picks run flags (`--cache-reuse 256`, `--cache-ram`, slots, poll, prio). |
| `local_tune` | Online bandit per device x model x mode over slot count and `--ubatch-size` (512 vs 256). Canary over 6 replies, promote at +5%, ban if under 512 MB VRAM is left. Does not read the bench cache. |
| `local_gov` + `local_sampler` | Governor level (RampUp, Normal, Throttle, Unload) applied to the sidecar only; crash-loop breaker (3 failures in 10 min). |
| `local_bench` + `local_picker::BenchCache` | First-load bench after a successful load: one warm-up, one ~1k-token prompt, reads llama-server `timings` (decode and prefill tok/s). Runs on a background thread, cached in `bench_cache_v2.json` under `{machine}::{model}::b{engine build}`. Feeds picker badges (Fast / OK / Slow / Too slow / Won't fit), the default pick, and the opt-in "switch when too slow" toggle. |
| `local_spec` + `nyx_core::local_draft` | Draft pairing (the model's own MTP heads, catalog drafter, or a same-tokenizer GGUF). `decide()` gate: engine support, tokenizer, stored verdict, room. `run_bench` times a reply with and without the drafter; keep needs acceptance >= 0.40 and gain >= 1.10. Live check over 20 replies. Auto bench only when idle on wall power. |
| `local_kv`, `local_warm`, `local_prewarm` | KV snapshots across reloads, page-cache warm-up before a load, one-token GPU warm-up reply. |
| `local_swap`, `local_scale`, `local_task`, `local_ladder` | Silent routing between downloaded models: step up for hard turns when the machine is free, step down for games, low battery and low memory, per-task specialists with Dynamic on (default), a Light/Standard ladder on local-only routes. |
| `local_picker::rate` | Badges from measured decode: under 2 tok/s Too slow, under 5 Slow, Fast above 30 (GPU), 20 (unified), 8 (CPU). Catalog estimate when nothing is measured. |

## 2. Solid vs missing, mapped to the card's gaps

| Gap | Verdict | Evidence |
|---|---|---|
| 1. Backend fallback | Partly solid. A GPU crash falls back to the CPU and the record persists. Missing: fallback to the next-best GPU backend, comparing speed between backends (`bench_ok` is always true), and moving an installed engine to a better variant (`start_engine` returns early when any `llama-server` exists). A cpu-only record has no engine build in its key. |
| 2. Bench and re-tune | Weak. The bench is non-blocking and fast, but the cache key has no driver, backend variant or OS, a cached key is never re-measured, the read side ignores the machine scope (`BenchCache::entry`), and nothing in `local_autoconfig`, `local_perf`, `local_flags` or `local_tune` reads the bench. |
| 3. Speculative decoding | Weak. Drafting is on from the first launch until a verdict says otherwise (`NeedsTest` still drafts), the bench is one 128-token temperature-0 sample, verdicts are keyed by device and files only (not engine build, CPU or RAM), and nothing skips drafting on CPU-only or low-RAM machines. |
| 4. KV quant, context caps, safe flags | Mixed. KV quant, ctx caps by budget, mlock guard, prompt cache and slot snapshots are solid. Weak: the last resort `unwrap_or((4_096, Q4))` launches even when nothing fits (a 7 GB model on an 8 GB laptop is launched), no `--no-mmap` or swap guard, `--flash-attn on` is not gated on engine support, `-b` is never set, and Windows/ARM hybrid CPUs report no E-cores. |
| 4b. Threads | **Weak, biggest measured gap.** Normal uses `p_cores / 2` for every placement, so a CPU-only 2-core laptop runs 1 thread and a 4-core desktop runs 2. See the measurement below. |
| 5. Easy vs hard routing | Hard turns step up (solid). Easy turns stay on the Settings pick unless the machine is saving power, gaming or low on battery (weak). The first hard turn after a quiet period runs on the smaller model; the bigger one loads for later turns. No test covers `QUIET_SECS` or `promote_later`. |
| 6. Low-end machines | Smaller defaults by RAM and VRAM tier and picker badges are solid. Missing: any plain-language slow hint in chat (the slow reasons exist only in the picker rows). Cloud fallback is never triggered by slowness, which is the right default. |

## 3. Measurements before any change

### 3a. Real run: CPU-only, engine b12963

`llama-bench` from the app's pinned engine build (`llama-b12963-bin-ubuntu-x64`, CPU backend `sapphirerapids`), model Qwen2.5-1.5B-Instruct Q4_K_M (1.04 GiB), `-ngl 0`, 3 repeats. Machine: a shared 4-vCPU x86-64 Linux VM with 15 GB RAM, no GPU. Numbers are relative, not absolute: a shared VM is noisier than a laptop.

| threads | prefill pp512 (tok/s) | decode tg64 (tok/s) |
|---:|---:|---:|
| 1 | 105.5 +- 0.5 | 7.5 +- 0.3 |
| 2 | 215.5 +- 6.1 | 14.4 +- 0.7 |
| 3 | 308.0 +- 9.2 | 19.1 +- 2.0 |
| 4 | 365.1 +- 13.7 | 24.5 +- 0.9 |

The planner today would launch this machine with 2 threads in Normal (`p_cores / 2`), so it leaves 1.7x decode and 1.7x prefill on the table. A 2-core 2016 laptop gets 1 thread.

### 3b. Fixture run: what the planner picks

`cargo run -p nyx-agent --example tuning_matrix -- --out matrix.md` (pure planner, governor Normal, every backend available to the engine). This is configuration, not speed; it is the "before" for gaps that change a launch.

| machine | model | backend | placement | ngl | ctx | kv | threads | threads-batch | slots | mlock |
|---|---|---|---|---|---|---|---|---|---|---|
| cpu-only 2016 laptop (2C/4T, 8 GB) | 2B-shaped dense, 3 GB file | Cpu | Cpu | 0/27 | 4096 | Q4 | 1 | - | 1 | false |
| cpu-only 2016 laptop (2C/4T, 8 GB) | 12B-shaped dense, 7 GB file | Cpu | Cpu | 0/49 | 4096 | Q4 | 1 | - | 1 | false |
| cpu-only 2016 laptop (2C/4T, 8 GB) | 26B-A4B-shaped MoE, 16 GB file | Cpu | Cpu | 0/31 | 4096 | Q4 | 1 | - | 1 | false |
| cpu-only desktop (4C/4T, 16 GB) | 2B-shaped dense, 3 GB file | Cpu | Cpu | 0/27 | 8192 | Q8 | 2 | - | 1 | true |
| cpu-only desktop (4C/4T, 16 GB) | 12B-shaped dense, 7 GB file | Cpu | Cpu | 0/49 | 8192 | Q4 | 2 | - | 1 | false |
| cpu-only desktop (4C/4T, 16 GB) | 26B-A4B-shaped MoE, 16 GB file | Cpu | Cpu | 0/31 | 4096 | Q4 | 2 | - | 1 | false |
| integrated GPU laptop (8C/16T, 16 GB) | 2B-shaped dense, 3 GB file | Vulkan | Gpu | 27/27 | 8192 | Q8 | 4 | - | 1 | true |
| integrated GPU laptop (8C/16T, 16 GB) | 12B-shaped dense, 7 GB file | Vulkan | Split | 20/49 | 4096 | Q4 | 4 | - | 1 | false |
| integrated GPU laptop (8C/16T, 16 GB) | 26B-A4B-shaped MoE, 16 GB file | Vulkan | Split | 31/31 | 4096 | Q4 | 4 | - | 1 | false |
| NVIDIA RTX 4070 laptop (12 GB, 32 GB RAM) | 2B-shaped dense, 3 GB file | Cuda | Gpu | 27/27 | 32768 | Q8 | 4 | - | 2 | true |
| NVIDIA RTX 4070 laptop (12 GB, 32 GB RAM) | 12B-shaped dense, 7 GB file | Cuda | Gpu | 49/49 | 8192 | Q8 | 4 | - | 1 | true |
| NVIDIA RTX 4070 laptop (12 GB, 32 GB RAM) | 26B-A4B-shaped MoE, 16 GB file | Cuda | Split | 31/31 | 16384 | Q8 | 4 | - | 2 | false |
| AMD RX 7800 XT desktop (16 GB, 32 GB RAM) | 2B-shaped dense, 3 GB file | Rocm | Gpu | 27/27 | 32768 | Q8 | 6 | - | 2 | true |
| AMD RX 7800 XT desktop (16 GB, 32 GB RAM) | 12B-shaped dense, 7 GB file | Rocm | Gpu | 49/49 | 16384 | Q8 | 6 | - | 2 | true |
| AMD RX 7800 XT desktop (16 GB, 32 GB RAM) | 26B-A4B-shaped MoE, 16 GB file | Rocm | Split | 31/31 | 16384 | Q8 | 6 | - | 2 | false |
| Apple M2 (16 GB unified) | 2B-shaped dense, 3 GB file | Metal | Gpu | 27/27 | 32768 | Q8 | 2 | - | 2 | true |
| Apple M2 (16 GB unified) | 12B-shaped dense, 7 GB file | Metal | Gpu | 49/49 | 8192 | Q4 | 2 | - | 1 | false |
| Apple M2 (16 GB unified) | 26B-A4B-shaped MoE, 16 GB file | Metal | Split | 31/31 | 4096 | Q4 | 2 | - | 1 | false |

Things the table shows: the 2016 laptop and the CPU-only desktop run half their cores; the 8 GB laptop is handed a 7 GB and a 16 GB model at ctx 4096 / q4 with no refusal (the picker would not offer them, but an override or a stale pick still launches); the 16 GB RTX 4070 laptop plans a 16 GB MoE in `Split` at 16k, which is the intended expert-offload path.

### 3c. Not measured

- **Tokens/sec for integrated GPU, NVIDIA, AMD and Apple targets.** This box has no GPU and no Mac, so the speed matrix for those rows is not measured here. They need a documented run on real hardware; each row above gives the config to compare. Prefill and decode for those targets stay "not verified" until someone runs `llama-bench` or the in-app first-load bench there.
- **The in-app first-load bench end to end** (needs a running sidecar). Its logic is covered by the existing fake-server tests in `local_bench.rs`.

## 4. After: what changed (all merged into `beta`)

| Gap | PR | What changed |
|---|---|---|
| Bench cache read scope | #2663 | The read side takes the machine scope, so a cached entry from another machine is never returned. |
| Backend fallback | #2665 | `bench_ok` is wired in `backend_for`: a backend that failed to launch or ran slower than the next one is skipped and the record persists. |
| Refuse a launch that cannot fit | #2666 | `too_big_for_machine` refuses before the planner's 4096 / q4 last resort and the chat says why (`no_fit_message`). The planner itself is unchanged, so the matrix below still lists those rows. |
| Drafting gate | #2671 | `Decision::Held`: CPU-only and low-RAM machines (under `LOW_RAM_MB`, 8 GB) launch alone until a verdict says keep. The engine build is part of the verdict key. The unattended speed test still forces the pair so it can time it. |
| CPU-plan threads | #2674 | `LaunchArgs.cpu_threads` carries the CPU plan's count. The CPU retry after a GPU crash and Gaming mode use it, not the GPU plan's `p_cores / 2`. |
| Slow hint in chat | this PR | After a reply that decodes under `SLOW_TOK_S` (5 tok/s, the picker's Slow line) the badge carries one plain warning, once per loaded model. No card and no setting. |
| Easy prompts to a small model | router card (#2668, #2669, #2670) | `light_start` classifies each ask and starts the light tier for casual and quick questions, with swap-back and a time-capped triage. Nothing more is added here. |

Thread counts in the matrix changed from the 3b table: the 2C/4T laptop went from 1 to 2 and the 4C/4T desktop from 2 to 4 (the measured 1.7x decode gain in 3a), and nothing else moved. This is the planner's configuration only. Tokens per second after the change are not re-measured on other hardware (see 3c).

### Matrix after (same command as 3b)

| machine | model | backend | placement | ngl | ctx | kv | threads | threads-batch | slots | mlock |
|---|---|---|---|---|---|---|---|---|---|---|
| cpu-only 2016 laptop (2C/4T, 8 GB) | 2B-shaped dense, 3 GB file | Cpu | Cpu | 0/27 | 4096 | Q4 | 2 | - | 1 | false |
| cpu-only 2016 laptop (2C/4T, 8 GB) | 12B-shaped dense, 7 GB file | Cpu | Cpu | 0/49 | 4096 | Q4 | 2 | - | 1 | false |
| cpu-only 2016 laptop (2C/4T, 8 GB) | 26B-A4B-shaped MoE, 16 GB file | Cpu | Cpu | 0/31 | 4096 | Q4 | 2 | - | 1 | false |
| cpu-only desktop (4C/4T, 16 GB) | 2B-shaped dense, 3 GB file | Cpu | Cpu | 0/27 | 8192 | Q8 | 4 | - | 1 | true |
| cpu-only desktop (4C/4T, 16 GB) | 12B-shaped dense, 7 GB file | Cpu | Cpu | 0/49 | 8192 | Q4 | 4 | - | 1 | false |
| cpu-only desktop (4C/4T, 16 GB) | 26B-A4B-shaped MoE, 16 GB file | Cpu | Cpu | 0/31 | 4096 | Q4 | 4 | - | 1 | false |
| integrated GPU laptop (8C/16T, 16 GB) | 2B-shaped dense, 3 GB file | Vulkan | Gpu | 27/27 | 8192 | Q8 | 4 | - | 1 | true |
| integrated GPU laptop (8C/16T, 16 GB) | 12B-shaped dense, 7 GB file | Vulkan | Split | 20/49 | 4096 | Q4 | 4 | - | 1 | false |
| integrated GPU laptop (8C/16T, 16 GB) | 26B-A4B-shaped MoE, 16 GB file | Vulkan | Split | 31/31 | 4096 | Q4 | 4 | - | 1 | false |
| NVIDIA RTX 4070 laptop (12 GB, 32 GB RAM) | 2B-shaped dense, 3 GB file | Cuda | Gpu | 27/27 | 32768 | Q8 | 4 | - | 2 | true |
| NVIDIA RTX 4070 laptop (12 GB, 32 GB RAM) | 12B-shaped dense, 7 GB file | Cuda | Gpu | 49/49 | 8192 | Q8 | 4 | - | 1 | true |
| NVIDIA RTX 4070 laptop (12 GB, 32 GB RAM) | 26B-A4B-shaped MoE, 16 GB file | Cuda | Split | 31/31 | 16384 | Q8 | 4 | - | 2 | false |
| AMD RX 7800 XT desktop (16 GB, 32 GB RAM) | 2B-shaped dense, 3 GB file | Rocm | Gpu | 27/27 | 32768 | Q8 | 6 | - | 2 | true |
| AMD RX 7800 XT desktop (16 GB, 32 GB RAM) | 12B-shaped dense, 7 GB file | Rocm | Gpu | 49/49 | 16384 | Q8 | 6 | - | 2 | true |
| AMD RX 7800 XT desktop (16 GB, 32 GB RAM) | 26B-A4B-shaped MoE, 16 GB file | Rocm | Split | 31/31 | 16384 | Q8 | 6 | - | 2 | false |
| Apple M2 (16 GB unified) | 2B-shaped dense, 3 GB file | Metal | Gpu | 27/27 | 32768 | Q8 | 2 | - | 2 | true |
| Apple M2 (16 GB unified) | 12B-shaped dense, 7 GB file | Metal | Gpu | 49/49 | 8192 | Q4 | 2 | - | 1 | false |
| Apple M2 (16 GB unified) | 26B-A4B-shaped MoE, 16 GB file | Metal | Split | 31/31 | 4096 | Q4 | 2 | - | 1 | false |

## 5. Order of work (done)

1. This note and the example (no tuning change).
2. CPU thread count for CPU-bound launches.
3. Bench cache key and read scope.
4. Refuse, backend fallback and wired `bench_ok`, drafting gate, CPU-plan threads, easy-prompt routing and the slow hint, as listed in section 4.

Each PR re-ran the affected suites and added literal-value tests next to the existing S4/S5 and autoconfig suites.
