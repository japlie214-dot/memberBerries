# EmbeddingGemma 2 (ONNX q4) on this machine

12 physical cores, 15897 MiB RAM, AVX-512 false, AVX2+FMA true; tier CpuLite; MEMB_EMBED_THREADS=6 (default for this machine)

## Load and memory

- first embedding (loads the model, ONNX session, tokenizer): 2754 ms; vector width 768
- process private memory: 5 MiB before, 165 MiB with the model loaded

## Latency per text (sequential, release build)

| text | approx tokens | n | p50 ms | p95 ms | max ms |
|---|---|---|---|---|---|
| query, short | 10 | 40 | 42 | 48 | 51 |
| query, 100 words | 130 | 20 | 160 | 184 | 221 |
| query, 600 words (cut to 512 tokens) | 780 | 10 | 774 | 895 | 895 |
| document, one line | 18 | 40 | 53 | 57 | 62 |
| document, paragraph | 117 | 20 | 158 | 165 | 167 |
| document, page | 520 | 10 | 717 | 753 | 753 |
| document, long (1,500 words) | 1950 | 5 | 3375 | 3460 | 3460 |

- memory after the latency runs: 691 MiB

## Retrieval quality (30 notes, 30 paraphrased questions, one right note each)

| method | recall@1 | recall@3 | recall@5 | MRR@10 |
|---|---|---|---|---|
| lexical only (today's default) | 0.27 | 0.40 | 0.43 | 0.35 |
| vectors, 768-wide, f32 (reference) | 0.80 | 1.00 | 1.00 | 0.89 |
| vectors, 512-wide, f32 | 0.80 | 0.97 | 1.00 | 0.89 |
| vectors, 256-wide, f32 | 0.77 | 0.93 | 0.97 | 0.85 |
| vectors, 256-wide, i8 (what memb stores) | 0.77 | 0.97 | 0.97 | 0.85 |
| vectors, 128-wide, i8 | 0.63 | 0.87 | 0.90 | 0.74 |
| hybrid search as shipped (256-wide i8 + lexical, RRF) | 0.80 | 0.97 | 0.97 | 0.87 |

## End-to-end search through memb (30-note store)

- first search, building the hot set (30 documents embedded): 5165 ms
- warm search (query embedded, hot set in memory): p50 122 ms, p95 163 ms
- lexical search alone: p50 20.3 ms

## Scale: 500 notes

- hot set rebuild after adding 470 notes (all new, so 470 embeddings, about 30 words each): 55.6 s, 118 ms per document
- hot set size: 130 KiB (268 bytes per note at 256 dims)
- warm search at 500 notes: p50 128 ms, p95 155 ms
- process private memory now: 856 MiB
- trim (memory governor / idle unload): dropped 1 model(s) in 93 ms; memory after: 692 MiB
