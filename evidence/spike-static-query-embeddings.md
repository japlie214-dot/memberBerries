# T052 spike: static distilled query embeddings (2026-12-01)

Question: could a static word-vector table (Model2Vec / Tokenlearn style, as in googlechrome/modern-web-guidance) replace query-time ONNX
inference for memb's hook and search path? Documents would keep the full EmbeddingGemma 2 vectors (asymmetric search).

Verdict: **No-go as a replacement now.** With the training data we can build today the table loses most of the retrieval quality, and the
latency it would save is small. Nothing in the shipped crates changed; no version change. Prototype and data are in `C:\tmp\t052`
(outside the repo, throwaway).

## T1 checkpoint

Claim: a static table distilled from our own model and fitted on the data we have recovers little of the full model's ranking quality
(about 83 percent of its hit@1 on a small flat corpus, 0.633 against 0.767, but about a third on the harder graph corpus, 0.150 against 0.483; the plain word-vector mean recovers about 43 and 14 percent), so the idea is not worth building yet.

| measurement | value | where |
|---|---|---|
| Full model, hit@1 / MRR, corpus A (30 notes, 30 questions) | 0.767 / 0.852 | `report.json` `full_A` |
| Best static table (M2bx), hit@1 / MRR, corpus A | 0.633 / 0.754 (int8: 0.600 / 0.736) | `report.json` |
| Full model, hit@1 / MRR, corpus B (138 notes, 120 gold + 15 off-topic questions) | 0.483 / 0.587 | `report.json` `full_B` |
| Best static table (M2bx), hit@1 / MRR, corpus B | 0.150 / 0.265 | `report.json` |
| Plain mean of word vectors (M0), hit@1, A / B | 0.333 / 0.067 | `report.json` |
| Top-1 agreement with the full model's top-1, M2bx, A / B | 0.667 / 0.222 | `report.json` |

Numbers are dense-only retrieval (cosine against the full-model document vectors). Reproduce with
`python C:\tmp\t052\build_tables.py` (about 13 minutes) then `python C:\tmp\t052\eval_static.py`.

## S1: what the reference project actually does (real source read)

Source files read from googlechrome/modern-web-guidance-src `main`: `src/rag/README.md`, `search.ts`, `bm25.ts`, `static-embedder.ts`,
`quantize.ts`, `train-query-words.ts` (header and constants). Confirmed:

- **Mechanism.** A word table (29,165 words x 256 dims, symmetric per-row int8, per-word weight folded with the row scale). A query
  vector is the weighted sum of its words' rows, L2-normalised, in plain JS (`accumulateNormalizedVector`). The README states about 30 us.
- **Not just averaging teacher word vectors.** `train-query-words.ts` fits the rows and per-word weights with 12 epochs of Adagrad on a
  cosine loss against whole-query teacher embeddings (`gemini-embedding-001`, `RETRIEVAL_QUERY`, 768 to 256 dims by truncation),
  L2-regularised towards the initial word vectors (`MU = 0.05`), plus corpus IDF weights. The committed table was fitted on **32,915
  queries**: 2,999 synthetic and **29,916 real historical CLI search queries** from telemetry. The README calls this asymmetric on purpose:
  averaging whole documents collapses them into a narrow cone, so documents stay full-model vectors computed at build time.
- **Fusion.** Reciprocal rank fusion with `k = 60` over (dense ranking by best chunk per guide) and (BM25 ranking by max-pooled chunk
  score); BM25 `b = 0.75`, IDF `log(1 + (n - df + 0.5)/(df + 0.5))`. Score is `sum 1/(k + rank)`.
- **The "rescue versus gate" question is settled by the code, and the README is looser than the code.** In `searchUseCases`: if the
  top dense cosine is below 0.30 **and** BM25 has no hits, return `[]`. If the top dense cosine is below 0.30 **but** BM25 has hits, the
  dense ranking passed to fusion is replaced by an empty list (`topDenseSim < minSimilarity ? [] : dense...`), so only BM25 results
  surface. The README sentence that sub-floor dense candidates are "retained as rescues" is not what the code does; what is retained are
  lexical matches. The floor is a query-level gate, not a per-guide filter.

## S2: prototype and results

Setup (all outside the repo): Python 3.13, `onnxruntime` 1.32 and `tokenizers` 0.23 installed with `pip --no-deps --target
C:\tmp\t052\pylib` (the globally installed onnxruntime 1.20.1 cannot load the 4-bit model: `GatherBlockQuantized` attribute `bits`;
nothing was installed globally). Full model: the installed EmbeddingGemma 2 q4 ONNX, same prefixes as memb (`task: search result | query: `
and `title: ... | text: ...`), first 256 dimensions renormalised. Batch and single-text outputs agree (cosine >= 0.9999999).

Data: the two labelled bench corpora behind `fusion_bench` (`crates/memb/tests/data/corpus_a.rs`, `retrieval_corpus_b.json`).
Vocabulary: 20,401 words = 1,833 project words (wiki, evidence, CHANGELOG, README, count >= 2) plus the first 20,000 whole-word pieces of the Gemma
tokenizer vocabulary (53,823 available). Each word was embedded as a query by the full model. Training queries: 2,366 sentences and headings
from the project text (the bench questions are excluded), plus 336 note titles and descriptions from the bench notes for the "extended"
variants. The bench questions were never used for fitting.

