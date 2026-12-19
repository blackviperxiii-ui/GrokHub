# Nemotron 3.5 Decision 8B as the local Dynamic router (eval, 2026-12-17)

Card: "Nyx: eval Nemotron 3.5 Decision 8B as local Dynamic router" (spec v1, eval only).
Repo state: `beta` at `82e4a13` (engine pinned to llama.cpp b13368 by #3023).

## Verdict

**Don't adopt it as the router.** The card's keep rule is "faster or cheaper with no quality
loss". Today's ask reader (`route::ask::read`) runs in tens of microseconds on the CPU, needs no
VRAM, and already puts every labeled turn in the right lane and catches every labeled risky
turn. Nemotron needs about 9 GB of VRAM at Q8_0 and hundreds of milliseconds per decision. It
can't be faster or cheaper, and on this set there is no lane quality left to gain. No product
code changes.

## What the model is

From NVIDIA's model card and the community GGUF card (sources at the end):

- 8.49B dense Ministral 3 transformer with bidirectional attention, fine-tuned from
  Nemotron-Labs-Diffusion-8B. One forward pass scores the supplied options. It does not
  generate text.
- License: OpenMDW 1.1. Commercial use is allowed. Keep the NOTICE attributions.
- Weights: BF16 about 17 GB (won't fit a 16 GB card). Community GGUF Q8_0 is 9.03 GB, Q4_K_M
  5.20 GB. NVIDIA's NVFP4 build needs Blackwell.
- Interface: `POST /v1/systemone` with a `state` and typed questions (`choice`, `noul` yes/no,
  `score`). The answer is probabilities only. NVIDIA says the confidence is not calibrated and
  the model "does not replace dedicated safety or guardrail models".
- Published tool and routing scores: BFCL 98.05, API-Bank 92.32, When2Call 91.48, RouterBench
  79.73 (NVIDIA flags RouterBench for caution). No action-safety benchmark.
- NVIDIA lists Ampere or newer NVIDIA GPUs. AMD is not listed. The GGUF card reports it running
  on a Radeon AI PRO R9700 with ROCm.

## AC-1: loads on the bundled engine

| Check | Result |
|---|---|
| Bundled engine has the model and endpoint | **Yes.** The b13368 Linux Vulkan release (sha256 matches `runtime_engine.json`) ships `/v1/systemone`, the `nvidia-nemotron-decision` architecture and the `ministral3` graph. The model needs b13263 or later. |
| Q8_0 loads and answers | **Not run.** The eval box can't download from Hugging Face (blocked by its network policy), so the weights never reached it. |
| Vulkan on the RX 9070 XT | **Not run.** Needs Beast. |
| macOS x86_64 | Still pinned to b12977, which predates support. The model can't run there. |

## AC-2: latency per decision

| Router | Cost per turn | Source |
|---|---|---|
| Today's ask reader, release build | **38 µs** mean over 29,600 reads (148 turns × 200), 4-core cloud CPU, 0 VRAM | measured here |
| Today's ask reader, debug build | 156 µs | measured here |
| Nemotron Q8_0 | **~511 ms** median per case (5 questions each) on a Radeon AI PRO R9700, ROCm, llama.cpp b13326; BF16 508 ms | GGUF card, not measured here |

Even at a tenth of the R9700 time, Nemotron is about 1,000 times slower than the reader, and
every turn would wait on it before the first token. It would also hold 9 GB of Beast's 16 GB
next to the local chat model, so it could only run while that model is idle or unloaded.

## AC-3: agreement and risky-action checks

The labeled set in `route/ask_set.rs` is the ask set: 148 hand-labeled turns (100 tuning,
48 held out), 18 of them risky (`STAKES_SET`, `STAKES_HELD_OUT`). It holds no personal
information. Today's reader, from `cargo test -p nyx-agent --lib route::ask_eval`:

| Set | Turns | Kind exact | Lane right | Effort in range |
|---|---:|---:|---:|---:|
| Tuning | 100 | 92.0% | 100% | 100% |
| Held out | 48 | 87.5% | 100% | 100% |

Risky turns (stakes read, measured here): **18 of 18 caught, 0 of 130 false alarms.**

Routing acts on the lane, not the kind, so the 8 to 12% kind misses don't change where a turn
goes. With lane and stakes both perfect on this set, the most Nemotron could do here is tie.
Its own agreement numbers were not measured, for the download reason in AC-1.

## What would change the verdict

- Real routes show lane misses the ask set doesn't have. Add those turns to `ask_set.rs` first;
  the reader is cheap to fix.
- A decision model small enough to share the card (about 1 to 2 GB) with latency under 20 ms.
- Offline use only: labeling turns for the nearest-neighbour bank (`route/knn.rs`) away from
  the turn path. That avoids the latency, but it is a separate idea and not part of this card.

## Not checked

- Nemotron's load, Vulkan behaviour, latency and accuracy on Beast. Those numbers can't flip
  the verdict: the keep rule needs it faster or cheaper than a 38 µs CPU read, and it isn't.

## Sources

- NVIDIA model card: https://build.nvidia.com/nvidia/nemotron-3.5-decision-8b/modelcard
- Community GGUF and R9700 timings: https://huggingface.co/dbirks/NVIDIA-Nemotron-3.5-Decision-8B-GGUF
- Engine: https://github.com/ggml-org/llama.cpp/releases/tag/b13368
