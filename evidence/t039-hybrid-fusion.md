# T039: hybrid fusion must not do worse than vectors alone (2026-11-30, memb 0.16.2 + T039)

Why: the benchmark showed hybrid search (lexical + vector, reciprocal rank fusion) below vector
search alone (recall@1 0.67 against 0.77). Since 0.14.0 the old local bench had also silently
measured lexical-only for its "hybrid" row (it never enabled the background index build of T036),
so that row is fixed here too.

Method: `crates/memb/tests/fusion_bench.rs` (`MEMB_BENCH_GEMMA_DIR=<model dir> MEMB_BENCH_OUT=<file>
cargo test --release -p memb --test fusion_bench -- --ignored --nocapture`, `MEMB_BENCH_SKIP_GRID=1`
to skip the grid). Two labelled corpora, EmbeddingGemma 2 q4, 256-wide i8, vector floor 0.60:
- A: the 30 flat notes and 30 paraphrased questions of `embed_bench.rs` (`tests/data/corpus_a.rs`).
- B: `tests/data/retrieval_corpus_b.json`, a graph of 8 topics, 40 knowledge notes and 90 claims with 120
  paraphrased questions (60 specific claim, 20 vague claim, 40 knowledge) and 15 off-topic ones, written by a
  separate author so the tuning is not fitted to A. 25 questions carry filler ("what is the way that we ...").
- Plus three keyword-style question sets built from B's notes (title + two rarest description words; the two
  rarest description words only; one rare word inside filler), to check that lexical still counts when the
  question quotes the note.
Complete tables: `t039-sweep-final.md` (shipped defaults), `t039-sweep-grid.md` (the grid behind them),
`t039-sweep-rrf-first-try.md` (reciprocal rank fusion with every weighting tried).

## Result (shipped defaults)

| corpus | lexical before | vectors only | hybrid before | hybrid now |
|---|---|---|---|---|
| A recall@1 / MRR | 0.400 / 0.478 | 0.767 / 0.854 | 0.667 / 0.771 | **0.800 / 0.871** |
| B recall@1 / MRR | 0.025 / 0.060 | 0.483 / 0.577 | 0.083 / 0.287 | **0.483 / 0.577** |
| keyword set 2 (two rare words) recall@1 | n/a | 0.562 | n/a | **1.000** (lexical 1.000) |
| keyword set 1 (title + two rare words) | n/a | 1.000 | n/a | 1.000 |

Hybrid is now at least vector-only on both corpora and far above lexical-only, and it keeps the keyword wins.

## What was wrong and what changed

1. **Rank-only fusion let noise outvote signal.** With reciprocal rank fusion the top lexical hit contributes the same
   as the top vector hit however weak it is. On paraphrased questions (B) the lexical list is nearly noise
   (recall@1 0.025), and hybrid fell to 0.08-0.14 against 0.48 for vectors. No weighting of the RRF lists fixed
   it (`t039-sweep-rrf-first-try.md`: the best was a lexical weight of 0.25 with a floor on the lexical ratio, B recall@1 0.30).
2. **New scoring (memb-rag `fuse_scores`)**: a vector counts by how far its cosine is above the floor, a lexical hit by
   its score between 0 and 1, times 0.6, and only from 0.5 up. A confident vector match cannot be outvoted by a weak
   keyword overlap, and a strong one still wins.
3. **New lexical score (memb-store `search_lexical_scored`)**: filler words are dropped; each shared word has a strength
   from its rarity (IDF over the active notes; title in full, description at 0.75); strengths combine as independent
   evidence (1 - product of 1 - strength); the result is scaled by the square root of the share of the question's words
   the note contains. Scores that were relative to the question's other words (a first try) and rarity alone (a second
   try: keyword sets 1.000 but B recall@1 fell to 0.11 to 0.28) each lost on one side; the product of both fixes both.

## Graph edges as a ranking signal: measured, no gain, off by default

The graph in memb is the tree topic > knowledge > claim, so the only edges are parent and child. Passing a share of a
candidate's score to its neighbours (a claim's parent knowledge note, a knowledge note's claims; `FusionParams.graph_weight`)
was tried in every grid, with and without letting non-candidates in through the edge (`graph_adds_notes`):

- B recall@1 fell from 0.483 to 0.442 at weight 0.1 and to 0.358 at 0.3; A did not change.
- The reason is visible in B's questions: 80 of 120 target a specific claim, and a boost to the claim's parent lifts the broad
  note above the claim that answers. The knowledge-note questions did not gain enough to offset it.
- One-hop expansion (the parent or the claims of the top notes are appended after the seeds) already supplies the
  context, so recall@5 and @10 already include the neighbours.

The knob stays (`graph_weight` 0.0, covered by a test) so a later corpus with richer edges can be measured the same way.
Where edges might still help (not measured here): linking chunk summaries to notes, and the curation links between
chunks and nodes of Layer 2, which are not part of search ranking today.

## Known limits

- A question of one rare word inside filler that matches only a note's description (keyword set 3) is answered by vectors
  alone (0.331) at gate 0.5; lowering the gate to 0.4 gained it but cost B recall@1 (0.483 to 0.450). The ungated run scores
  0.792 there. One run of 30 to 130 questions per corpus; one question moves A by 3 points and B by under 1.
- Corpora are synthetic English; the local EmbeddingGemma floor of 0.60 was used. The vector-only recall does not change
  with the floor between 0.25 and 0.60 on these corpora: the floor only decides which low hits are dropped.
- Lexical-only search (no embedding backend) now ranks by the new score; on A it is 0.267 recall@1 against 0.400 before
  (recall@5 0.733 against 0.633, MRR 0.474 against 0.478): fewer exact first hits, more of the right notes in the top five.

## T1 checkpoint (acceptance)

- Hybrid recall@1 and MRR against vectors-only, shipped defaults: corpus A 0.800 / 0.871 against 0.767 / 0.854; corpus B 0.483 / 0.577 against 0.483 / 0.577. Both at least equal. Lexical-only: A 0.267 / 0.474, B 0.017 / 0.086 (hybrid is far above it).
- Keyword-style set 2 (two rare words): hybrid 1.000, vectors 0.562, lexical 1.000.
- `cargo test --workspace --locked --offline`: all tests pass, including the new `lexical_scores_say_how_telling_the_shared_words_are`, `graph_neighbors_link_a_claim_to_its_knowledge_note_and_back`, `a_weak_keyword_hit_cannot_outvote_a_confident_vector_match_but_a_strong_one_can` and `graph_scoring_is_off_by_default_and_only_adds_notes_when_asked`.
- Mutation: `min_lex_score` 0.5 -> 0.0 in `FusionParams::default` makes the weak-keyword test fail; the file was restored (sha256 prefix f93910cda20d4be9).
- Raw benchmark output: `evidence/t039-sweep-final.md` (defaults), `evidence/t039-sweep-grid.md` (grid), `evidence/t039-sweep-rrf-first-try.md` (RRF attempts).
