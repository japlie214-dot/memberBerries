# T037: embedding model memory (2026-11-30, memb 0.17.0 + T037)

Ticket claim: 691 MiB stay held after the model is unloaded, and memory grows from 164 MiB to 689 MiB after long inputs.

## What the measurements say

Full local bench (`embeddinggemma_q4_speed_memory_and_retrieval_quality_on_this_machine`, before the fix, `t037-bench-before.md` numbers): 5 MiB before the model, 165 MiB loaded, **691 MiB after the latency runs** (queries and documents up to 1,500 words), 856 MiB after the 500-note rebuild, **692 MiB after `trim_caches`**.

Two separate things were mixed up in that claim:

1. **Growth is real and comes from the ONNX Runtime CPU memory arena.** The arena grows to the largest tensor set it has seen and never shrinks. Switching it off (and the memory-pattern cache, which only helps fixed shapes) keeps the process at 165 to 188 MiB after the same long inputs.
2. **"Unload does not return memory" was a benchmark artifact.** `trim_caches` unloads the models memb-rag holds; the bench's own `GemmaEmbedder` is a separate instance and stayed loaded. Unloading a model on its own returns nearly everything, with or without the arena (21 to 32 MiB left over the table below and an independent rerun by kb-qa).

## Interleaved A/B (`embedding_memory_cpu_arena_on_and_off`, 3 rounds, one process, release build)

| arena | round | short query p50 ms | paragraph p50 ms | page p50 ms | 2 long docs ms | MiB loaded | MiB after long inputs | MiB after unload |
|---|---|---|---|---|---|---|---|---|
| on | 1 | 58 | 205 | 982 | 12156 | 166 | 691 | 23 |
| off | 1 | 56 | 235 | 1127 | 11157 | 166 | 165 | 25 |
| on | 2 | 58 | 232 | 1070 | 10959 | 173 | 699 | 24 |
| off | 2 | 51 | 165 | 1121 | 11444 | 176 | 169 | 25 |
| on | 3 | 60 | 235 | 1112 | 10468 | 175 | 701 | 29 |
| off | 3 | 59 | 230 | 1040 | 10833 | 174 | 188 | 28 |

Medians, arena on against off: short query 58 against 56 ms, paragraph 232 against 230 ms, page 1,070 against 1,121 ms (+5%), two long documents 10,959 against 11,157 ms (+2%): within the 10% the ticket allows and within the run-to-run noise (the same bench has measured a short query at 42, 58 and 75 ms on different runs on this machine). Memory after long inputs: about 700 MiB against about 170 MiB.

A single full-bench run with the arena off (`t037-bench-arena-off.md` numbers) also showed 167 MiB after the latency runs and 174 MiB after trim, but its latencies were 40 to 80% slower; that run was not interleaved and the machine was noisy, which is why the A/B above was added.

## Change

`memb-embed` `gemma.rs`: the CPU execution provider is registered with the arena off and the memory pattern off; `MEMB_EMBED_CPU_ARENA=1` restores the old behaviour. Test `the_cpu_arena_is_off_unless_asked_for`.

## Governor thresholds

The 1,200 / 1,550 / 1,750 MiB thresholds still make sense: the in-process model now peaks at about 190 MiB with long inputs (it reached 700 to 860 MiB before), so the governor acts on real pressure (a large store, many notes in memory) and not on the model's arena.

## Limits

One machine (12 cores, 16 GB, AVX2), the 4-bit model, three rounds; the 1,500-word documents are the worst case (about 2,000 tokens). Disabling the arena makes ONNX Runtime allocate per run; at these speeds it did not show.

## T1 checkpoint (acceptance)

- Memory after long inputs: 165 to 188 MiB (arena off) against 691 to 701 MiB (arena on); after unloading the model 23 to 32 MiB against 21 to 29 MiB (two runs of three rounds each; kb-qa's rerun gave 165 / 170 / 181 against 691 / 697 / 701 MiB after long inputs and medians within 5%).
- Latency: medians within 5% on every row of the interleaved A/B.
- `cargo test --workspace --locked --offline`: see the ticket proof.
