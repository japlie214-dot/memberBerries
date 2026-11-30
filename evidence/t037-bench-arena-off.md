# EmbeddingGemma 2 (ONNX q4) on this machine

12 physical cores, 15897 MiB RAM, AVX-512 false, AVX2+FMA true; tier CpuLite; MEMB_EMBED_THREADS=6 (default for this machine)

## Load and memory

- first embedding (loads the model, ONNX session, tokenizer): 2502 ms; vector width 768
- process private memory: 5 MiB before, 162 MiB with the model loaded

## Latency per text (sequential, release build)

| text | approx tokens | n | p50 ms | p95 ms | max ms |
|---|---|---|---|---|---|
| query, short | 10 | 40 | 75 | 90 | 97 |
| query, 100 words | 130 | 20 | 273 | 295 | 298 |
| query, 600 words (cut to 512 tokens) | 780 | 10 | 1267 | 1335 | 1335 |
| document, one line | 18 | 40 | 74 | 87 | 88 |
| document, paragraph | 117 | 20 | 221 | 242 | 250 |
| document, page | 520 | 10 | 997 | 1028 | 1028 |
| document, long (1,500 words) | 1950 | 5 | 4839 | 5024 | 5024 |

- memory after the latency runs: 167 MiB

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

- first search, building the hot set (30 documents embedded): 5244 ms
- warm search (query embedded, hot set in memory): p50 131 ms, p95 162 ms
- lexical search alone: p50 22.4 ms

## Scale: 500 notes

- hot set rebuild after adding 470 notes (all new, so 470 embeddings, about 30 words each): 63.8 s, 136 ms per document
- hot set size: 130 KiB (268 bytes per note at 256 dims)
- warm search at 500 notes: p50 131 ms, p95 164 ms
- process private memory now: 318 MiB
- trim (memory governor / idle unload): dropped 1 model(s) in 89 ms; memory after: 174 MiB
