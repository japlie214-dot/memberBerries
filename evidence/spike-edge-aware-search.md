# T066 spike: edge-aware search ranking (2026-12-02, memb 0.23.0, base 3b271ed; revised after kb-qa's first review)

Question: can search use the graph's edges and their arrows, and what must the edge model carry for that?
Method in one line: a deterministic synthetic graph with eight query classes whose right answers depend on structure,
the shipped hybrid scoring as baseline, and experimental layers measured on top of it, with the real
EmbeddingGemma q4 (256-wide) model. Everything here is synthetic text; read the limits section before trusting a number.

Revision notes (kb-qa review): the fill comparison now uses one metric on both sides, the claim that fill "replaces" `expand_one_hop` is dropped and replaced by a measurement of fill together with the expansion in the same eight slots (section "Fill together with today's expansion"), leakage through the word `about` is disclosed, seed B is described as a stability check, the cost block says which runs were alone, the baseline description is corrected, the sanity check against the shipped search is now an assert, and the compile environment is stated.

## Recommendation (short)

Edge model: **an edge carries a direction (one way, or two ways) and a label.** Direction is the most useful signal; the label is useful as text; two-way edges are cheap to keep but this spike gives them little to prove.

Query-time layers, in this order, measured together in the same eight slots (seed A, macro mean over 8 classes, S0 = today, S8 = proposal; section "Fill together with today's expansion"):