| variant | A hit@1 | A MRR | B hit@1 | B MRR | B top-1 agreement |
|---|---|---|---|---|---|
| full model | 0.767 | 0.852 | 0.483 | 0.587 | 1.000 |
| M0 plain mean of word vectors | 0.333 | 0.513 | 0.067 | 0.190 | 0.133 |
| M1 IDF-weighted mean | 0.333 | 0.515 | 0.058 | 0.188 | 0.126 |
| M2a fitted on project sentences | 0.567 | 0.695 | 0.125 | 0.254 | 0.207 |
| M2bx fitted on sentences + note texts, vocabulary extended with the notes' words | 0.633 | 0.754 | 0.150 | 0.265 | 0.222 |
| M2bx int8 (per-row scale; minimum row cosine to f32 0.9998) | 0.600 | 0.736 | 0.150 | 0.265 | 0.215 |

- **Fitting helps a lot but not enough.** Fitting lifted the mean-vector baseline on A from 0.333 to 0.633 hit@1, on B from 0.067 to 0.150. The
  training cosine against the teacher reached 0.961 (12 epochs, 4 to 6 s of CPU), but that is on training sentences, not on the paraphrased
  questions.
- **Off-topic rejection is lost.** On corpus B the 15 off-topic questions have mean top-1 cosine 0.61 with the full model (gold 0.75), a gap a
  floor can use. With the static tables it is 0.74 (gold 0.78 to 0.79): no usable floor. That would hurt the "inject nothing when nothing
  matches" behaviour.
- **Vocabulary coverage is not the problem.** The share of query words missing from the table was 2.4% on A and 6.5 to 7.3% on B; the extension
  with note words helped only slightly.
- **Latency and size** (Python/numpy, indicative only): static embedding 15 to 23 us per query across runs (`report.json` has 15.4 us; the reference reports about 30 us); full model
  67 ms median per warm single query via onnxruntime in Python (the Rust service will differ). Table: 20,617 rows, 21.1 MB as f32, 5.4 MB as
  int8 plus per-row scales, 0.22 MB of words JSON, against 197 MB for the model files. Build cost on this machine: 465 s to embed 20.4k words,
  278 s for the training sentences (Python, batched, 6 threads), then 4 to 6 s per fit.

## Fusion check (weak evidence)

A simple Python BM25 (no stemming, equal-weight RRF at k = 60) with the dense ranking, hit@1 on A / B: full + BM25 0.533 / 0.167; M2a + BM25
0.500 / 0.108; M2bx + BM25 0.567 / 0.117; BM25 alone 0.333 / 0.025. This naive fusion is worse than the full model alone (0.767 / 0.483), which is
why memb's real fusion has a tuned lexical weight and floors (`fusion_bench`, T039). The comparison therefore shows only that static + BM25 lands near
full + BM25 on A and behind it on B; it does not test memb's real fusion.

## What this does not show

- Only 30 and 120 gold questions; the corpora are synthetic, and corpus B's questions are deliberately paraphrased (low word overlap), the case
  where a word-bag is weakest. Differences of a few questions are noise at this size.
- The reference project fitted on 29,916 real user queries from telemetry. We have no such set. A table fitted on real prompts from memb's own
  hooks (the user's own queries, locally) could do better; the prototype did not and cannot test that without collecting them.
- Tokenisation was a simple lowercase regex with a stopword list and no stemming; memb's lexical tokenizer was not reused.
- Rust speed of the static path was not measured, and Python numbers were not compared with Rust service numbers.
- Memory of the loaded table was not measured.
- Documents were embedded in the same way as in the benches (title and text), not the whole chunking pipeline of a live store.

## Where the saving would be, and why it is small

`evidence/t040-hook-latency.md`: a hook never loads the model; it asks the shared service with a 2 s deadline and answers lexically when the
service is not ready. The measured hook times were 0.23 s (no service), 2.25 s (service up, model still loading), 0.37 s and 0.39 s (model loaded).
A static table would only help the first two: it could give a dense query vector without waiting for the model (the 2.25 s case might drop towards
the warm 0.37 s; not measured). Warm hooks would not change, because their time is process start and IPC, not the 67 ms query embedding. The gain is a one-off wait
per service start, not a steady-state cost.

## Recommendation: no-go now; what would change it

No-go on replacing the query path with a static table, for three reasons: quality (hit@1 0.15 against 0.48 on the harder corpus, no off-topic
floor), no real-query training set, and a small latency benefit because the shared service already took the model off the hook path.

Revisit if both hold: (1) the 2 s cold-start wait is shown to matter to the user in daily use, and (2) at least a few thousand real queries from
memb's own hooks can be collected locally (with the user's consent, kept on disk, never sent anywhere) to fit the table. Follow-up scope in that
case: a collection switch in the hook (opt-in), a fit script, a Rust loader, and a `fusion_bench` comparison with the real lexical weights.

Cheaper ideas from the same research that do not need a model change: compare the reference's RRF `k = 60` and 0.30 query-level gate against
`fusion_bench`'s current parameters, and spill oversized recall output to a file above a byte threshold (the reference does this at 9.5 KB).