1. Rank the candidates with a **boost along the arrow** (a candidate passes 0.3 of its score to the nodes it points at; two-way edges count both ways; nodes that point at the candidate get nothing).
2. Take the five best as seeds, as today.
3. Add the **parent fact of each claim seed** first (today's expansion rule, kept).
4. Fill the remaining slots with **scored edge neighbours in both directions** (weight 0.5).
5. Add the **claims of fact seeds** (today's expansion rule, kept) if slots remain.

| | today (S0) | proposal (S8) |
|---|---|---|
| r@5 | 0.45 | 0.54 |
| r@8 (share of the answer in the eight nodes) | 0.63 | 0.79 |
| MRR@10 over the eight | 0.44 | 0.53 |

Per class r@8, S0 → S8: fact 1.00 → 1.00, claim 1.00 → 1.00, claim-like 1.00 → 1.00, topic 0.36 → 0.63, hint 0.80 → 0.82, hint2 0.83 → 0.83, needs 0.05 → 0.90, related 0.02 → 0.12. No class falls on r@8; claim MRR falls 0.98 → 0.96.

| Mechanism | Verdict | Evidence (like for like) |
|---|---|---|
| **M1 Boost along the arrow** 0.3 | **Default on** | Same ranked list, MRR 0.42 → 0.51, r@5 0.45 → 0.54; worst class -0.02. Fact MRR 0.68 → 0.86. |
| M1 boost **against** the arrow (a parent passes score to its children) | **Never** | MRR 0.42 → 0.37 at 0.3; fact MRR -0.25. Reproduces T039's "graph scoring lowered recall@1". |
| **M2 Scored fill, added to today's expansion** (steps 3 to 5) | **Default on. It does not replace the expansion.** | Fill alone (S1) gives r@8 0.72 against 0.63 for today's eight, but claim-like r@8 falls 1.00 → 0.78 because the fill takes the slots the parent-fact rule needs. Fill after the parent step (S7, no boost): r@8 0.74, no class below today. |
| **M3a Own-edge text** (`label peer-title` of a node's own and two-way edges added to the embedded and keyword text) | **Default on for out-edges** | MRR +0.12 (seed B +0.13), r@10 +0.08; same-behaviour-in-two-topics MRR 0.27 → 0.84. Costs +27% text. Part of the topic gain is leakage (see limits). |
| M3d **Incoming-edge text** too (own edges listed first) | **Candidate, not in v1** (needs a write-amplification answer) | Biggest single index-time gain (MRR +0.14, r@10 +0.19; `needs` r@10 0.07 → 0.95) but a title edit re-embeds every neighbour, a topic's whole fan-out. The query-time stack above reaches `needs` r@8 0.90 with no re-embedding. |
| **M4 Grouping**: each hit returned with its edges (label, direction, peer id and title, up to 3 to 4 per hit) | **Default on (reply shape, no ranking effect)** | The answer is in the five hits or their peers for 1.00 of claim-like and 0.97 of `needs` questions. |
| Two hops (`depth` 2) | **Drop for v1** | M1f vs M1c: macro MRR +0.01, topic r@5 -0.02 against the baseline; the stack already reaches `needs` at one hop. |
| `follow=[labels]` and `depth` arguments | **Drop for v1** | Oracle `follow` with the right labels (M5b): macro r@10 0.77, the same as unrestricted fill (0.76 to 0.79). No gain. |

Both-end text plus boost along 0.3 (M3e) scored best of the single-list variants: MRR 0.42 → 0.63, r@5 0.45 → 0.73, r@8 of the list 0.49 → 0.77. It is the index-time alternative to part of the stack and has the re-embedding cost above.

Minimal API: no new arguments. Reply gets an `edges` list per hit: `[{"label": "about", "dir": "out"|"in"|"both", "id": 12, "title": "..."}]`, capped.
Config (not tool arguments): `retrieval.edge_boost` (default 0.3, 0 turns it off), `retrieval.edge_fill` (default 0.5, 0 turns it off).

## Baseline: what ships, and how the bench differs

The shipped path (`crates/memb-rag/src/lib.rs`, `hybrid_search_with` / `fuse_scores`): the top 10 lexical hits (the IDF-based scorer in `memb-store`) and the top 10 vector hits above `GEMMA_SCORE_FLOOR` 0.60 are fused by `fuse_scores` with `FusionParams::default()` (vector weight 1.0, lexical weight 0.6, lexical gate 0.5, graph weight 0); the five best are the seeds, and `expand_one_hop` adds the parent facts of claim seeds and the first four claims of fact seeds up to eight nodes. **There is no reciprocal-rank fusion with k=60 and no 0.30 floor in memb**; those belong to another project and appear in neither the code nor this bench.

The bench's baseline ranker equals the shipped search on every query: `assert_baseline_matches_shipped` compares the ranked list against `hybrid_search_with` over the length of the ranker's list (the shipped call may append expansion after fewer than ten seeds) and **asserts** it; it passed on 426 of 426 queries (seed A) in the `fill_with_expand` run. One difference from today: **the bench embeds every node, topics included** (the T062 decision), while today's hot set skips topics.

## Corpus and queries

Generator: `crates/memb/tests/edge_bench.rs` (deterministic; xorshift seed; the test asserts the corpus hash is reproducible).
Seed A `0x70660001`: 24 topics, 384 facts, 562 claims, 1078 edges (384 `about` fact to topic, 562 `backs` claim to fact, 108 `needs` fact to fact, 24 `related` topic to topic two-way), 426 queries, hash `2996d770364aae16`.
Seed B `7066002` (0x6bd192): 581 claims, 99 `needs`, 1088 edges, hash `b97161449236436d`.
Text comes from 24 topic descriptions, 20 behaviour concepts with three phrasings each (fact, claim, question), 6 generic components shared by pairs of topics (identical text in two topics) and 5 topic-specific components per topic.

| class | n | the question | the answer |
|---|---|---|---|
| fact | 60 | paraphrase of one fact | that fact |
| claim | 60 | names the circumstance ("what did the March incident review show about ...") | that claim |
| claimlike | 60 | pastes a claim's statement | the fact it backs |
| topic | 48 | "what do we know about X" / "tell me about X's description" | the topic and all 16 facts under it (set) |
| hint | 60 | same behaviour exists in two topics; the question names the topic title | the fact in that topic (twin has identical text) |
| hint2 | 30 | as hint, with topic-description words instead of the title | the fact in that topic |
| needs | 40 | "what does A need first" | B, where A `needs` B (B's text is unrelated to A; decoys C `needs` A exist) |
| related | 48 | "what is related to X" | nodes of the two topics linked to X by a two-way `related` edge |
| offtopic | 20 | unrelated | none (only the count of listed nodes is tracked) |

Metrics: r@5, r@10 (share of the answer found, capped at min(answer size, k)), MRR@10, nDCG@10, "r@8 of the list" (the first eight of the ranked list) and "answer in today's 8" (five seeds then `expand_one_hop` up to eight, computed from the same ranked list). **A comparison is only valid between columns of the same metric; where this file compares fill with today, both sides are r@8 over an eight-node list.**

## Baseline (M0, seed A; seed B macro 0.43 / 0.52 / 0.42 / 0.39 / 0.49 / 0.62)

| class | r@5 | r@10 | MRR | nDCG@10 | r@8 of the ranked list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact | 0.95 | 1.00 | 0.68 | 0.76 | 1.00 | 1.00 |
| claim | 1.00 | 1.00 | 0.98 | 0.99 | 1.00 | 1.00 |
| claimlike | 0.10 | 0.32 | 0.05 | 0.11 | 0.27 | 1.00 |
| topic | 0.48 | 0.34 | 1.00 | 0.45 | 0.36 | 0.36 |
| hint | 0.53 | 0.68 | 0.27 | 0.37 | 0.67 | 0.80 |
| hint2 | 0.53 | 0.67 | 0.29 | 0.38 | 0.60 | 0.83 |
| needs | 0.03 | 0.07 | 0.01 | 0.03 | 0.03 | 0.05 |
| related | 0.02 | 0.02 | 0.02 | 0.01 | 0.02 | 0.02 |
| **macro** | 0.45 | 0.51 | 0.42 | 0.39 | 0.49 | 0.63 |

Read it with care. `needs` and `related` are structure-only by construction: nothing in the text can answer them, so their baseline is near zero by design and only the relative comparison of mechanisms means anything. `claimlike` shows that today's `expand_one_hop` already gets the fact for a claim-like question (1.00 in today's eight) although the fact is not in the ranked list (r@8 0.27). The topic class has MRR 1.00 only because the topic's title is in the question, so judge it by r@10. **`needs`: the ranked list holds the answer at 0.03 in eight slots and today's shape at 0.05; they are two different metrics, never mix them.**

## Fill together with today's expansion (same eight slots; seed A, run alone)

Cells are r@5 / r@8 / MRR@10 over one list of at most eight nodes, five seeds first. Baseline check asserted (426 of 426).

| class (n) | S0 today | S1 fill alone | S2 | S3 | S4 | S5 | S6 | S7 | S8 |
|---|---|---|---|---|---|---|---|---|---|
| fact (60) | 0.95 / 1.00 / 0.68 | 0.95 / 1.00 / 0.68 | 0.95 / 1.00 / 0.68 | 0.95 / 1.00 / 0.68 | 1.00 / 1.00 / 0.86 | 1.00 / 1.00 / 0.86 | 1.00 / 1.00 / 0.86 | 0.95 / 1.00 / 0.68 | 1.00 / 1.00 / 0.86 |
| claim (60) | 1.00 / 1.00 / 0.98 | 1.00 / 1.00 / 0.98 | 1.00 / 1.00 / 0.98 | 1.00 / 1.00 / 0.98 | 1.00 / 1.00 / 0.96 | 1.00 / 1.00 / 0.96 | 1.00 / 1.00 / 0.96 | 1.00 / 1.00 / 0.98 | 1.00 / 1.00 / 0.96 |
| claimlike (60) | 0.10 / 1.00 / 0.17 | 0.10 / 0.78 / 0.13 | 0.10 / 1.00 / 0.17 | 0.10 / 0.78 / 0.13 | 0.43 / 1.00 / 0.33 | 0.43 / 1.00 / 0.33 | 0.43 / 0.85 / 0.31 | 0.10 / 1.00 / 0.17 | 0.43 / 1.00 / 0.33 |
| topic (48) | 0.48 / 0.36 / 1.00 | 0.48 / 0.56 / 1.00 | 0.48 / 0.38 / 1.00 | 0.48 / 0.56 / 1.00 | 0.49 / 0.34 / 1.00 | 0.49 / 0.39 / 1.00 | 0.49 / 0.65 / 1.00 | 0.48 / 0.54 / 1.00 | 0.49 / 0.63 / 1.00 |
| hint (60) | 0.53 / 0.80 / 0.29 | 0.53 / 0.82 / 0.30 | 0.53 / 0.80 / 0.29 | 0.53 / 0.82 / 0.30 | 0.60 / 0.78 / 0.41 | 0.60 / 0.78 / 0.41 | 0.60 / 0.82 / 0.42 | 0.53 / 0.83 / 0.30 | 0.60 / 0.82 / 0.42 |
| hint2 (30) | 0.53 / 0.83 / 0.33 | 0.53 / 0.73 / 0.31 | 0.53 / 0.83 / 0.33 | 0.53 / 0.73 / 0.31 | 0.60 / 0.83 / 0.41 | 0.60 / 0.83 / 0.41 | 0.60 / 0.80 / 0.40 | 0.53 / 0.87 / 0.33 | 0.60 / 0.83 / 0.41 |
| needs (40) | 0.03 / 0.05 / 0.01 | 0.03 / 0.78 / 0.11 | 0.03 / 0.25 / 0.04 | 0.03 / 0.78 / 0.11 | 0.07 / 0.07 / 0.03 | 0.07 / 0.38 / 0.07 | 0.07 / 0.95 / 0.15 | 0.03 / 0.62 / 0.09 | 0.07 / 0.90 / 0.14 |
| related (48) | 0.02 / 0.02 / 0.02 | 0.02 / 0.08 / 0.05 | 0.02 / 0.02 / 0.03 | 0.02 / 0.08 / 0.05 | 0.12 / 0.08 / 0.11 | 0.12 / 0.08 / 0.11 | 0.12 / 0.11 / 0.13 | 0.02 / 0.08 / 0.06 | 0.12 / 0.12 / 0.14 |
| **macro mean** | 0.45 / 0.63 / 0.44 | 0.45 / 0.72 / 0.44 | 0.45 / 0.66 / 0.44 | 0.45 / 0.72 / 0.44 | 0.54 / 0.64 / 0.51 | 0.54 / 0.68 / 0.52 | 0.54 / 0.77 / 0.53 | 0.45 / 0.74 / 0.45 | 0.54 / 0.79 / 0.53 |

Strategies: S0 five seeds + `expand_one_hop` (today). S1 five seeds + scored edge fill (undirected 0.5), no expansion. S2 seeds, expansion, then fill for any slots left. S3 seeds, fill, then expansion for any slots left. S4 boost along 0.3, then today's expansion on the new five. S5 boost, expansion, then fill. S6 boost, fill, then expansion. S7 seeds, the parent fact of each claim seed, fill, then the claims of fact seeds. S8 boost along 0.3, then the S7 order.

What this shows:
- **Fill does not replace the expansion.** S1 and S3 (fill before the expansion) lose claim-like r@8 (1.00 → 0.78) and hint2 (0.83 → 0.73): the fill spends the slots on the highest-scored neighbours of the ten candidates, not on the parent of the claim that was matched. S6 loses claim-like too (0.85).
- **Expansion first leaves no room for the fill.** S2 and S5 keep claim-like at 1.00 but the three free slots are spent by the claims of fact seeds, so `needs` only reaches 0.25 and 0.38.
- **The order that works is the parent-fact step first, the fill second, the claims of facts last** (S7, S8). S7 improves macro r@8 0.63 → 0.74 with no class below today; S8 (with the boost) reaches 0.79 with no class below today on r@8.
- **The boost on its own (S4) changes the five seeds and the MRR, barely r@8** (0.63 → 0.64): it helps by ordering, the fill by coverage. They add.

Off-topic questions (20): nodes listed on average, S0 to S8: 4.3 / 4.5 / 4.0 / 4.0 / 4.5 / 4.3 / 4.3 / 4.3 / 4.5.

## Both seeds, macro mean of the single-list layers (r@5 / r@10 / MRR / nDCG / r@8 of the list / today's 8) and change against the baseline

| layer | seed A | seed B |
|---|---|---|
| M1c boost along 0.3 | 0.54 / 0.58 / 0.51 / 0.47 / 0.58 / 0.64 (MRR +0.09) | 0.54 / 0.59 / 0.52 / 0.48 / 0.59 / 0.63 (MRR +0.10) |
| M1d boost against 0.3 | 0.43 / 0.55 / 0.37 / 0.38 / 0.52 / 0.63 (MRR -0.05) | 0.43 / 0.56 / 0.37 / 0.38 / 0.52 / 0.64 (MRR -0.05) |
| M2a fill, both directions 0.5 | 0.45 / 0.79 / 0.46 / 0.50 / 0.72 / 0.63 | 0.43 / 0.78 / 0.46 / 0.49 / 0.70 / 0.62 |
| M2b fill, along only 0.5 | 0.45 / 0.76 / 0.47 / 0.48 / 0.72 / 0.63 | 0.43 / 0.74 / 0.46 / 0.47 / 0.68 / 0.62 |
| M3a own-edge text | 0.54 / 0.60 / 0.53 / 0.50 / 0.59 / 0.67 | 0.57 / 0.62 / 0.55 / 0.52 / 0.61 / 0.68 |
| M3d both-end text, own edges first | 0.64 / 0.70 / 0.55 / 0.55 / 0.69 / 0.76 | 0.65 / 0.71 / 0.55 / 0.55 / 0.70 / 0.76 |
| M3e both-end text + boost along 0.3 | 0.73 / 0.76 / 0.63 / 0.62 / 0.77 / 0.78 | 0.73 / 0.78 / 0.63 / 0.62 / 0.78 / 0.78 |
| M6a boost + fill along 0.4 | 0.52 / 0.68 / 0.52 / 0.51 / 0.66 / 0.63 | 0.53 / 0.68 / 0.53 / 0.51 / 0.66 / 0.63 |
| M6f both-end text + M6a | 0.72 / 0.76 / 0.64 / 0.62 / 0.77 / 0.79 | 0.74 / 0.78 / 0.64 / 0.63 / 0.78 / 0.79 |
| M5b oracle `follow` fill | 0.45 / 0.77 / 0.46 / 0.50 / 0.73 / 0.63 | 0.43 / 0.77 / 0.46 / 0.50 / 0.71 / 0.62 |

**Seed B is a stability check, not a held-out set.** It comes from the same generator (same concepts, templates, topics and query classes; it differs in the random draws: 19 claims, 9 `needs` edges, every query), and the weights (the 0.3 knee, the 20-row weight grid, 0.4 for M6, the cap of eight mentions, four peers per hit) were chosen on seed A. Agreement within 0.03 says the generator is stable; it does not say the weights transfer to real memories. The fill weight 0.5 and the S7/S8 orderings were set once and not swept.

## Which mechanism helps which class (seed A, single-list layers; full per-class tables are in the appendices)

- **Boost along the arrow (M1c, 0.3):** fact MRR 0.68 → 0.86 (a fact is lifted by the claims that point at it), claim-like MRR 0.05 → 0.29 and r@10 0.32 → 0.75, same-behaviour-in-two-topics MRR 0.27 → 0.40, related r@5 0.02 → 0.12. Worst class: claim MRR 0.98 → 0.96. Topic does not move.
- **Boost against the arrow (M1d):** helps the topic class (r@10 0.34 → 0.63, the topic passes score to its facts) but costs fact MRR -0.25, hint2 MRR -0.15, hint r@5 -0.13, because a broad node outranks the specific node that answers. This is T039's result, now with the arrow named as the cause.
- **Weight sensitivity (boost, one hop, edges may add nodes):** along 0.1 → macro MRR 0.451; 0.3 → 0.507; 0.5 → 0.545 but the worst class falls to -0.18 (claim); 1.0 → 0.546 and worst class -0.51. Against 0.3 or more is worse than against 0 at every along weight. 0.3 is the knee: nearly all the gain, worst class -0.02. These weights were chosen on the same corpus they are reported on.
- **Scored fill alone (M2, r@10 against the baseline's r@10):** `needs` 0.07 → 0.93 (both directions) or 0.95 (along only); claim-like 0.32 → 0.90; hint 0.68 → 0.88; topic 0.34 → 0.57 (both directions) but 0.32 along only, so the topic class wants the against-arrow direction in fill; related 0.02 → 0.19. The decoy facts that depend on A (reached only against the arrow) cost almost nothing: `needs` 0.93 against 0.95, so fill need not be direction-restricted. In the eight-slot comparison above the numbers are lower (`needs` r@8 of the list 0.03 → 0.78) because only eight slots exist.
- **Own-edge text (M3a):** same-behaviour-in-two-topics MRR 0.27 → 0.84 and r@10 0.68 → 0.95 (the fact's text now says `about Billing service`), topic r@10 0.34 → 0.61, related MRR 0.02 → 0.27. Slight loss on fact (MRR 0.68 → 0.65, r@10 1.00 → 0.98): the extra words dilute a fact whose own wording already matches. Topic-description wording (hint2) gains only +0.13 MRR, since the added words are the topic's title.
- **Incoming-edge text (M3d):** `needs` r@10 0.07 → 0.95 and MRR 0.01 → 0.25, because B's text now says `queue timeout needs it` and the question names A. **Order matters:** with the incoming mentions listed in edge order and a cap of eight, topics lost their `related` mention (M3b: related 0.00, worse than baseline); listing a node's own and two-way edges first fixed it (M3d: related MRR 0.18).
- **Grouping (M4):** coverage of the answer in the five hits plus their listed peers (at most four per hit) against r@10 of the plain list: claim-like 0.32 → 1.00, needs 0.07 → 0.97, hint2 0.67 → 0.90, topic 0.34 → 0.68, fact and claim 1.00 either way, related 0.02 → 0.03. The reply lists 10 to 18 entries (hits plus peers) instead of 5 to 8. It changes no ranking. (Coverage is over up to 18 listed entries, r@10 over 10, so this compares information returned, not slots.)

## Does direction, label, two-way help?

- **Direction: yes.** Along-only boost +0.09 MRR against against-only -0.05 (both seeds). Incoming-edge text only works with a direction to word it (`A needs it`). Fill can ignore direction because slots are cheap.
- **Label: yes, as text.** Ablation (seed A, peer titles added in the same order, with and without the label words): macro MRR 0.551 with labels, 0.511 without; `needs` r@10 0.95 against 0.68; related MRR 0.18 against 0.03; the same-behaviour-in-two-topics class 0.85 against 0.82. **Leakage:** the `needs`, `related` and `topic` questions contain words equal or close to the label (`need`, `related`, and `about`, which is the label of every fact-to-topic edge), and five of the six `claim` question prefixes also say `about` or `regarding`. Text that adds `about <topic title>` to a fact therefore matches those questions lexically for a reason real users may not reproduce; the topic class gain from M3 (r@10 0.34 → 0.61) and the label's advantage on `needs` and `related` are partly this overlap. Boost and fill are not affected, since they score by edges, not by words. The label as a score signal was not measured separately: oracle `follow` by label added nothing over unrestricted fill.
- **Two-way: weak evidence.** Only `related` uses it (r@10 never above 0.26 under any single mechanism, set answers of up to 34 nodes), and along-only boost already treats a two-way edge as both directions. Keep it in the model since it is the same cost; do not weigh the design on it.
- **Label length of at most 10 characters** is enough for every label used here (`about`, `backs`, `needs`, `related`) and keeps the text overhead small.

## Cost

- Text added by M3: +27.2% (own edges), +58.0% (both ends) of the indexed bytes on this corpus (about 2.2 edges per node; topics capped at 8 mentions). A node's embedded text now also depends on its neighbours' titles: a title edit re-embeds the node and its neighbours (2.2 on average; a topic's whole fan-out, 16 here). Embedding the 970 plain documents plus 366 queries took 169 s in the first run.
- Per query on about 970 nodes, lexical + vector scan + fusion / `Store::graph_neighbors` (one hop for one query's candidates, parents and claims only): first run 43.7 ms / 25.6 ms, repeat of seed A 28.1 ms / 34.5 ms, seed B 25.9 ms / 13.9 ms, fill-with-expand runs 38.3 ms and 24.2 ms (neither measures `graph_neighbors`). **Load, by run:** the first run, the seed A repeat's cost phase and the two fill-with-expand runs ran with no other job of this spike active; seed B's cost phase ran while the label ablation was running, so it is CPU-contended. Other load on the machine was not controlled, and the same code varied from 24 to 44 ms between uncontended runs, so treat latency as indicative only.
- The edge layer itself costs about 0.002 ms per query on an in-memory adjacency. **A store-backed edge lookup costs as much as the whole lexical pass, so labelled edges need an in-memory adjacency built with the hot index, not a table read per query.**
- Index size: the vector count does not change (every node is already embedded); only the text, and so the re-embedding load, changes.
- Off-topic questions list 4.3 nodes in today's shape and 4.0 to 5.8 with the layers; an unrelated question still returns neighbours of whatever weak candidate it has.

## Limits and what is not verified

- Synthetic and templated: 20 behaviour concepts, 24 topics, English, short texts. Real memories vary far more in length and wording; the dense model may separate or confuse them differently.
- The structure-only classes (`needs`, `related`) are built so that edges are the only route to the answer; their size says how much the graph can add where text cannot help, not how often real questions are like that.
- Query wording leaks the label for `needs`, `related` and `topic` (and for `claim`, through `about`), see above.
- 30 to 60 queries per class; one query moves a class mean by 1.7 to 3.3 points. Two seeds agree within 0.03 on the macro figures, which is a stability check of the generator, not a held-out test (see above).
- Weights, the cap of eight mentions, four peers per hit and the S7/S8 orderings were chosen on seed A without a held-out set.
- One embedding model (EmbeddingGemma q4, 256-wide, floor 0.60) and the shipped lexical scorer. Another backend (Snowflake, loopback) was not measured.
- The label ablation changes text only, not scoring.
- Not measured: edges on very large graphs (thousands of facts under one topic), fan-out caps, edge churn and the re-embedding load it causes, two-hop text, edge weights per label, or edge-aware ranking inside the real store (the layers live in the bench, not in memb-rag). The S7/S8 stack was measured on seed A only.
- Nothing was changed in the product; no commit to `build/memb`. The harness is committed on the worktree branch only.

## Reproduce

Environment: MEMB_* variables cleared; **the real `USERPROFILE` and `LOCALAPPDATA` left in place** (the `ort-sys` build script needs a cache directory and fails with "could not determine cache directory" when they point at a temp folder); a separate `CARGO_TARGET_DIR` to avoid locks.
```
set MEMB_BENCH_GEMMA_DIR=<repo>\dist\embedding-runtime\gemma2-onnx-q4-daa72c51
set MEMB_BENCH_OUT=<report file>
cargo test -p memb --test edge_bench --no-run                      # compiles (debug) with that environment
cargo test --release --locked --offline -p memb --test edge_bench -- --ignored --nocapture edge_aware_search_spike
cargo test --release --locked --offline -p memb --test edge_bench -- --ignored --nocapture label_ablation
cargo test --release --locked --offline -p memb --test edge_bench -- --ignored --nocapture fill_with_expand
```
Confirmed: `cargo test -p memb --test edge_bench --no-run` finished in a clean target dir (`C:\tmp\t066\target3`, 1 m 45 s) with that environment, and the release build of the same test target compiles and runs.
`MEMB_BENCH_SEED=<number>` picks another corpus (seed B was 7066002). About 11 minutes per seed without other load for the main test, about 4.5 minutes for `fill_with_expand`.
The harness is `crates/memb/tests/edge_bench.rs` in the T066 worktree (branch `worktree-agent-a2f9a181d10888df9`); it is not on `build/memb`.

## T1 checkpoint (acceptance, A1)

- Baseline first (M0), every mechanism measured per class: M1 (a to g plus a 20-row weight grid), M2 (a to c), M3 (a, b, d, c, e), M4, M5 (a, b), M6 (a to f), the fill-with-expansion strategies S0 to S8, label ablation, cost.
- Recommendation per mechanism and the smallest API are above; the data the edge model must carry (direction yes, label yes as text, two-way weak) is above; fill is recommended in addition to the expansion with the parent-fact step first, based on the S0 to S8 measurement.
- Reproducibility: the test asserts the generator is deterministic (hash printed); seed A ran three times with matching numbers on every shared column; seed B ran once.
- The check that the bench's baseline equals the shipped search is an assert (`assert_baseline_matches_shipped`), passed on 426 of 426 queries.
- Limits stated above.

---

# Appendix A: complete output of the first measurement run, seed A (0x70660001)

# Edge-aware search spike (T066): measurements

Corpus hash 2996d770364aae16 (seed 0x70660001). 24 topics, 384 facts, 562 claims, 1078 edges (384 `about`, 562 `backs`, 108 `needs`, 24 `related`).
Queries: claim 60, claimlike 60, fact 60, hint 60, hint2 30, needs 40, offtopic 20, related 48, topic 48.

Baseline check: the layered ranker with no layer matches `hybrid_search_with` on 426 of 426 queries.

## M0 Baseline: shipped hybrid scoring, no edges

Top-10 lexical and vector hits fused by `fuse_scores` (vector weight 1, lexical 0.6, lexical gate 0.5, floor 0.60), every node embedded; the list is the 10 best by score. `r@8 of the list` is the first eight of the ranked list; `answer in today's 8` is today's shape (five seeds, then `expand_one_hop` adds the parent facts of claims and the first claims of facts up to eight), computed from the same ranked list.
### M0 baseline

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.95 | 1.00 | 0.68 | 0.76 | 1.00 | 1.00 |
| claim (60) | 1.00 | 1.00 | 0.98 | 0.99 | 1.00 | 1.00 |
| claimlike (60) | 0.10 | 0.32 | 0.05 | 0.11 | 0.27 | 1.00 |
| topic (48) | 0.48 | 0.34 | 1.00 | 0.45 | 0.36 | 0.36 |
| hint (60) | 0.53 | 0.68 | 0.27 | 0.37 | 0.67 | 0.80 |
| hint2 (30) | 0.53 | 0.67 | 0.29 | 0.38 | 0.60 | 0.83 |
| needs (40) | 0.03 | 0.07 | 0.01 | 0.03 | 0.03 | 0.05 |
| related (48) | 0.02 | 0.02 | 0.02 | 0.01 | 0.02 | 0.02 |
| **macro mean** | 0.45 | 0.51 | 0.42 | 0.39 | 0.49 | 0.63 |

Off-topic questions (20): 4.3 nodes listed on average in today's shape.


## M1 Neighbour score propagation (boost candidates, one hop)


### M1a undirected 0.3, candidates only

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 1.00 (+0.05) | 1.00 (+0.00) | 0.77 (+0.09) | 0.83 (+0.07) | 1.00 (+0.00) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.97 (-0.02) | 0.98 (-0.01) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.23 (+0.13) | 0.32 (+0.00) | 0.09 (+0.04) | 0.15 (+0.03) | 0.32 (+0.05) | 1.00 (+0.00) |
| topic (48) | 0.64 (+0.16) | 0.34 (+0.00) | 1.00 (+0.00) | 0.49 (+0.04) | 0.43 (+0.07) | 0.41 (+0.05) |
| hint (60) | 0.65 (+0.12) | 0.68 (+0.00) | 0.43 (+0.16) | 0.50 (+0.12) | 0.67 (+0.00) | 0.85 (+0.05) |
| hint2 (30) | 0.50 (-0.03) | 0.67 (+0.00) | 0.31 (+0.01) | 0.39 (+0.01) | 0.60 (+0.00) | 0.73 (-0.10) |
| needs (40) | 0.07 (+0.05) | 0.07 (+0.00) | 0.03 (+0.01) | 0.04 (+0.01) | 0.07 (+0.05) | 0.07 (+0.02) |
| related (48) | 0.01 (-0.00) | 0.02 (+0.00) | 0.03 (+0.00) | 0.01 (+0.00) | 0.01 (-0.00) | 0.01 (-0.01) |
| **macro mean** | 0.51 (+0.06) | 0.51 (+0.00) | 0.45 (+0.04) | 0.42 (+0.03) | 0.51 (+0.02) | 0.63 (+0.00) |

Off-topic questions (20): 4.3 nodes listed on average in today's shape.


### M1b undirected 0.3, edges may add nodes

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 1.00 (+0.05) | 1.00 (+0.00) | 0.77 (+0.09) | 0.83 (+0.07) | 1.00 (+0.00) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.97 (-0.02) | 0.98 (-0.01) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.43 (+0.33) | 0.75 (+0.43) | 0.17 (+0.12) | 0.31 (+0.20) | 0.72 (+0.45) | 1.00 (+0.00) |
| topic (48) | 0.77 (+0.29) | 0.71 (+0.36) | 1.00 (+0.00) | 0.76 (+0.31) | 0.73 (+0.36) | 0.48 (+0.12) |
| hint (60) | 0.65 (+0.12) | 0.73 (+0.05) | 0.44 (+0.17) | 0.51 (+0.14) | 0.70 (+0.03) | 0.85 (+0.05) |
| hint2 (30) | 0.50 (-0.03) | 0.67 (+0.00) | 0.31 (+0.01) | 0.39 (+0.01) | 0.60 (+0.00) | 0.73 (-0.10) |
| needs (40) | 0.07 (+0.05) | 0.15 (+0.07) | 0.03 (+0.02) | 0.06 (+0.03) | 0.07 (+0.05) | 0.07 (+0.02) |
| related (48) | 0.02 (+0.01) | 0.05 (+0.03) | 0.05 (+0.03) | 0.04 (+0.03) | 0.04 (+0.03) | 0.02 (+0.00) |
| **macro mean** | 0.56 (+0.10) | 0.63 (+0.12) | 0.47 (+0.05) | 0.48 (+0.10) | 0.61 (+0.12) | 0.64 (+0.01) |

Off-topic questions (20): 4.7 nodes listed on average in today's shape.


### M1c along the arrow only (out 0.3, two-way 0.3)

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 1.00 (+0.05) | 1.00 (+0.00) | 0.86 (+0.18) | 0.90 (+0.14) | 1.00 (+0.00) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.96 (-0.02) | 0.97 (-0.02) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.43 (+0.33) | 0.75 (+0.43) | 0.29 (+0.23) | 0.39 (+0.28) | 0.72 (+0.45) | 1.00 (+0.00) |
| topic (48) | 0.49 (+0.01) | 0.33 (-0.01) | 1.00 (+0.00) | 0.44 (-0.00) | 0.38 (+0.01) | 0.34 (-0.02) |
| hint (60) | 0.60 (+0.07) | 0.72 (+0.03) | 0.40 (+0.13) | 0.48 (+0.11) | 0.68 (+0.02) | 0.78 (-0.02) |
| hint2 (30) | 0.60 (+0.07) | 0.67 (+0.00) | 0.38 (+0.09) | 0.45 (+0.07) | 0.67 (+0.07) | 0.83 (+0.00) |
| needs (40) | 0.07 (+0.05) | 0.07 (+0.00) | 0.03 (+0.01) | 0.04 (+0.01) | 0.07 (+0.05) | 0.07 (+0.02) |
| related (48) | 0.12 (+0.10) | 0.11 (+0.10) | 0.14 (+0.12) | 0.10 (+0.09) | 0.13 (+0.11) | 0.08 (+0.06) |
| **macro mean** | 0.54 (+0.08) | 0.58 (+0.07) | 0.51 (+0.09) | 0.47 (+0.08) | 0.58 (+0.09) | 0.64 (+0.01) |

Off-topic questions (20): 4.5 nodes listed on average in today's shape.


### M1d against the arrow only (in 0.3, two-way 0.3)

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.88 (-0.07) | 1.00 (+0.00) | 0.42 (-0.25) | 0.56 (-0.19) | 1.00 (+0.00) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.99 (+0.01) | 0.99 (+0.01) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.10 (+0.00) | 0.32 (+0.00) | 0.05 (+0.00) | 0.11 (+0.00) | 0.27 (+0.00) | 1.00 (+0.00) |
| topic (48) | 0.73 (+0.25) | 0.63 (+0.29) | 1.00 (+0.00) | 0.69 (+0.25) | 0.65 (+0.28) | 0.47 (+0.11) |
| hint (60) | 0.40 (-0.13) | 0.68 (+0.00) | 0.27 (-0.01) | 0.36 (-0.01) | 0.63 (-0.03) | 0.82 (+0.02) |
| hint2 (30) | 0.30 (-0.23) | 0.67 (+0.00) | 0.15 (-0.15) | 0.27 (-0.12) | 0.53 (-0.07) | 0.70 (-0.13) |
| needs (40) | 0.03 (+0.00) | 0.05 (-0.02) | 0.01 (-0.00) | 0.02 (-0.01) | 0.03 (+0.00) | 0.05 (+0.00) |
| related (48) | 0.04 (+0.02) | 0.08 (+0.06) | 0.07 (+0.04) | 0.06 (+0.04) | 0.04 (+0.03) | 0.03 (+0.02) |
| **macro mean** | 0.43 (-0.02) | 0.55 (+0.04) | 0.37 (-0.05) | 0.38 (-0.00) | 0.52 (+0.03) | 0.63 (+0.00) |

Off-topic questions (20): 4.5 nodes listed on average in today's shape.


### M1e along 0.3 / against 0.1 / two-way 0.3

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 1.00 (+0.05) | 1.00 (+0.00) | 0.85 (+0.17) | 0.89 (+0.13) | 1.00 (+0.00) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.96 (-0.02) | 0.97 (-0.02) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.43 (+0.33) | 0.75 (+0.43) | 0.25 (+0.20) | 0.37 (+0.26) | 0.72 (+0.45) | 1.00 (+0.00) |
| topic (48) | 0.63 (+0.15) | 0.37 (+0.03) | 1.00 (+0.00) | 0.50 (+0.05) | 0.45 (+0.09) | 0.40 (+0.04) |
| hint (60) | 0.67 (+0.13) | 0.72 (+0.03) | 0.47 (+0.19) | 0.53 (+0.16) | 0.68 (+0.02) | 0.85 (+0.05) |
| hint2 (30) | 0.53 (+0.00) | 0.67 (+0.00) | 0.36 (+0.06) | 0.43 (+0.05) | 0.67 (+0.07) | 0.77 (-0.07) |
| needs (40) | 0.07 (+0.05) | 0.12 (+0.05) | 0.03 (+0.02) | 0.05 (+0.03) | 0.07 (+0.05) | 0.07 (+0.02) |
| related (48) | 0.07 (+0.05) | 0.10 (+0.09) | 0.10 (+0.08) | 0.08 (+0.07) | 0.10 (+0.08) | 0.05 (+0.03) |
| **macro mean** | 0.55 (+0.10) | 0.59 (+0.08) | 0.50 (+0.09) | 0.48 (+0.09) | 0.59 (+0.09) | 0.64 (+0.01) |

Off-topic questions (20): 4.7 nodes listed on average in today's shape.


### M1f along 0.3, two hops (decay 0.5)

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 1.00 (+0.05) | 1.00 (+0.00) | 0.86 (+0.18) | 0.90 (+0.14) | 1.00 (+0.00) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.96 (-0.02) | 0.97 (-0.02) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.43 (+0.33) | 0.75 (+0.43) | 0.29 (+0.23) | 0.39 (+0.28) | 0.72 (+0.45) | 1.00 (+0.00) |
| topic (48) | 0.46 (-0.02) | 0.32 (-0.02) | 1.00 (+0.00) | 0.43 (-0.01) | 0.37 (+0.01) | 0.32 (-0.04) |
| hint (60) | 0.60 (+0.07) | 0.72 (+0.03) | 0.39 (+0.12) | 0.47 (+0.10) | 0.67 (+0.00) | 0.78 (-0.02) |
| hint2 (30) | 0.60 (+0.07) | 0.67 (+0.00) | 0.38 (+0.09) | 0.45 (+0.07) | 0.67 (+0.07) | 0.83 (+0.00) |
| needs (40) | 0.07 (+0.05) | 0.50 (+0.42) | 0.08 (+0.07) | 0.17 (+0.15) | 0.30 (+0.27) | 0.07 (+0.02) |
| related (48) | 0.23 (+0.21) | 0.17 (+0.15) | 0.22 (+0.19) | 0.15 (+0.14) | 0.19 (+0.17) | 0.14 (+0.13) |
| **macro mean** | 0.55 (+0.09) | 0.64 (+0.13) | 0.52 (+0.11) | 0.49 (+0.10) | 0.61 (+0.12) | 0.64 (+0.01) |

Off-topic questions (20): 4.8 nodes listed on average in today's shape.


### M1g undirected 0.3, two hops (decay 0.5)

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 1.00 (+0.05) | 1.00 (+0.00) | 0.80 (+0.12) | 0.85 (+0.09) | 1.00 (+0.00) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.97 (-0.02) | 0.98 (-0.01) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.45 (+0.35) | 0.75 (+0.43) | 0.17 (+0.12) | 0.31 (+0.20) | 0.72 (+0.45) | 1.00 (+0.00) |
| topic (48) | 0.89 (+0.41) | 0.75 (+0.41) | 1.00 (+0.00) | 0.81 (+0.37) | 0.83 (+0.46) | 0.56 (+0.20) |
| hint (60) | 0.67 (+0.13) | 0.72 (+0.03) | 0.38 (+0.10) | 0.46 (+0.09) | 0.67 (+0.00) | 0.85 (+0.05) |
| hint2 (30) | 0.47 (-0.07) | 0.67 (+0.00) | 0.34 (+0.04) | 0.41 (+0.03) | 0.60 (+0.00) | 0.70 (-0.13) |
| needs (40) | 0.07 (+0.05) | 0.55 (+0.48) | 0.08 (+0.07) | 0.19 (+0.16) | 0.30 (+0.27) | 0.07 (+0.02) |
| related (48) | 0.02 (+0.01) | 0.03 (+0.01) | 0.04 (+0.01) | 0.02 (+0.01) | 0.02 (+0.01) | 0.02 (+0.00) |
| **macro mean** | 0.57 (+0.12) | 0.68 (+0.17) | 0.47 (+0.06) | 0.50 (+0.12) | 0.64 (+0.15) | 0.65 (+0.02) |

Off-topic questions (20): 4.8 nodes listed on average in today's shape.


### M1 weight sensitivity: macro-mean MRR (class min / max change against the baseline), edges may add nodes, one hop

| along w | against w | two-way w | macro MRR | worst class change | best class change | macro r@5 |
|---|---|---|---|---|---|---|
| 0 | 0 | 0.3 | 0.431 | +0.00 | +0.13 | 0.464 |
| 0 | 0.1 | 0.3 | 0.418 | -0.08 | +0.09 | 0.465 |
| 0 | 0.3 | 0.3 | 0.370 | -0.25 | +0.04 | 0.435 |
| 0 | 0.5 | 0.3 | 0.345 | -0.35 | +0.01 | 0.452 |
| 0.1 | 0 | 0.3 | 0.451 | -0.01 | +0.12 | 0.492 |
| 0.1 | 0.1 | 0.3 | 0.451 | +0.00 | +0.15 | 0.499 |
| 0.1 | 0.3 | 0.3 | 0.404 | -0.13 | +0.09 | 0.494 |
| 0.1 | 0.5 | 0.3 | 0.370 | -0.24 | +0.03 | 0.489 |
| 0.3 | 0 | 0.3 | 0.507 | -0.02 | +0.23 | 0.540 |
| 0.3 | 0.1 | 0.3 | 0.502 | -0.02 | +0.20 | 0.551 |
| 0.3 | 0.3 | 0.3 | 0.469 | -0.02 | +0.17 | 0.556 |
| 0.3 | 0.5 | 0.3 | 0.429 | -0.08 | +0.12 | 0.568 |
| 0.5 | 0 | 0.3 | 0.545 | -0.18 | +0.47 | 0.648 |
| 0.5 | 0.1 | 0.3 | 0.544 | -0.13 | +0.45 | 0.656 |
| 0.5 | 0.3 | 0.3 | 0.535 | -0.12 | +0.45 | 0.656 |
| 0.5 | 0.5 | 0.3 | 0.529 | -0.06 | +0.45 | 0.671 |
| 1 | 0 | 0.3 | 0.546 | -0.51 | +0.78 | 0.744 |
| 1 | 0.1 | 0.3 | 0.546 | -0.51 | +0.78 | 0.753 |
| 1 | 0.3 | 0.3 | 0.539 | -0.50 | +0.78 | 0.728 |
| 1 | 0.5 | 0.3 | 0.534 | -0.50 | +0.78 | 0.735 |

## M2 Scored context expansion: the five best stay, edges only compete for the remaining slots


### M2a all edges, undirected 0.5

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.95 (+0.00) | 1.00 (+0.00) | 0.68 (-0.00) | 0.76 (-0.00) | 1.00 (+0.00) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.98 (+0.00) | 0.99 (+0.00) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.10 (+0.00) | 0.90 (+0.58) | 0.14 (+0.09) | 0.31 (+0.20) | 0.78 (+0.52) | 1.00 (+0.00) |
| topic (48) | 0.48 (+0.00) | 0.57 (+0.22) | 1.00 (+0.00) | 0.60 (+0.16) | 0.56 (+0.20) | 0.36 (+0.00) |
| hint (60) | 0.53 (+0.00) | 0.88 (+0.20) | 0.30 (+0.03) | 0.44 (+0.07) | 0.82 (+0.15) | 0.80 (+0.00) |
| hint2 (30) | 0.53 (+0.00) | 0.83 (+0.17) | 0.32 (+0.02) | 0.44 (+0.05) | 0.73 (+0.13) | 0.83 (+0.00) |
| needs (40) | 0.03 (+0.00) | 0.93 (+0.85) | 0.12 (+0.11) | 0.30 (+0.27) | 0.78 (+0.75) | 0.05 (+0.00) |
| related (48) | 0.02 (+0.00) | 0.19 (+0.17) | 0.12 (+0.10) | 0.13 (+0.11) | 0.08 (+0.06) | 0.02 (+0.00) |
| **macro mean** | 0.45 (+0.00) | 0.79 (+0.27) | 0.46 (+0.04) | 0.50 (+0.11) | 0.72 (+0.23) | 0.63 (+0.00) |

Off-topic questions (20): 4.8 nodes listed on average in today's shape.


### M2b along the arrow only (0.5)

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.95 (+0.00) | 1.00 (+0.00) | 0.68 (-0.00) | 0.76 (-0.00) | 1.00 (+0.00) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.98 (+0.00) | 0.99 (+0.00) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.10 (+0.00) | 0.90 (+0.58) | 0.14 (+0.09) | 0.31 (+0.20) | 0.78 (+0.52) | 1.00 (+0.00) |
| topic (48) | 0.48 (+0.00) | 0.32 (-0.03) | 1.00 (+0.00) | 0.42 (-0.02) | 0.34 (-0.03) | 0.36 (+0.00) |
| hint (60) | 0.53 (+0.00) | 0.87 (+0.18) | 0.30 (+0.03) | 0.43 (+0.06) | 0.80 (+0.13) | 0.80 (+0.00) |
| hint2 (30) | 0.53 (+0.00) | 0.83 (+0.17) | 0.32 (+0.02) | 0.44 (+0.05) | 0.73 (+0.13) | 0.83 (+0.00) |
| needs (40) | 0.03 (+0.00) | 0.95 (+0.88) | 0.13 (+0.12) | 0.31 (+0.29) | 0.85 (+0.82) | 0.05 (+0.00) |
| related (48) | 0.02 (+0.00) | 0.21 (+0.19) | 0.17 (+0.14) | 0.16 (+0.14) | 0.26 (+0.24) | 0.02 (+0.00) |
| **macro mean** | 0.45 (+0.00) | 0.76 (+0.25) | 0.47 (+0.05) | 0.48 (+0.09) | 0.72 (+0.23) | 0.63 (+0.00) |

Off-topic questions (20): 4.5 nodes listed on average in today's shape.


### M2c against the arrow only (0.5)

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.95 (+0.00) | 1.00 (+0.00) | 0.68 (+0.00) | 0.76 (+0.00) | 1.00 (+0.00) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.98 (+0.00) | 0.99 (+0.00) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.10 (+0.00) | 0.32 (+0.00) | 0.05 (+0.00) | 0.11 (+0.00) | 0.27 (+0.00) | 1.00 (+0.00) |
| topic (48) | 0.48 (+0.00) | 0.54 (+0.20) | 1.00 (+0.00) | 0.58 (+0.13) | 0.45 (+0.09) | 0.36 (+0.00) |
| hint (60) | 0.53 (+0.00) | 0.68 (+0.00) | 0.27 (+0.00) | 0.37 (+0.00) | 0.67 (+0.00) | 0.80 (+0.00) |
| hint2 (30) | 0.53 (+0.00) | 0.67 (+0.00) | 0.29 (+0.00) | 0.38 (+0.00) | 0.60 (+0.00) | 0.83 (+0.00) |
| needs (40) | 0.03 (+0.00) | 0.07 (+0.00) | 0.01 (+0.00) | 0.03 (+0.00) | 0.03 (+0.00) | 0.05 (+0.00) |
| related (48) | 0.02 (+0.00) | 0.20 (+0.19) | 0.15 (+0.12) | 0.15 (+0.13) | 0.23 (+0.22) | 0.02 (+0.00) |
| **macro mean** | 0.45 (+0.00) | 0.56 (+0.05) | 0.43 (+0.02) | 0.42 (+0.03) | 0.53 (+0.04) | 0.63 (+0.00) |

Off-topic questions (20): 4.5 nodes listed on average in today's shape.


## M3 Edge label and peer title added to the node's indexed text

Text indexed: plain 124939 bytes; out and two-way edges 158860 bytes (+27.2%); all edges 198250 bytes (+58.7%); all edges, own first 197457 bytes (+58.0%). Every node is re-embedded when it changes, and a node's text now also changes when a peer's title changes.
Average degree 2.22; a title edit re-embeds the node and, with M3, its 2.2 neighbours on average (topics: up to all their facts, capped at 8 mentions each).

### M3a own outgoing and two-way edges

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.95 (+0.00) | 0.98 (-0.02) | 0.65 (-0.03) | 0.73 (-0.02) | 0.98 (-0.02) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.98 (+0.00) | 0.99 (+0.00) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.12 (+0.02) | 0.32 (+0.00) | 0.06 (+0.00) | 0.11 (+0.00) | 0.25 (-0.02) | 1.00 (+0.00) |
| topic (48) | 0.70 (+0.22) | 0.61 (+0.27) | 1.00 (+0.00) | 0.68 (+0.23) | 0.64 (+0.27) | 0.46 (+0.10) |
| hint (60) | 0.87 (+0.33) | 0.95 (+0.27) | 0.84 (+0.56) | 0.86 (+0.49) | 0.95 (+0.28) | 0.92 (+0.12) |
| hint2 (30) | 0.50 (-0.03) | 0.67 (+0.00) | 0.43 (+0.13) | 0.48 (+0.10) | 0.67 (+0.07) | 0.83 (+0.00) |
| needs (40) | 0.05 (+0.03) | 0.10 (+0.03) | 0.02 (+0.00) | 0.03 (+0.01) | 0.07 (+0.05) | 0.05 (+0.00) |
| related (48) | 0.15 (+0.14) | 0.15 (+0.13) | 0.27 (+0.25) | 0.14 (+0.13) | 0.16 (+0.15) | 0.10 (+0.08) |
| **macro mean** | 0.54 (+0.09) | 0.60 (+0.08) | 0.53 (+0.12) | 0.50 (+0.12) | 0.59 (+0.10) | 0.67 (+0.04) |

Off-topic questions (20): 5.5 nodes listed on average in today's shape.


### M3b all edges, both ends (incoming edges listed in edge order)

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.95 (+0.00) | 0.98 (-0.02) | 0.66 (-0.02) | 0.74 (-0.02) | 0.98 (-0.02) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.99 (+0.01) | 0.99 (+0.01) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.10 (+0.00) | 0.40 (+0.08) | 0.06 (+0.01) | 0.14 (+0.03) | 0.28 (+0.02) | 1.00 (+0.00) |
| topic (48) | 0.70 (+0.23) | 0.62 (+0.28) | 1.00 (+0.00) | 0.68 (+0.23) | 0.64 (+0.27) | 0.46 (+0.10) |
| hint (60) | 0.92 (+0.38) | 0.97 (+0.28) | 0.85 (+0.58) | 0.88 (+0.51) | 0.97 (+0.30) | 0.98 (+0.18) |
| hint2 (30) | 0.53 (+0.00) | 0.63 (-0.03) | 0.44 (+0.14) | 0.48 (+0.10) | 0.60 (+0.00) | 0.83 (+0.00) |
| needs (40) | 0.72 (+0.70) | 0.90 (+0.83) | 0.23 (+0.22) | 0.39 (+0.36) | 0.90 (+0.88) | 0.72 (+0.67) |
| related (48) | 0.00 (-0.02) | 0.00 (-0.02) | 0.00 (-0.02) | 0.00 (-0.01) | 0.00 (-0.02) | 0.01 (-0.01) |
| **macro mean** | 0.62 (+0.16) | 0.69 (+0.17) | 0.53 (+0.11) | 0.54 (+0.15) | 0.67 (+0.18) | 0.75 (+0.12) |

Off-topic questions (20): 5.2 nodes listed on average in today's shape.


### M3d all edges, both ends, own and two-way edges first

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.95 (+0.00) | 0.98 (-0.02) | 0.64 (-0.04) | 0.72 (-0.04) | 0.98 (-0.02) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.99 (+0.01) | 0.99 (+0.01) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.12 (+0.02) | 0.37 (+0.05) | 0.06 (+0.01) | 0.13 (+0.02) | 0.28 (+0.02) | 1.00 (+0.00) |
| topic (48) | 0.71 (+0.23) | 0.61 (+0.26) | 1.00 (+0.00) | 0.67 (+0.23) | 0.63 (+0.26) | 0.46 (+0.10) |
| hint (60) | 0.92 (+0.38) | 0.97 (+0.28) | 0.85 (+0.58) | 0.88 (+0.51) | 0.95 (+0.28) | 0.98 (+0.18) |
| hint2 (30) | 0.53 (+0.00) | 0.63 (-0.03) | 0.44 (+0.14) | 0.48 (+0.10) | 0.60 (+0.00) | 0.83 (+0.00) |
| needs (40) | 0.78 (+0.75) | 0.95 (+0.88) | 0.25 (+0.24) | 0.42 (+0.39) | 0.93 (+0.90) | 0.78 (+0.72) |
| related (48) | 0.09 (+0.07) | 0.13 (+0.11) | 0.18 (+0.15) | 0.11 (+0.09) | 0.14 (+0.12) | 0.06 (+0.04) |
| **macro mean** | 0.64 (+0.18) | 0.70 (+0.19) | 0.55 (+0.14) | 0.55 (+0.16) | 0.69 (+0.20) | 0.76 (+0.13) |

Off-topic questions (20): 5.2 nodes listed on average in today's shape.


### M3c own-edge text plus M1c (along the arrow 0.3)

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.98 (+0.03) | 1.00 (+0.00) | 0.84 (+0.16) | 0.88 (+0.12) | 1.00 (+0.00) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.96 (-0.02) | 0.97 (-0.02) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.48 (+0.38) | 0.78 (+0.47) | 0.28 (+0.23) | 0.40 (+0.28) | 0.77 (+0.50) | 1.00 (+0.00) |
| topic (48) | 0.70 (+0.22) | 0.59 (+0.25) | 1.00 (+0.00) | 0.66 (+0.21) | 0.62 (+0.26) | 0.44 (+0.09) |
| hint (60) | 0.93 (+0.40) | 0.95 (+0.27) | 0.89 (+0.61) | 0.90 (+0.53) | 0.95 (+0.28) | 0.95 (+0.15) |
| hint2 (30) | 0.63 (+0.10) | 0.67 (+0.00) | 0.47 (+0.18) | 0.52 (+0.14) | 0.67 (+0.07) | 0.83 (+0.00) |
| needs (40) | 0.07 (+0.05) | 0.12 (+0.05) | 0.03 (+0.02) | 0.05 (+0.03) | 0.10 (+0.08) | 0.07 (+0.02) |
| related (48) | 0.25 (+0.23) | 0.15 (+0.13) | 0.36 (+0.34) | 0.17 (+0.15) | 0.19 (+0.17) | 0.15 (+0.14) |
| **macro mean** | 0.63 (+0.18) | 0.66 (+0.15) | 0.60 (+0.19) | 0.57 (+0.18) | 0.66 (+0.17) | 0.68 (+0.05) |

Off-topic questions (20): 5.8 nodes listed on average in today's shape.


### M3e both-end text (own edges first) plus M1c (along the arrow 0.3)

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 1.00 (+0.05) | 1.00 (+0.00) | 0.79 (+0.11) | 0.84 (+0.09) | 1.00 (+0.00) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.96 (-0.02) | 0.97 (-0.02) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.50 (+0.40) | 0.77 (+0.45) | 0.33 (+0.28) | 0.43 (+0.32) | 0.75 (+0.48) | 1.00 (+0.00) |
| topic (48) | 0.71 (+0.23) | 0.59 (+0.25) | 1.00 (+0.00) | 0.66 (+0.21) | 0.62 (+0.26) | 0.45 (+0.09) |
| hint (60) | 0.97 (+0.43) | 0.97 (+0.28) | 0.88 (+0.61) | 0.90 (+0.53) | 0.97 (+0.30) | 0.98 (+0.18) |
| hint2 (30) | 0.57 (+0.03) | 0.63 (-0.03) | 0.43 (+0.13) | 0.48 (+0.09) | 0.63 (+0.03) | 0.77 (-0.07) |
| needs (40) | 0.90 (+0.88) | 1.00 (+0.93) | 0.35 (+0.34) | 0.51 (+0.48) | 1.00 (+0.97) | 0.90 (+0.85) |
| related (48) | 0.20 (+0.18) | 0.13 (+0.11) | 0.29 (+0.26) | 0.13 (+0.12) | 0.16 (+0.14) | 0.12 (+0.11) |
| **macro mean** | 0.73 (+0.28) | 0.76 (+0.25) | 0.63 (+0.21) | 0.62 (+0.23) | 0.77 (+0.27) | 0.78 (+0.15) |

Off-topic questions (20): 5.4 nodes listed on average in today's shape.


## M6 Boost and fill together: candidates are boosted by neighbours, nodes reached only through an edge fill the slots after the five best


### M6a along the arrow (0.4), one hop

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 1.00 (+0.05) | 1.00 (+0.00) | 0.91 (+0.23) | 0.93 (+0.17) | 1.00 (+0.00) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.88 (-0.11) | 0.91 (-0.08) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.30 (+0.20) | 0.75 (+0.43) | 0.31 (+0.25) | 0.41 (+0.29) | 0.72 (+0.45) | 1.00 (+0.00) |
| topic (48) | 0.53 (+0.05) | 0.32 (-0.02) | 1.00 (+0.00) | 0.45 (+0.00) | 0.37 (+0.01) | 0.36 (+0.01) |
| hint (60) | 0.60 (+0.07) | 0.73 (+0.05) | 0.40 (+0.12) | 0.48 (+0.11) | 0.70 (+0.03) | 0.78 (-0.02) |
| hint2 (30) | 0.60 (+0.07) | 0.67 (+0.00) | 0.38 (+0.09) | 0.45 (+0.07) | 0.67 (+0.07) | 0.83 (+0.00) |
| needs (40) | 0.07 (+0.05) | 0.80 (+0.73) | 0.12 (+0.11) | 0.27 (+0.24) | 0.60 (+0.57) | 0.07 (+0.02) |
| related (48) | 0.02 (+0.00) | 0.19 (+0.17) | 0.16 (+0.14) | 0.15 (+0.13) | 0.21 (+0.20) | 0.02 (+0.00) |
| **macro mean** | 0.52 (+0.06) | 0.68 (+0.17) | 0.52 (+0.10) | 0.51 (+0.12) | 0.66 (+0.17) | 0.63 (+0.00) |

Off-topic questions (20): 4.5 nodes listed on average in today's shape.


### M6b along 0.4 / against 0.1, one hop

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 1.00 (+0.05) | 1.00 (+0.00) | 0.88 (+0.20) | 0.91 (+0.15) | 1.00 (+0.00) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.89 (-0.09) | 0.92 (-0.07) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.30 (+0.20) | 0.75 (+0.43) | 0.31 (+0.25) | 0.41 (+0.29) | 0.72 (+0.45) | 1.00 (+0.00) |
| topic (48) | 0.64 (+0.16) | 0.39 (+0.04) | 1.00 (+0.00) | 0.51 (+0.07) | 0.46 (+0.09) | 0.41 (+0.05) |
| hint (60) | 0.67 (+0.13) | 0.73 (+0.05) | 0.44 (+0.16) | 0.51 (+0.14) | 0.70 (+0.03) | 0.85 (+0.05) |
| hint2 (30) | 0.53 (+0.00) | 0.67 (+0.00) | 0.37 (+0.07) | 0.44 (+0.06) | 0.67 (+0.07) | 0.77 (-0.07) |
| needs (40) | 0.07 (+0.05) | 0.80 (+0.73) | 0.12 (+0.11) | 0.27 (+0.24) | 0.60 (+0.57) | 0.07 (+0.02) |
| related (48) | 0.01 (-0.00) | 0.18 (+0.16) | 0.15 (+0.12) | 0.13 (+0.12) | 0.19 (+0.18) | 0.01 (-0.01) |
| **macro mean** | 0.53 (+0.07) | 0.69 (+0.18) | 0.52 (+0.10) | 0.51 (+0.12) | 0.67 (+0.17) | 0.64 (+0.01) |

Off-topic questions (20): 4.8 nodes listed on average in today's shape.


### M6c undirected 0.4, one hop

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 1.00 (+0.05) | 1.00 (+0.00) | 0.86 (+0.18) | 0.89 (+0.14) | 1.00 (+0.00) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.97 (-0.02) | 0.98 (-0.01) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.30 (+0.20) | 0.75 (+0.43) | 0.31 (+0.25) | 0.41 (+0.29) | 0.72 (+0.45) | 1.00 (+0.00) |
| topic (48) | 0.64 (+0.16) | 0.65 (+0.31) | 1.00 (+0.00) | 0.70 (+0.26) | 0.66 (+0.30) | 0.41 (+0.05) |
| hint (60) | 0.65 (+0.12) | 0.75 (+0.07) | 0.45 (+0.18) | 0.52 (+0.15) | 0.70 (+0.03) | 0.85 (+0.05) |
| hint2 (30) | 0.50 (-0.03) | 0.67 (+0.00) | 0.33 (+0.04) | 0.41 (+0.03) | 0.60 (+0.00) | 0.73 (-0.10) |
| needs (40) | 0.07 (+0.05) | 0.65 (+0.58) | 0.10 (+0.09) | 0.22 (+0.19) | 0.42 (+0.40) | 0.07 (+0.02) |
| related (48) | 0.01 (-0.00) | 0.11 (+0.09) | 0.08 (+0.06) | 0.07 (+0.06) | 0.04 (+0.03) | 0.01 (-0.01) |
| **macro mean** | 0.52 (+0.07) | 0.70 (+0.18) | 0.51 (+0.10) | 0.53 (+0.14) | 0.64 (+0.15) | 0.63 (+0.00) |

Off-topic questions (20): 4.8 nodes listed on average in today's shape.


### M6d against the arrow only (0.4), one hop

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.87 (-0.08) | 1.00 (+0.00) | 0.40 (-0.28) | 0.54 (-0.21) | 1.00 (+0.00) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.99 (+0.01) | 0.99 (+0.01) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.10 (+0.00) | 0.32 (+0.00) | 0.05 (+0.00) | 0.11 (+0.00) | 0.27 (+0.00) | 1.00 (+0.00) |
| topic (48) | 0.63 (+0.15) | 0.75 (+0.40) | 1.00 (+0.00) | 0.77 (+0.32) | 0.72 (+0.35) | 0.41 (+0.05) |
| hint (60) | 0.40 (-0.13) | 0.68 (+0.00) | 0.24 (-0.04) | 0.34 (-0.03) | 0.63 (-0.03) | 0.82 (+0.02) |
| hint2 (30) | 0.30 (-0.23) | 0.67 (+0.00) | 0.15 (-0.15) | 0.27 (-0.12) | 0.53 (-0.07) | 0.70 (-0.13) |
| needs (40) | 0.03 (+0.00) | 0.05 (-0.02) | 0.01 (-0.00) | 0.02 (-0.01) | 0.03 (+0.00) | 0.05 (+0.00) |
| related (48) | 0.00 (-0.01) | 0.00 (-0.02) | 0.00 (-0.02) | 0.00 (-0.01) | 0.00 (-0.01) | 0.01 (-0.01) |
| **macro mean** | 0.42 (-0.04) | 0.56 (+0.05) | 0.35 (-0.06) | 0.38 (-0.01) | 0.52 (+0.03) | 0.62 (-0.01) |

Off-topic questions (20): 4.5 nodes listed on average in today's shape.


### M6e along the arrow (0.4), two hops (decay 0.5)

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 1.00 (+0.05) | 1.00 (+0.00) | 0.90 (+0.22) | 0.92 (+0.17) | 1.00 (+0.00) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.88 (-0.11) | 0.91 (-0.08) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.30 (+0.20) | 0.77 (+0.45) | 0.31 (+0.25) | 0.41 (+0.30) | 0.72 (+0.45) | 1.00 (+0.00) |
| topic (48) | 0.54 (+0.06) | 0.33 (-0.02) | 1.00 (+0.00) | 0.45 (+0.01) | 0.38 (+0.02) | 0.36 (+0.01) |
| hint (60) | 0.60 (+0.07) | 0.73 (+0.05) | 0.38 (+0.11) | 0.47 (+0.10) | 0.68 (+0.02) | 0.78 (-0.02) |
| hint2 (30) | 0.60 (+0.07) | 0.67 (+0.00) | 0.38 (+0.09) | 0.45 (+0.07) | 0.67 (+0.07) | 0.83 (+0.00) |
| needs (40) | 0.07 (+0.05) | 0.90 (+0.83) | 0.14 (+0.13) | 0.31 (+0.28) | 0.80 (+0.78) | 0.07 (+0.02) |
| related (48) | 0.02 (+0.00) | 0.21 (+0.19) | 0.18 (+0.16) | 0.16 (+0.15) | 0.26 (+0.24) | 0.02 (+0.00) |
| **macro mean** | 0.52 (+0.06) | 0.70 (+0.19) | 0.52 (+0.11) | 0.51 (+0.12) | 0.69 (+0.20) | 0.63 (+0.00) |

Off-topic questions (20): 4.8 nodes listed on average in today's shape.


### M6f both-end text (own edges first) plus M6a

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.98 (+0.03) | 1.00 (+0.00) | 0.85 (+0.17) | 0.89 (+0.13) | 1.00 (+0.00) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.90 (-0.08) | 0.93 (-0.06) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.37 (+0.27) | 0.77 (+0.45) | 0.35 (+0.30) | 0.45 (+0.33) | 0.75 (+0.48) | 1.00 (+0.00) |
| topic (48) | 0.72 (+0.24) | 0.58 (+0.24) | 0.99 (-0.01) | 0.65 (+0.21) | 0.61 (+0.25) | 0.46 (+0.10) |
| hint (60) | 0.97 (+0.43) | 0.97 (+0.28) | 0.92 (+0.64) | 0.93 (+0.56) | 0.97 (+0.30) | 0.98 (+0.18) |
| hint2 (30) | 0.57 (+0.03) | 0.63 (-0.03) | 0.43 (+0.13) | 0.48 (+0.09) | 0.63 (+0.03) | 0.77 (-0.07) |
| needs (40) | 0.93 (+0.90) | 1.00 (+0.93) | 0.36 (+0.35) | 0.52 (+0.49) | 1.00 (+0.97) | 0.93 (+0.88) |
| related (48) | 0.25 (+0.23) | 0.13 (+0.11) | 0.31 (+0.29) | 0.14 (+0.13) | 0.16 (+0.14) | 0.16 (+0.14) |
| **macro mean** | 0.72 (+0.27) | 0.76 (+0.25) | 0.64 (+0.22) | 0.62 (+0.24) | 0.77 (+0.27) | 0.79 (+0.15) |

Off-topic questions (20): 5.5 nodes listed on average in today's shape.


## M5 `follow` labels and `depth` given by the caller (oracle: the right labels for each class)


### M5a boost along and against the named labels (queries with no useful label get no layer)

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.95 (+0.00) | 1.00 (+0.00) | 0.68 (+0.00) | 0.76 (+0.00) | 1.00 (+0.00) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.98 (+0.00) | 0.99 (+0.00) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.43 (+0.33) | 0.75 (+0.43) | 0.17 (+0.12) | 0.31 (+0.20) | 0.72 (+0.45) | 1.00 (+0.00) |
| topic (48) | 0.84 (+0.36) | 0.78 (+0.44) | 1.00 (+0.00) | 0.82 (+0.37) | 0.78 (+0.42) | 0.54 (+0.18) |
| hint (60) | 0.60 (+0.07) | 0.68 (+0.00) | 0.42 (+0.15) | 0.48 (+0.11) | 0.67 (+0.00) | 0.83 (+0.03) |
| hint2 (30) | 0.53 (+0.00) | 0.67 (+0.00) | 0.29 (+0.00) | 0.38 (+0.00) | 0.60 (+0.00) | 0.83 (+0.00) |
| needs (40) | 0.10 (+0.08) | 0.17 (+0.10) | 0.04 (+0.03) | 0.07 (+0.05) | 0.15 (+0.12) | 0.10 (+0.05) |
| related (48) | 0.09 (+0.07) | 0.18 (+0.16) | 0.14 (+0.12) | 0.14 (+0.13) | 0.18 (+0.17) | 0.06 (+0.04) |
| **macro mean** | 0.57 (+0.11) | 0.65 (+0.14) | 0.47 (+0.05) | 0.49 (+0.11) | 0.64 (+0.14) | 0.67 (+0.04) |

Off-topic questions (20): 4.3 nodes listed on average in today's shape.


### M5b fill the slots after the five best from the named labels

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.95 (+0.00) | 1.00 (+0.00) | 0.68 (+0.00) | 0.76 (+0.00) | 1.00 (+0.00) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.98 (+0.00) | 0.99 (+0.00) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.10 (+0.00) | 0.90 (+0.58) | 0.14 (+0.09) | 0.31 (+0.20) | 0.78 (+0.52) | 1.00 (+0.00) |
| topic (48) | 0.48 (+0.00) | 0.74 (+0.39) | 1.00 (+0.00) | 0.72 (+0.28) | 0.67 (+0.30) | 0.36 (+0.00) |
| hint (60) | 0.53 (+0.00) | 0.68 (+0.00) | 0.27 (+0.00) | 0.37 (+0.00) | 0.67 (+0.00) | 0.80 (+0.00) |
| hint2 (30) | 0.53 (+0.00) | 0.67 (+0.00) | 0.29 (+0.00) | 0.38 (+0.00) | 0.60 (+0.00) | 0.83 (+0.00) |
| needs (40) | 0.03 (+0.00) | 0.97 (+0.90) | 0.15 (+0.14) | 0.33 (+0.31) | 0.90 (+0.88) | 0.05 (+0.00) |
| related (48) | 0.02 (+0.00) | 0.21 (+0.19) | 0.17 (+0.14) | 0.16 (+0.14) | 0.26 (+0.24) | 0.02 (+0.00) |
| **macro mean** | 0.45 (+0.00) | 0.77 (+0.26) | 0.46 (+0.05) | 0.50 (+0.12) | 0.73 (+0.24) | 0.63 (+0.00) |

Off-topic questions (20): 4.3 nodes listed on average in today's shape.


## M4 Grouping: each of the five best returned with its edges (label, direction, peer id and title)

The peers are listed inside the hit, not as extra hits. Coverage = share of the answer present in the five hits or their listed peers (up to four peers per hit), against r@10 of the plain list, which spends ten slots.

| class (n) | r@10 plain | coverage, five hits + peers | listed entries (hits + peers) | peers only that were relevant |
|---|---|---|---|---|
| fact (60) | 1.00 | 1.00 | 14.8 | 0.05 |
| claim (60) | 1.00 | 1.00 | 10.6 | 0.00 |
| claimlike (60) | 0.32 | 1.00 | 10.2 | 0.90 |
| topic (48) | 0.34 | 0.68 | 18.1 | 0.44 |
| hint (60) | 0.68 | 0.82 | 13.5 | 0.28 |
| hint2 (30) | 0.67 | 0.90 | 13.2 | 0.37 |
| needs (40) | 0.07 | 0.97 | 15.7 | 0.95 |
| related (48) | 0.02 | 0.03 | 18.2 | 0.02 |

## Cost

Per query on 970 nodes: lexical + vector scan + fusion 28.05 ms (the lexical scorer reads every node); the edge layer itself 0.0018 ms on an in-memory adjacency; `Store::graph_neighbors` for the candidates of one query (point reads through the adjacency table, one hop, parents and claims only) 34.54 ms. A store-backed labelled adjacency would cost about the latter per hop.
Vector index: 970 vectors in every variant (every node embedded); M3 changes the text of 970 of them.

Total run time 1307.1917951s.


---

# Appendix B: label ablation (seed A)

# Label ablation (seed 0x70660001)

| class (n) | plain MRR / r@10 | with labels MRR / r@10 | without labels MRR / r@10 |
|---|---|---|---|
| fact (60) | 0.68 / 1.00 | 0.64 / 0.98 | 0.64 / 0.98 |
| claim (60) | 0.98 / 1.00 | 0.99 / 1.00 | 0.99 / 1.00 |
| claimlike (60) | 0.05 / 0.32 | 0.06 / 0.37 | 0.04 / 0.28 |
| topic (48) | 1.00 / 0.34 | 1.00 / 0.61 | 1.00 / 0.61 |
| hint (60) | 0.27 / 0.68 | 0.85 / 0.97 | 0.82 / 0.92 |
| hint2 (30) | 0.29 / 0.67 | 0.44 / 0.63 | 0.39 / 0.70 |
| needs (40) | 0.01 / 0.07 | 0.25 / 0.95 | 0.18 / 0.68 |
| related (48) | 0.02 / 0.02 | 0.18 / 0.13 | 0.03 / 0.02 |
| **macro mean** | 0.415 / 0.513 | 0.551 / 0.704 | 0.511 / 0.649 |


---

# Appendix C: complete output of the seed B run (7066002); a different corpus from the same generator

# Edge-aware search spike (T066): measurements

Corpus hash b97161449236436d (seed 0x6bd192). 24 topics, 384 facts, 581 claims, 1088 edges (384 `about`, 581 `backs`, 99 `needs`, 24 `related`).
Queries: claim 60, claimlike 60, fact 60, hint 60, hint2 30, needs 40, offtopic 20, related 48, topic 48.

Baseline check: the layered ranker with no layer matches `hybrid_search_with` on 426 of 426 queries.

## M0 Baseline: shipped hybrid scoring, no edges

Top-10 lexical and vector hits fused by `fuse_scores` (vector weight 1, lexical 0.6, lexical gate 0.5, floor 0.60), every node embedded; the list is the 10 best by score. `r@8 of the list` is the first eight of the ranked list; `answer in today's 8` is today's shape (five seeds, then `expand_one_hop` adds the parent facts of claims and the first claims of facts up to eight), computed from the same ranked list.
### M0 baseline

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.90 | 0.95 | 0.70 | 0.76 | 0.95 | 1.00 |
| claim (60) | 1.00 | 1.00 | 0.97 | 0.98 | 1.00 | 1.00 |
| claimlike (60) | 0.13 | 0.42 | 0.07 | 0.15 | 0.38 | 1.00 |
| topic (48) | 0.48 | 0.34 | 1.00 | 0.44 | 0.38 | 0.34 |
| hint (60) | 0.43 | 0.67 | 0.32 | 0.40 | 0.53 | 0.75 |
| hint2 (30) | 0.43 | 0.70 | 0.23 | 0.34 | 0.60 | 0.80 |
| needs (40) | 0.03 | 0.05 | 0.01 | 0.02 | 0.05 | 0.03 |
| related (48) | 0.02 | 0.02 | 0.03 | 0.02 | 0.02 | 0.02 |
| **macro mean** | 0.43 | 0.52 | 0.42 | 0.39 | 0.49 | 0.62 |

Off-topic questions (20): 5.2 nodes listed on average in today's shape.


## M1 Neighbour score propagation (boost candidates, one hop)


### M1a undirected 0.3, candidates only

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.95 (+0.05) | 0.95 (+0.00) | 0.81 (+0.11) | 0.85 (+0.08) | 0.95 (+0.00) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.95 (-0.02) | 0.96 (-0.01) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.33 (+0.20) | 0.43 (+0.02) | 0.12 (+0.05) | 0.20 (+0.05) | 0.43 (+0.05) | 1.00 (+0.00) |
| topic (48) | 0.60 (+0.12) | 0.34 (+0.00) | 1.00 (+0.00) | 0.48 (+0.04) | 0.42 (+0.05) | 0.39 (+0.04) |
| hint (60) | 0.57 (+0.13) | 0.67 (+0.00) | 0.43 (+0.10) | 0.48 (+0.08) | 0.65 (+0.12) | 0.78 (+0.03) |
| hint2 (30) | 0.57 (+0.13) | 0.70 (+0.00) | 0.36 (+0.12) | 0.44 (+0.10) | 0.67 (+0.07) | 0.80 (+0.00) |
| needs (40) | 0.03 (+0.00) | 0.05 (+0.00) | 0.01 (+0.00) | 0.02 (+0.00) | 0.05 (+0.00) | 0.03 (+0.00) |
| related (48) | 0.02 (-0.01) | 0.02 (+0.00) | 0.02 (-0.01) | 0.02 (-0.00) | 0.02 (-0.01) | 0.01 (-0.01) |
| **macro mean** | 0.51 (+0.08) | 0.52 (+0.00) | 0.46 (+0.05) | 0.43 (+0.04) | 0.52 (+0.03) | 0.63 (+0.01) |

Off-topic questions (20): 5.2 nodes listed on average in today's shape.


### M1b undirected 0.3, edges may add nodes

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.98 (+0.08) | 0.98 (+0.03) | 0.82 (+0.12) | 0.86 (+0.10) | 0.98 (+0.03) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.95 (-0.02) | 0.96 (-0.01) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.38 (+0.25) | 0.78 (+0.37) | 0.18 (+0.11) | 0.32 (+0.17) | 0.78 (+0.40) | 1.00 (+0.00) |
| topic (48) | 0.73 (+0.25) | 0.66 (+0.32) | 1.00 (+0.00) | 0.72 (+0.28) | 0.70 (+0.32) | 0.46 (+0.11) |
| hint (60) | 0.57 (+0.13) | 0.68 (+0.02) | 0.43 (+0.10) | 0.49 (+0.09) | 0.67 (+0.13) | 0.78 (+0.03) |
| hint2 (30) | 0.57 (+0.13) | 0.70 (+0.00) | 0.36 (+0.12) | 0.44 (+0.10) | 0.67 (+0.07) | 0.80 (+0.00) |
| needs (40) | 0.10 (+0.08) | 0.23 (+0.17) | 0.04 (+0.03) | 0.08 (+0.06) | 0.17 (+0.12) | 0.10 (+0.08) |
| related (48) | 0.02 (+0.00) | 0.05 (+0.03) | 0.05 (+0.02) | 0.04 (+0.02) | 0.04 (+0.02) | 0.02 (+0.00) |
| **macro mean** | 0.54 (+0.12) | 0.64 (+0.12) | 0.48 (+0.06) | 0.49 (+0.10) | 0.63 (+0.14) | 0.64 (+0.03) |

Off-topic questions (20): 5.5 nodes listed on average in today's shape.


### M1c along the arrow only (out 0.3, two-way 0.3)

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.98 (+0.08) | 0.98 (+0.03) | 0.89 (+0.19) | 0.91 (+0.15) | 0.98 (+0.03) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.92 (-0.05) | 0.94 (-0.04) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.38 (+0.25) | 0.78 (+0.37) | 0.33 (+0.26) | 0.43 (+0.29) | 0.78 (+0.40) | 1.00 (+0.00) |
| topic (48) | 0.50 (+0.02) | 0.32 (-0.02) | 1.00 (+0.00) | 0.44 (-0.00) | 0.38 (+0.00) | 0.32 (-0.02) |
| hint (60) | 0.62 (+0.18) | 0.65 (-0.02) | 0.42 (+0.10) | 0.48 (+0.08) | 0.62 (+0.08) | 0.80 (+0.05) |
| hint2 (30) | 0.67 (+0.23) | 0.70 (+0.00) | 0.42 (+0.19) | 0.49 (+0.15) | 0.70 (+0.10) | 0.80 (+0.00) |
| needs (40) | 0.05 (+0.03) | 0.15 (+0.10) | 0.03 (+0.02) | 0.05 (+0.04) | 0.12 (+0.07) | 0.05 (+0.03) |
| related (48) | 0.09 (+0.07) | 0.13 (+0.11) | 0.14 (+0.10) | 0.11 (+0.09) | 0.13 (+0.10) | 0.06 (+0.04) |
| **macro mean** | 0.54 (+0.11) | 0.59 (+0.07) | 0.52 (+0.10) | 0.48 (+0.09) | 0.59 (+0.10) | 0.63 (+0.01) |

Off-topic questions (20): 5.5 nodes listed on average in today's shape.


### M1d against the arrow only (in 0.3, two-way 0.3)

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.85 (-0.05) | 0.95 (+0.00) | 0.47 (-0.23) | 0.59 (-0.17) | 0.95 (+0.00) | 0.98 (-0.02) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.98 (+0.02) | 0.99 (+0.01) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.13 (+0.00) | 0.42 (+0.00) | 0.07 (+0.00) | 0.15 (+0.00) | 0.38 (+0.00) | 1.00 (+0.00) |
| topic (48) | 0.70 (+0.21) | 0.61 (+0.27) | 1.00 (+0.00) | 0.67 (+0.23) | 0.62 (+0.25) | 0.44 (+0.09) |
| hint (60) | 0.38 (-0.05) | 0.67 (+0.00) | 0.22 (-0.10) | 0.33 (-0.08) | 0.58 (+0.05) | 0.80 (+0.05) |
| hint2 (30) | 0.37 (-0.07) | 0.70 (+0.00) | 0.14 (-0.09) | 0.27 (-0.07) | 0.53 (-0.07) | 0.83 (+0.03) |
| needs (40) | 0.00 (-0.03) | 0.05 (+0.00) | 0.01 (-0.00) | 0.02 (-0.00) | 0.03 (-0.03) | 0.03 (+0.00) |
| related (48) | 0.03 (+0.00) | 0.08 (+0.06) | 0.07 (+0.04) | 0.06 (+0.04) | 0.06 (+0.04) | 0.02 (+0.01) |
| **macro mean** | 0.43 (+0.00) | 0.56 (+0.04) | 0.37 (-0.05) | 0.38 (-0.00) | 0.52 (+0.03) | 0.64 (+0.02) |

Off-topic questions (20): 5.2 nodes listed on average in today's shape.


### M1e along 0.3 / against 0.1 / two-way 0.3

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.98 (+0.08) | 0.98 (+0.03) | 0.87 (+0.17) | 0.90 (+0.14) | 0.98 (+0.03) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.95 (-0.02) | 0.96 (-0.01) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.38 (+0.25) | 0.78 (+0.37) | 0.28 (+0.22) | 0.40 (+0.25) | 0.78 (+0.40) | 1.00 (+0.00) |
| topic (48) | 0.59 (+0.11) | 0.38 (+0.04) | 1.00 (+0.00) | 0.49 (+0.05) | 0.44 (+0.06) | 0.38 (+0.04) |
| hint (60) | 0.62 (+0.18) | 0.67 (+0.00) | 0.43 (+0.11) | 0.49 (+0.09) | 0.65 (+0.12) | 0.80 (+0.05) |
| hint2 (30) | 0.70 (+0.27) | 0.70 (+0.00) | 0.42 (+0.18) | 0.49 (+0.15) | 0.70 (+0.10) | 0.87 (+0.07) |
| needs (40) | 0.10 (+0.08) | 0.20 (+0.15) | 0.04 (+0.03) | 0.07 (+0.05) | 0.15 (+0.10) | 0.10 (+0.08) |
| related (48) | 0.03 (+0.01) | 0.11 (+0.09) | 0.10 (+0.07) | 0.08 (+0.06) | 0.09 (+0.07) | 0.02 (+0.01) |
| **macro mean** | 0.55 (+0.12) | 0.60 (+0.08) | 0.51 (+0.09) | 0.49 (+0.10) | 0.60 (+0.11) | 0.65 (+0.03) |

Off-topic questions (20): 5.5 nodes listed on average in today's shape.


### M1f along 0.3, two hops (decay 0.5)

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.98 (+0.08) | 0.98 (+0.03) | 0.86 (+0.16) | 0.89 (+0.13) | 0.98 (+0.03) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.92 (-0.05) | 0.94 (-0.04) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.38 (+0.25) | 0.78 (+0.37) | 0.33 (+0.26) | 0.43 (+0.29) | 0.78 (+0.40) | 1.00 (+0.00) |
| topic (48) | 0.47 (-0.01) | 0.32 (-0.02) | 1.00 (+0.00) | 0.43 (-0.01) | 0.37 (-0.01) | 0.30 (-0.04) |
| hint (60) | 0.60 (+0.17) | 0.65 (-0.02) | 0.39 (+0.07) | 0.46 (+0.05) | 0.62 (+0.08) | 0.78 (+0.03) |
| hint2 (30) | 0.67 (+0.23) | 0.70 (+0.00) | 0.42 (+0.18) | 0.49 (+0.14) | 0.70 (+0.10) | 0.80 (+0.00) |
| needs (40) | 0.12 (+0.10) | 0.60 (+0.55) | 0.09 (+0.08) | 0.20 (+0.18) | 0.38 (+0.33) | 0.12 (+0.10) |
| related (48) | 0.20 (+0.18) | 0.19 (+0.16) | 0.22 (+0.19) | 0.16 (+0.14) | 0.20 (+0.18) | 0.13 (+0.11) |
| **macro mean** | 0.55 (+0.12) | 0.65 (+0.13) | 0.53 (+0.11) | 0.50 (+0.11) | 0.63 (+0.14) | 0.64 (+0.03) |

Off-topic questions (20): 5.8 nodes listed on average in today's shape.


### M1g undirected 0.3, two hops (decay 0.5)

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.98 (+0.08) | 0.98 (+0.03) | 0.83 (+0.13) | 0.87 (+0.11) | 0.98 (+0.03) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.96 (-0.01) | 0.97 (-0.01) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.38 (+0.25) | 0.78 (+0.37) | 0.19 (+0.12) | 0.33 (+0.18) | 0.78 (+0.40) | 1.00 (+0.00) |
| topic (48) | 0.87 (+0.39) | 0.73 (+0.39) | 1.00 (+0.00) | 0.79 (+0.35) | 0.79 (+0.41) | 0.55 (+0.20) |
| hint (60) | 0.58 (+0.15) | 0.68 (+0.02) | 0.38 (+0.06) | 0.45 (+0.05) | 0.63 (+0.10) | 0.77 (+0.02) |
| hint2 (30) | 0.63 (+0.20) | 0.70 (+0.00) | 0.37 (+0.14) | 0.45 (+0.11) | 0.70 (+0.10) | 0.83 (+0.03) |
| needs (40) | 0.15 (+0.12) | 0.72 (+0.67) | 0.10 (+0.09) | 0.24 (+0.22) | 0.35 (+0.30) | 0.15 (+0.12) |
| related (48) | 0.02 (+0.00) | 0.04 (+0.02) | 0.04 (+0.01) | 0.03 (+0.01) | 0.03 (+0.01) | 0.02 (+0.00) |
| **macro mean** | 0.58 (+0.15) | 0.71 (+0.19) | 0.48 (+0.07) | 0.52 (+0.13) | 0.66 (+0.17) | 0.66 (+0.05) |

Off-topic questions (20): 5.7 nodes listed on average in today's shape.


### M1 weight sensitivity: macro-mean MRR (class min / max change against the baseline), edges may add nodes, one hop

| along w | against w | two-way w | macro MRR | worst class change | best class change | macro r@5 |
|---|---|---|---|---|---|---|
| 0 | 0 | 0.3 | 0.432 | +0.00 | +0.12 | 0.435 |
| 0 | 0.1 | 0.3 | 0.411 | -0.10 | +0.06 | 0.446 |
| 0 | 0.3 | 0.3 | 0.371 | -0.23 | +0.04 | 0.432 |
| 0 | 0.5 | 0.3 | 0.341 | -0.37 | +0.02 | 0.461 |
| 0.1 | 0 | 0.3 | 0.462 | -0.01 | +0.15 | 0.480 |
| 0.1 | 0.1 | 0.3 | 0.449 | +0.00 | +0.11 | 0.483 |
| 0.1 | 0.3 | 0.3 | 0.399 | -0.12 | +0.01 | 0.474 |
| 0.1 | 0.5 | 0.3 | 0.366 | -0.28 | +0.02 | 0.489 |
| 0.3 | 0 | 0.3 | 0.518 | -0.05 | +0.26 | 0.537 |
| 0.3 | 0.1 | 0.3 | 0.511 | -0.02 | +0.22 | 0.551 |
| 0.3 | 0.3 | 0.3 | 0.478 | -0.02 | +0.12 | 0.544 |
| 0.3 | 0.5 | 0.3 | 0.439 | -0.05 | +0.11 | 0.559 |
| 0.5 | 0 | 0.3 | 0.554 | -0.15 | +0.50 | 0.653 |
| 0.5 | 0.1 | 0.3 | 0.556 | -0.13 | +0.48 | 0.658 |
| 0.5 | 0.3 | 0.3 | 0.553 | -0.12 | +0.48 | 0.666 |
| 0.5 | 0.5 | 0.3 | 0.546 | -0.08 | +0.48 | 0.668 |
| 1 | 0 | 0.3 | 0.558 | -0.49 | +0.73 | 0.763 |
| 1 | 0.1 | 0.3 | 0.557 | -0.49 | +0.73 | 0.750 |
| 1 | 0.3 | 0.3 | 0.554 | -0.48 | +0.73 | 0.747 |
| 1 | 0.5 | 0.3 | 0.551 | -0.48 | +0.73 | 0.767 |

## M2 Scored context expansion: the five best stay, edges only compete for the remaining slots


### M2a all edges, undirected 0.5

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.90 (+0.00) | 1.00 (+0.05) | 0.71 (+0.01) | 0.78 (+0.02) | 1.00 (+0.05) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.97 (+0.00) | 0.98 (+0.00) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.13 (+0.00) | 0.90 (+0.48) | 0.14 (+0.07) | 0.31 (+0.16) | 0.67 (+0.28) | 1.00 (+0.00) |
| topic (48) | 0.48 (+0.00) | 0.56 (+0.22) | 1.00 (+0.00) | 0.59 (+0.15) | 0.53 (+0.15) | 0.34 (+0.00) |
| hint (60) | 0.43 (+0.00) | 0.82 (+0.15) | 0.35 (+0.02) | 0.45 (+0.05) | 0.65 (+0.12) | 0.75 (+0.00) |
| hint2 (30) | 0.43 (+0.00) | 0.80 (+0.10) | 0.25 (+0.01) | 0.38 (+0.03) | 0.70 (+0.10) | 0.80 (+0.00) |
| needs (40) | 0.03 (+0.00) | 0.97 (+0.92) | 0.14 (+0.13) | 0.32 (+0.30) | 0.90 (+0.85) | 0.03 (+0.00) |
| related (48) | 0.02 (+0.00) | 0.19 (+0.17) | 0.13 (+0.10) | 0.13 (+0.12) | 0.13 (+0.10) | 0.02 (+0.00) |
| **macro mean** | 0.43 (+0.00) | 0.78 (+0.26) | 0.46 (+0.04) | 0.49 (+0.10) | 0.70 (+0.21) | 0.62 (+0.00) |

Off-topic questions (20): 5.5 nodes listed on average in today's shape.


### M2b along the arrow only (0.5)

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.90 (+0.00) | 1.00 (+0.05) | 0.71 (+0.01) | 0.78 (+0.02) | 1.00 (+0.05) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.97 (+0.00) | 0.98 (+0.00) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.13 (+0.00) | 0.90 (+0.48) | 0.14 (+0.07) | 0.31 (+0.16) | 0.67 (+0.28) | 1.00 (+0.00) |
| topic (48) | 0.48 (+0.00) | 0.31 (-0.03) | 1.00 (+0.00) | 0.42 (-0.02) | 0.34 (-0.04) | 0.34 (+0.00) |
| hint (60) | 0.43 (+0.00) | 0.75 (+0.08) | 0.34 (+0.01) | 0.43 (+0.03) | 0.58 (+0.05) | 0.75 (+0.00) |
| hint2 (30) | 0.43 (+0.00) | 0.80 (+0.10) | 0.25 (+0.01) | 0.38 (+0.03) | 0.70 (+0.10) | 0.80 (+0.00) |
| needs (40) | 0.03 (+0.00) | 0.97 (+0.92) | 0.14 (+0.13) | 0.32 (+0.31) | 0.90 (+0.85) | 0.03 (+0.00) |
| related (48) | 0.02 (+0.00) | 0.21 (+0.19) | 0.17 (+0.14) | 0.16 (+0.15) | 0.26 (+0.24) | 0.02 (+0.00) |
| **macro mean** | 0.43 (+0.00) | 0.74 (+0.23) | 0.46 (+0.05) | 0.47 (+0.08) | 0.68 (+0.19) | 0.62 (+0.00) |

Off-topic questions (20): 5.5 nodes listed on average in today's shape.


### M2c against the arrow only (0.5)

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.90 (+0.00) | 0.95 (+0.00) | 0.70 (+0.00) | 0.76 (+0.00) | 0.95 (+0.00) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.97 (+0.00) | 0.98 (+0.00) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.13 (+0.00) | 0.42 (+0.00) | 0.07 (+0.00) | 0.15 (+0.00) | 0.38 (+0.00) | 1.00 (+0.00) |
| topic (48) | 0.48 (+0.00) | 0.54 (+0.20) | 1.00 (+0.00) | 0.58 (+0.14) | 0.45 (+0.07) | 0.34 (+0.00) |
| hint (60) | 0.43 (+0.00) | 0.67 (+0.00) | 0.32 (+0.00) | 0.40 (+0.00) | 0.53 (+0.00) | 0.75 (+0.00) |
| hint2 (30) | 0.43 (+0.00) | 0.70 (+0.00) | 0.23 (+0.00) | 0.34 (+0.00) | 0.60 (+0.00) | 0.80 (+0.00) |
| needs (40) | 0.03 (+0.00) | 0.10 (+0.05) | 0.02 (+0.01) | 0.04 (+0.02) | 0.10 (+0.05) | 0.03 (+0.00) |
| related (48) | 0.02 (+0.00) | 0.21 (+0.19) | 0.16 (+0.13) | 0.16 (+0.14) | 0.24 (+0.21) | 0.02 (+0.00) |
| **macro mean** | 0.43 (+0.00) | 0.57 (+0.06) | 0.43 (+0.02) | 0.43 (+0.04) | 0.53 (+0.04) | 0.62 (+0.00) |

Off-topic questions (20): 5.2 nodes listed on average in today's shape.


## M3 Edge label and peer title added to the node's indexed text

Text indexed: plain 128694 bytes; out and two-way edges 162912 bytes (+26.6%); all edges 202783 bytes (+57.6%); all edges, own first 201989 bytes (+57.0%). Every node is re-embedded when it changes, and a node's text now also changes when a peer's title changes.
Average degree 2.20; a title edit re-embeds the node and, with M3, its 2.2 neighbours on average (topics: up to all their facts, capped at 8 mentions each).

### M3a own outgoing and two-way edges

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.90 (+0.00) | 0.97 (+0.02) | 0.69 (-0.01) | 0.76 (-0.00) | 0.97 (+0.02) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.97 (+0.01) | 0.98 (+0.01) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.15 (+0.02) | 0.43 (+0.02) | 0.07 (+0.00) | 0.16 (+0.01) | 0.40 (+0.02) | 1.00 (+0.00) |
| topic (48) | 0.70 (+0.22) | 0.60 (+0.26) | 1.00 (+0.00) | 0.67 (+0.22) | 0.64 (+0.26) | 0.44 (+0.10) |
| hint (60) | 0.92 (+0.48) | 0.97 (+0.30) | 0.86 (+0.53) | 0.88 (+0.48) | 0.95 (+0.42) | 0.95 (+0.20) |
| hint2 (30) | 0.63 (+0.20) | 0.73 (+0.03) | 0.46 (+0.23) | 0.53 (+0.18) | 0.67 (+0.07) | 0.87 (+0.07) |
| needs (40) | 0.07 (+0.05) | 0.12 (+0.07) | 0.03 (+0.02) | 0.05 (+0.03) | 0.10 (+0.05) | 0.07 (+0.05) |
| related (48) | 0.17 (+0.14) | 0.16 (+0.14) | 0.28 (+0.25) | 0.15 (+0.13) | 0.17 (+0.15) | 0.10 (+0.09) |
| **macro mean** | 0.57 (+0.14) | 0.62 (+0.10) | 0.55 (+0.13) | 0.52 (+0.13) | 0.61 (+0.12) | 0.68 (+0.06) |

Off-topic questions (20): 5.6 nodes listed on average in today's shape.


### M3b all edges, both ends (incoming edges listed in edge order)

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.93 (+0.03) | 0.98 (+0.03) | 0.67 (-0.04) | 0.74 (-0.02) | 0.98 (+0.03) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.97 (+0.01) | 0.98 (+0.01) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.15 (+0.02) | 0.47 (+0.05) | 0.08 (+0.01) | 0.17 (+0.02) | 0.45 (+0.07) | 1.00 (+0.00) |
| topic (48) | 0.70 (+0.21) | 0.61 (+0.27) | 1.00 (+0.00) | 0.67 (+0.23) | 0.65 (+0.27) | 0.44 (+0.09) |
| hint (60) | 0.97 (+0.53) | 0.98 (+0.32) | 0.90 (+0.57) | 0.92 (+0.51) | 0.98 (+0.45) | 0.98 (+0.23) |
| hint2 (30) | 0.60 (+0.17) | 0.70 (+0.00) | 0.42 (+0.19) | 0.49 (+0.14) | 0.63 (+0.03) | 0.87 (+0.07) |
| needs (40) | 0.75 (+0.72) | 0.82 (+0.77) | 0.21 (+0.20) | 0.35 (+0.33) | 0.80 (+0.75) | 0.75 (+0.72) |
| related (48) | 0.00 (-0.02) | 0.00 (-0.02) | 0.01 (-0.03) | 0.00 (-0.02) | 0.00 (-0.02) | 0.00 (-0.02) |
| **macro mean** | 0.64 (+0.21) | 0.70 (+0.18) | 0.53 (+0.11) | 0.54 (+0.15) | 0.69 (+0.20) | 0.76 (+0.14) |

Off-topic questions (20): 5.3 nodes listed on average in today's shape.


### M3d all edges, both ends, own and two-way edges first

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.93 (+0.03) | 0.98 (+0.03) | 0.66 (-0.04) | 0.74 (-0.02) | 0.98 (+0.03) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.97 (+0.01) | 0.98 (+0.01) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.15 (+0.02) | 0.47 (+0.05) | 0.08 (+0.01) | 0.17 (+0.02) | 0.45 (+0.07) | 1.00 (+0.00) |
| topic (48) | 0.69 (+0.20) | 0.60 (+0.26) | 1.00 (+0.00) | 0.67 (+0.23) | 0.63 (+0.26) | 0.44 (+0.09) |
| hint (60) | 0.97 (+0.53) | 0.98 (+0.32) | 0.90 (+0.57) | 0.92 (+0.51) | 0.98 (+0.45) | 0.98 (+0.23) |
| hint2 (30) | 0.60 (+0.17) | 0.70 (+0.00) | 0.42 (+0.19) | 0.49 (+0.14) | 0.63 (+0.03) | 0.87 (+0.07) |
| needs (40) | 0.72 (+0.70) | 0.82 (+0.77) | 0.21 (+0.20) | 0.36 (+0.34) | 0.78 (+0.72) | 0.72 (+0.70) |
| related (48) | 0.11 (+0.08) | 0.14 (+0.11) | 0.17 (+0.14) | 0.11 (+0.09) | 0.14 (+0.12) | 0.07 (+0.05) |
| **macro mean** | 0.65 (+0.22) | 0.71 (+0.19) | 0.55 (+0.13) | 0.55 (+0.16) | 0.70 (+0.21) | 0.76 (+0.14) |

Off-topic questions (20): 5.3 nodes listed on average in today's shape.


### M3c own-edge text plus M1c (along the arrow 0.3)

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.98 (+0.08) | 1.00 (+0.05) | 0.87 (+0.16) | 0.90 (+0.14) | 1.00 (+0.05) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.95 (-0.02) | 0.96 (-0.01) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.45 (+0.32) | 0.82 (+0.40) | 0.33 (+0.26) | 0.44 (+0.29) | 0.82 (+0.43) | 1.00 (+0.00) |
| topic (48) | 0.68 (+0.20) | 0.58 (+0.24) | 1.00 (+0.00) | 0.65 (+0.21) | 0.61 (+0.24) | 0.43 (+0.08) |
| hint (60) | 0.97 (+0.53) | 0.98 (+0.32) | 0.88 (+0.55) | 0.90 (+0.50) | 0.98 (+0.45) | 0.98 (+0.23) |
| hint2 (30) | 0.73 (+0.30) | 0.77 (+0.07) | 0.57 (+0.34) | 0.62 (+0.28) | 0.77 (+0.17) | 0.90 (+0.10) |
| needs (40) | 0.12 (+0.10) | 0.20 (+0.15) | 0.06 (+0.05) | 0.09 (+0.07) | 0.15 (+0.10) | 0.12 (+0.10) |
| related (48) | 0.27 (+0.24) | 0.16 (+0.14) | 0.36 (+0.33) | 0.18 (+0.16) | 0.20 (+0.17) | 0.17 (+0.15) |
| **macro mean** | 0.65 (+0.22) | 0.69 (+0.17) | 0.63 (+0.21) | 0.59 (+0.20) | 0.69 (+0.20) | 0.70 (+0.08) |

Off-topic questions (20): 5.8 nodes listed on average in today's shape.


### M3e both-end text (own edges first) plus M1c (along the arrow 0.3)

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 1.00 (+0.10) | 1.00 (+0.05) | 0.84 (+0.14) | 0.88 (+0.12) | 1.00 (+0.05) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.92 (-0.05) | 0.94 (-0.04) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.45 (+0.32) | 0.80 (+0.38) | 0.34 (+0.27) | 0.45 (+0.30) | 0.80 (+0.42) | 1.00 (+0.00) |
| topic (48) | 0.69 (+0.21) | 0.58 (+0.24) | 1.00 (+0.00) | 0.65 (+0.21) | 0.61 (+0.24) | 0.44 (+0.09) |
| hint (60) | 0.95 (+0.52) | 0.98 (+0.32) | 0.86 (+0.54) | 0.89 (+0.49) | 0.98 (+0.45) | 0.97 (+0.22) |
| hint2 (30) | 0.70 (+0.27) | 0.73 (+0.03) | 0.49 (+0.26) | 0.55 (+0.21) | 0.73 (+0.13) | 0.90 (+0.10) |
| needs (40) | 0.80 (+0.78) | 1.00 (+0.95) | 0.33 (+0.32) | 0.49 (+0.47) | 0.95 (+0.90) | 0.80 (+0.78) |
| related (48) | 0.23 (+0.20) | 0.14 (+0.11) | 0.27 (+0.24) | 0.14 (+0.12) | 0.17 (+0.14) | 0.14 (+0.12) |
| **macro mean** | 0.73 (+0.30) | 0.78 (+0.26) | 0.63 (+0.21) | 0.62 (+0.24) | 0.78 (+0.29) | 0.78 (+0.16) |

Off-topic questions (20): 5.7 nodes listed on average in today's shape.


## M6 Boost and fill together: candidates are boosted by neighbours, nodes reached only through an edge fill the slots after the five best


### M6a along the arrow (0.4), one hop

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.95 (+0.05) | 0.98 (+0.03) | 0.90 (+0.20) | 0.92 (+0.16) | 0.98 (+0.03) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.83 (-0.13) | 0.88 (-0.10) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.43 (+0.30) | 0.78 (+0.37) | 0.38 (+0.31) | 0.47 (+0.33) | 0.78 (+0.40) | 1.00 (+0.00) |
| topic (48) | 0.54 (+0.06) | 0.32 (-0.02) | 1.00 (+0.00) | 0.44 (+0.00) | 0.38 (+0.00) | 0.35 (+0.01) |
| hint (60) | 0.60 (+0.17) | 0.67 (+0.00) | 0.40 (+0.07) | 0.46 (+0.06) | 0.63 (+0.10) | 0.78 (+0.03) |
| hint2 (30) | 0.67 (+0.23) | 0.73 (+0.03) | 0.42 (+0.19) | 0.50 (+0.16) | 0.70 (+0.10) | 0.80 (+0.00) |
| needs (40) | 0.05 (+0.03) | 0.75 (+0.70) | 0.10 (+0.09) | 0.25 (+0.23) | 0.55 (+0.50) | 0.05 (+0.03) |
| related (48) | 0.02 (-0.00) | 0.20 (+0.18) | 0.16 (+0.13) | 0.15 (+0.13) | 0.23 (+0.21) | 0.02 (-0.00) |
| **macro mean** | 0.53 (+0.10) | 0.68 (+0.16) | 0.53 (+0.11) | 0.51 (+0.12) | 0.66 (+0.17) | 0.63 (+0.01) |

Off-topic questions (20): 5.5 nodes listed on average in today's shape.


### M6b along 0.4 / against 0.1, one hop

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.95 (+0.05) | 0.98 (+0.03) | 0.89 (+0.19) | 0.91 (+0.15) | 0.98 (+0.03) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.87 (-0.10) | 0.90 (-0.07) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.43 (+0.30) | 0.78 (+0.37) | 0.38 (+0.31) | 0.47 (+0.32) | 0.78 (+0.40) | 1.00 (+0.00) |
| topic (48) | 0.59 (+0.11) | 0.38 (+0.04) | 1.00 (+0.00) | 0.50 (+0.06) | 0.43 (+0.06) | 0.38 (+0.04) |
| hint (60) | 0.62 (+0.18) | 0.68 (+0.02) | 0.43 (+0.11) | 0.49 (+0.09) | 0.67 (+0.13) | 0.80 (+0.05) |
| hint2 (30) | 0.70 (+0.27) | 0.73 (+0.03) | 0.44 (+0.21) | 0.52 (+0.17) | 0.70 (+0.10) | 0.87 (+0.07) |
| needs (40) | 0.05 (+0.03) | 0.75 (+0.70) | 0.10 (+0.09) | 0.24 (+0.23) | 0.53 (+0.48) | 0.05 (+0.03) |
| related (48) | 0.02 (-0.01) | 0.18 (+0.16) | 0.14 (+0.11) | 0.14 (+0.12) | 0.18 (+0.16) | 0.01 (-0.01) |
| **macro mean** | 0.54 (+0.12) | 0.69 (+0.17) | 0.53 (+0.11) | 0.52 (+0.13) | 0.66 (+0.17) | 0.64 (+0.02) |

Off-topic questions (20): 5.5 nodes listed on average in today's shape.


### M6c undirected 0.4, one hop

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.95 (+0.05) | 0.98 (+0.03) | 0.88 (+0.18) | 0.90 (+0.14) | 0.98 (+0.03) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.95 (-0.02) | 0.96 (-0.01) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.43 (+0.30) | 0.78 (+0.37) | 0.38 (+0.31) | 0.47 (+0.32) | 0.78 (+0.40) | 1.00 (+0.00) |
| topic (48) | 0.60 (+0.12) | 0.61 (+0.27) | 1.00 (+0.00) | 0.67 (+0.23) | 0.61 (+0.23) | 0.39 (+0.04) |
| hint (60) | 0.57 (+0.13) | 0.75 (+0.08) | 0.44 (+0.12) | 0.51 (+0.11) | 0.72 (+0.18) | 0.77 (+0.02) |
| hint2 (30) | 0.63 (+0.20) | 0.73 (+0.03) | 0.40 (+0.17) | 0.48 (+0.14) | 0.67 (+0.07) | 0.80 (+0.00) |
| needs (40) | 0.03 (+0.00) | 0.72 (+0.67) | 0.10 (+0.09) | 0.23 (+0.22) | 0.50 (+0.45) | 0.03 (+0.00) |
| related (48) | 0.02 (-0.01) | 0.11 (+0.09) | 0.08 (+0.05) | 0.07 (+0.06) | 0.06 (+0.04) | 0.01 (-0.01) |
| **macro mean** | 0.53 (+0.10) | 0.71 (+0.19) | 0.53 (+0.11) | 0.54 (+0.15) | 0.66 (+0.18) | 0.62 (+0.01) |

Off-topic questions (20): 5.5 nodes listed on average in today's shape.


### M6d against the arrow only (0.4), one hop

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.83 (-0.07) | 0.95 (+0.00) | 0.41 (-0.30) | 0.54 (-0.22) | 0.95 (+0.00) | 0.98 (-0.02) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.98 (+0.02) | 0.99 (+0.01) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.13 (+0.00) | 0.42 (+0.00) | 0.07 (+0.00) | 0.15 (+0.00) | 0.38 (+0.00) | 1.00 (+0.00) |
| topic (48) | 0.60 (+0.12) | 0.73 (+0.39) | 1.00 (+0.00) | 0.75 (+0.31) | 0.70 (+0.33) | 0.39 (+0.04) |
| hint (60) | 0.38 (-0.05) | 0.67 (+0.00) | 0.19 (-0.13) | 0.30 (-0.10) | 0.58 (+0.05) | 0.80 (+0.05) |
| hint2 (30) | 0.37 (-0.07) | 0.70 (+0.00) | 0.14 (-0.09) | 0.27 (-0.07) | 0.53 (-0.07) | 0.83 (+0.03) |
| needs (40) | 0.00 (-0.03) | 0.10 (+0.05) | 0.01 (+0.00) | 0.03 (+0.01) | 0.07 (+0.02) | 0.03 (+0.00) |
| related (48) | 0.02 (-0.01) | 0.01 (-0.01) | 0.01 (-0.02) | 0.01 (-0.01) | 0.01 (-0.01) | 0.02 (-0.00) |
| **macro mean** | 0.42 (-0.01) | 0.57 (+0.05) | 0.35 (-0.06) | 0.38 (-0.01) | 0.53 (+0.04) | 0.63 (+0.01) |

Off-topic questions (20): 5.2 nodes listed on average in today's shape.


### M6e along the arrow (0.4), two hops (decay 0.5)

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.95 (+0.05) | 0.98 (+0.03) | 0.89 (+0.19) | 0.92 (+0.15) | 0.98 (+0.03) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.83 (-0.13) | 0.88 (-0.10) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.43 (+0.30) | 0.78 (+0.37) | 0.38 (+0.31) | 0.47 (+0.33) | 0.78 (+0.40) | 1.00 (+0.00) |
| topic (48) | 0.55 (+0.06) | 0.32 (-0.02) | 1.00 (+0.00) | 0.44 (+0.00) | 0.37 (-0.01) | 0.35 (+0.01) |
| hint (60) | 0.58 (+0.15) | 0.67 (+0.00) | 0.39 (+0.06) | 0.46 (+0.05) | 0.63 (+0.10) | 0.77 (+0.02) |
| hint2 (30) | 0.67 (+0.23) | 0.73 (+0.03) | 0.42 (+0.18) | 0.50 (+0.15) | 0.67 (+0.07) | 0.80 (+0.00) |
| needs (40) | 0.05 (+0.03) | 0.97 (+0.92) | 0.14 (+0.13) | 0.33 (+0.31) | 0.82 (+0.77) | 0.05 (+0.03) |
| related (48) | 0.02 (-0.00) | 0.21 (+0.19) | 0.18 (+0.14) | 0.17 (+0.15) | 0.26 (+0.24) | 0.02 (-0.00) |
| **macro mean** | 0.53 (+0.10) | 0.71 (+0.19) | 0.53 (+0.11) | 0.52 (+0.13) | 0.69 (+0.20) | 0.62 (+0.01) |

Off-topic questions (20): 5.8 nodes listed on average in today's shape.


### M6f both-end text (own edges first) plus M6a

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.98 (+0.08) | 1.00 (+0.05) | 0.85 (+0.15) | 0.89 (+0.13) | 1.00 (+0.05) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.83 (-0.13) | 0.88 (-0.10) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.47 (+0.33) | 0.80 (+0.38) | 0.41 (+0.34) | 0.50 (+0.35) | 0.80 (+0.42) | 1.00 (+0.00) |
| topic (48) | 0.70 (+0.22) | 0.58 (+0.24) | 1.00 (+0.00) | 0.65 (+0.21) | 0.60 (+0.23) | 0.44 (+0.10) |
| hint (60) | 0.97 (+0.53) | 0.98 (+0.32) | 0.87 (+0.55) | 0.90 (+0.49) | 0.98 (+0.45) | 0.98 (+0.23) |
| hint2 (30) | 0.70 (+0.27) | 0.73 (+0.03) | 0.49 (+0.26) | 0.55 (+0.21) | 0.73 (+0.13) | 0.90 (+0.10) |
| needs (40) | 0.85 (+0.82) | 1.00 (+0.95) | 0.34 (+0.33) | 0.50 (+0.48) | 0.97 (+0.92) | 0.85 (+0.82) |
| related (48) | 0.25 (+0.23) | 0.14 (+0.12) | 0.31 (+0.27) | 0.15 (+0.13) | 0.17 (+0.14) | 0.16 (+0.14) |
| **macro mean** | 0.74 (+0.31) | 0.78 (+0.26) | 0.64 (+0.22) | 0.63 (+0.24) | 0.78 (+0.29) | 0.79 (+0.17) |

Off-topic questions (20): 5.8 nodes listed on average in today's shape.


## M5 `follow` labels and `depth` given by the caller (oracle: the right labels for each class)


### M5a boost along and against the named labels (queries with no useful label get no layer)

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.90 (+0.00) | 0.95 (+0.00) | 0.70 (+0.00) | 0.76 (+0.00) | 0.95 (+0.00) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.97 (+0.00) | 0.98 (+0.00) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.38 (+0.25) | 0.78 (+0.37) | 0.18 (+0.11) | 0.32 (+0.17) | 0.78 (+0.40) | 1.00 (+0.00) |
| topic (48) | 0.82 (+0.33) | 0.73 (+0.39) | 1.00 (+0.00) | 0.78 (+0.34) | 0.75 (+0.37) | 0.52 (+0.17) |
| hint (60) | 0.50 (+0.07) | 0.67 (+0.00) | 0.37 (+0.05) | 0.44 (+0.04) | 0.58 (+0.05) | 0.80 (+0.05) |
| hint2 (30) | 0.50 (+0.07) | 0.70 (+0.00) | 0.29 (+0.06) | 0.39 (+0.04) | 0.60 (+0.00) | 0.83 (+0.03) |
| needs (40) | 0.15 (+0.12) | 0.23 (+0.17) | 0.05 (+0.04) | 0.09 (+0.07) | 0.20 (+0.15) | 0.15 (+0.12) |
| related (48) | 0.07 (+0.05) | 0.19 (+0.16) | 0.15 (+0.12) | 0.14 (+0.12) | 0.17 (+0.15) | 0.05 (+0.03) |
| **macro mean** | 0.54 (+0.11) | 0.65 (+0.14) | 0.46 (+0.05) | 0.49 (+0.10) | 0.63 (+0.14) | 0.67 (+0.05) |

Off-topic questions (20): 5.2 nodes listed on average in today's shape.


### M5b fill the slots after the five best from the named labels

| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |
|---|---|---|---|---|---|---|
| fact (60) | 0.90 (+0.00) | 0.95 (+0.00) | 0.70 (+0.00) | 0.76 (+0.00) | 0.95 (+0.00) | 1.00 (+0.00) |
| claim (60) | 1.00 (+0.00) | 1.00 (+0.00) | 0.97 (+0.00) | 0.98 (+0.00) | 1.00 (+0.00) | 1.00 (+0.00) |
| claimlike (60) | 0.13 (+0.00) | 0.90 (+0.48) | 0.14 (+0.07) | 0.31 (+0.16) | 0.67 (+0.28) | 1.00 (+0.00) |
| topic (48) | 0.48 (+0.00) | 0.74 (+0.40) | 1.00 (+0.00) | 0.72 (+0.28) | 0.67 (+0.30) | 0.34 (+0.00) |
| hint (60) | 0.43 (+0.00) | 0.67 (+0.00) | 0.32 (+0.00) | 0.40 (+0.00) | 0.53 (+0.00) | 0.75 (+0.00) |
| hint2 (30) | 0.43 (+0.00) | 0.70 (+0.00) | 0.23 (-0.00) | 0.34 (-0.00) | 0.60 (+0.00) | 0.80 (+0.00) |
| needs (40) | 0.03 (+0.00) | 1.00 (+0.95) | 0.16 (+0.15) | 0.35 (+0.33) | 0.97 (+0.92) | 0.03 (+0.00) |
| related (48) | 0.02 (+0.00) | 0.21 (+0.19) | 0.18 (+0.15) | 0.16 (+0.15) | 0.27 (+0.24) | 0.02 (+0.00) |
| **macro mean** | 0.43 (+0.00) | 0.77 (+0.25) | 0.46 (+0.05) | 0.50 (+0.11) | 0.71 (+0.22) | 0.62 (+0.00) |

Off-topic questions (20): 5.2 nodes listed on average in today's shape.


## M4 Grouping: each of the five best returned with its edges (label, direction, peer id and title)

The peers are listed inside the hit, not as extra hits. Coverage = share of the answer present in the five hits or their listed peers (up to four peers per hit), against r@10 of the plain list, which spends ten slots.

| class (n) | r@10 plain | coverage, five hits + peers | listed entries (hits + peers) | peers only that were relevant |
|---|---|---|---|---|
| fact (60) | 0.95 | 1.00 | 14.6 | 0.10 |
| claim (60) | 1.00 | 1.00 | 10.6 | 0.00 |
| claimlike (60) | 0.42 | 1.00 | 10.2 | 0.87 |
| topic (48) | 0.34 | 0.67 | 18.4 | 0.43 |
| hint (60) | 0.67 | 0.87 | 13.1 | 0.43 |
| hint2 (30) | 0.70 | 0.83 | 12.8 | 0.40 |
| needs (40) | 0.05 | 0.97 | 15.8 | 0.95 |
| related (48) | 0.02 | 0.03 | 18.3 | 0.01 |

## Cost

Per query on 989 nodes: lexical + vector scan + fusion 25.92 ms (the lexical scorer reads every node); the edge layer itself 0.0015 ms on an in-memory adjacency; `Store::graph_neighbors` for the candidates of one query (point reads through the adjacency table, one hop, parents and claims only) 13.93 ms. A store-backed labelled adjacency would cost about the latter per hop.
Vector index: 989 vectors in every variant (every node embedded); M3 changes the text of 989 of them.

Total run time 1338.8977627s.


---

# Appendix D: complete output of the second `fill_with_expand` run (seed A), the source of the S0 to S8 table

# Fill together with today's expansion (seed 0x70660001)

Baseline check (asserted): the ranker with no layer matches the shipped search on 426 of 426 queries. Every list below is at most eight nodes, five seeds first.

Cells are r@5 / r@8 / MRR@10 over the same list of at most eight nodes (r@8 is the share of the answer in the eight).

| class (n) | S0 | S1 | S2 | S3 | S4 | S5 | S6 | S7 | S8 |
|---|---|---|---|---|---|---|---|---|---|
| fact (60) | 0.95 / 1.00 / 0.68 | 0.95 / 1.00 / 0.68 | 0.95 / 1.00 / 0.68 | 0.95 / 1.00 / 0.68 | 1.00 / 1.00 / 0.86 | 1.00 / 1.00 / 0.86 | 1.00 / 1.00 / 0.86 | 0.95 / 1.00 / 0.68 | 1.00 / 1.00 / 0.86 |
| claim (60) | 1.00 / 1.00 / 0.98 | 1.00 / 1.00 / 0.98 | 1.00 / 1.00 / 0.98 | 1.00 / 1.00 / 0.98 | 1.00 / 1.00 / 0.96 | 1.00 / 1.00 / 0.96 | 1.00 / 1.00 / 0.96 | 1.00 / 1.00 / 0.98 | 1.00 / 1.00 / 0.96 |
| claimlike (60) | 0.10 / 1.00 / 0.17 | 0.10 / 0.78 / 0.13 | 0.10 / 1.00 / 0.17 | 0.10 / 0.78 / 0.13 | 0.43 / 1.00 / 0.33 | 0.43 / 1.00 / 0.33 | 0.43 / 0.85 / 0.31 | 0.10 / 1.00 / 0.17 | 0.43 / 1.00 / 0.33 |
| topic (48) | 0.48 / 0.36 / 1.00 | 0.48 / 0.56 / 1.00 | 0.48 / 0.38 / 1.00 | 0.48 / 0.56 / 1.00 | 0.49 / 0.34 / 1.00 | 0.49 / 0.39 / 1.00 | 0.49 / 0.65 / 1.00 | 0.48 / 0.54 / 1.00 | 0.49 / 0.63 / 1.00 |
| hint (60) | 0.53 / 0.80 / 0.29 | 0.53 / 0.82 / 0.30 | 0.53 / 0.80 / 0.29 | 0.53 / 0.82 / 0.30 | 0.60 / 0.78 / 0.41 | 0.60 / 0.78 / 0.41 | 0.60 / 0.82 / 0.42 | 0.53 / 0.83 / 0.30 | 0.60 / 0.82 / 0.42 |
| hint2 (30) | 0.53 / 0.83 / 0.33 | 0.53 / 0.73 / 0.31 | 0.53 / 0.83 / 0.33 | 0.53 / 0.73 / 0.31 | 0.60 / 0.83 / 0.41 | 0.60 / 0.83 / 0.41 | 0.60 / 0.80 / 0.40 | 0.53 / 0.87 / 0.33 | 0.60 / 0.83 / 0.41 |
| needs (40) | 0.03 / 0.05 / 0.01 | 0.03 / 0.78 / 0.11 | 0.03 / 0.25 / 0.04 | 0.03 / 0.78 / 0.11 | 0.07 / 0.07 / 0.03 | 0.07 / 0.38 / 0.07 | 0.07 / 0.95 / 0.15 | 0.03 / 0.62 / 0.09 | 0.07 / 0.90 / 0.14 |
| related (48) | 0.02 / 0.02 / 0.02 | 0.02 / 0.08 / 0.05 | 0.02 / 0.02 / 0.03 | 0.02 / 0.08 / 0.05 | 0.12 / 0.08 / 0.11 | 0.12 / 0.08 / 0.11 | 0.12 / 0.11 / 0.13 | 0.02 / 0.08 / 0.06 | 0.12 / 0.12 / 0.14 |
| **macro mean** | 0.45 / 0.63 / 0.44 | 0.45 / 0.72 / 0.44 | 0.45 / 0.66 / 0.44 | 0.45 / 0.72 / 0.44 | 0.54 / 0.64 / 0.51 | 0.54 / 0.68 / 0.52 | 0.54 / 0.77 / 0.53 | 0.45 / 0.74 / 0.45 | 0.54 / 0.79 / 0.53 |

Off-topic questions (20): nodes listed on average: 4.3 / 4.5 / 4.0 / 4.0 / 4.5 / 4.3 / 4.3 / 4.3 / 4.5.

Strategies:
- S0: today, five seeds + expand_one_hop
- S1: fill alone, five seeds + scored edge fill
- S2: seeds, expansion, then fill for any slots left
- S3: seeds, fill, then expansion for any slots left
- S4: boost along 0.3, then today's expansion on the new five
- S5: boost along 0.3, expansion, then fill for any slots left
- S6: boost along 0.3, fill, then expansion for any slots left
- S7: seeds, the parent fact of each claim seed, fill, then the claims of fact seeds
- S8: boost along 0.3, then the same order as S7

Per query on 970 nodes: lexical + vector scan + fusion 24.21 ms (measured with no other job of this spike running; other load on the machine was not controlled). Total run time 257.1372814s.
