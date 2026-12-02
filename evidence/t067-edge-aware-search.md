# T067: edge-aware search in memb-rag (0.26.0)

Spec: the certified spike `evidence/spike-edge-aware-search.md` (T066). Implementation: `crates/memb-rag/src/edges.rs` (new), `crates/memb-rag/src/lib.rs`, `crates/memb-store/src/lib.rs` (two small public helpers), `crates/memb/src/config.rs` and `setup.rs` (the settings). Date 2026-12-02.

## T1 checkpoint (design and the choices made)

**Three mechanisms, three independent settings** (`[retrieval]` in config.toml, `memb config get/set/unset`, or `MEMB_RETRIEVAL_EDGE_BOOST`, `_FILL`, `_TEXT`; an unset or invalid value means the default, a weight outside 0..=1 is invalid):

| setting | default | what it does |
|---|---|---|
| `retrieval.edge_boost` | 0.3 | A candidate passes that share of its score to the nodes it points at (an `out` edge; both ends of a `both` edge). A node that was not a candidate enters through it. Never against the arrow. |
| `retrieval.edge_fill` | 0.5 | Selects the listing in the spike's S7/S8 order: the seeds, the parent fact of each claim seed, then the remaining candidates and every node an edge reaches from a candidate (either direction, scored `fill` times the sum of the scores of the candidates it is joined to), then the claims of fact seeds. Added to today's expansion, never instead of it. |
| `retrieval.edge_text` | true | The words `label peer-title` of a node's own out-edges (at most 8, active peers only) are part of its indexed text, for the keyword search and for the embedding. Nothing is stored in the node. |

With `edge_boost = 0`, `edge_fill = 0` and `edge_text = false` the search is exactly that of 0.25.0 (asserted below). With only the boost on, the listing is today's expansion of the boosted seeds (S4); with only the fill on it is S7; both on is S8. The spike's S8 numbers are reproduced by the implementation (C1 below).

**Choices where the brief or the spike left room** (each is a deliberate choice, recorded so a reviewer can overrule it):

1. **A third setting, `retrieval.edge_text`.** The brief names two. The embedded text is a third mechanism with its own cost (re-embedding), and "with the two weights at 0 the results equal today's" can only hold if the text recipe can be switched off too. Default on, as the spike recommended. Switching it off also returns a store to the plain index.
2. **Own text counts `out` and `both` edges** (as the spike's M3a did), not `in` edges; incoming-edge text is not built.
3. **Peers that are retracted or superseded contribute nothing** (to the text and to the adjacency).
4. **The fill counts each neighbour once per candidate** (the union of the arrows leaving and arriving), not once per edge, so two edges between the same pair do not double a score. The spike's bench counted per edge entry; with built-in forms (one edge per target) the two agree.
5. **The no-vector path** (no embedding backend, or the backend did not answer): today's search takes the first `top_k` keyword hits without the lexical gate. With the layers on, those keyword hits are the candidates and the same layers run over their scores. Not measured by the spike; the spike measured only with vectors.
6. **Candidates and seeds** come from the same fused scores as today. The fill's "remaining candidates" are those ranked after the seeds by their own score (the boosted score decides the seeds, the unboosted score orders the rest, as in the spike's S8 listing).
7. **Listing cap** is `max(8, top_k)`, as today.
8. **The product path reads the settings from the environment** (`EdgeSearch::from_env()`), like `top_k` and the score floor; `hybrid_search_with` keeps its signature and meaning (the old benches use it), and a new `hybrid_search_edges` takes the settings explicitly for benches and tests.
9. **Chunk linking by the curator is unchanged**: `node_vectors` still embeds a node's title and description (a chunk summary is compared with them), so edge words do not enter the curator's vectors.

**In-memory adjacency.** `edges::Adjacency` holds the arrows between active nodes (one map for arrows leaving a node, one for arrows arriving), built from the nodes the search has loaded anyway for the keyword scan, and kept per store root and knowledge base version (`edges::adjacency`). A lookup is a map read; the spike measured about 0.002 ms against 14 to 35 ms for the same lookup through the store.

**The recipe version and the backfill of stale embeddings.**

- *What is stale.* Under `edge_text` the embedded text of a node that declares edges is its description plus its edge words. Its document key (SHA-256 of model tag, title and indexed description) therefore changes. A node without edge words (a topic) has the same indexed text as before, so it keeps its key and its vector: nothing is re-embedded for it.
- *The marker in the store.* The persisted hot set is stored in `memory.redb` under a row tag that carries the recipe version: the model tag plus `|etext1` (`TextRecipe::row_tag`). A set built under the plain recipe keeps its own row. The tag is the recipe version: a future text recipe uses `etext2`, and a row under another tag is never taken for a current one. Document vectors stay keyed by the indexed text, so which nodes are stale is simply which keys are missing.
- *Older programs.* Only additive keys are written: a new row tag and new document keys. A program from before 0.26.0 reads its own plain row and document keys and ignores the others; it can also write its own row again. Proven both ways with real binaries (below).
- *Backfill, safe by construction.* A search (`hot_set_nowait_with`) never embeds on the caller's thread. For a node whose indexed text has no vector yet, it ranks with the vector that node had under its plain text (stale, but the node stays reachable; without this the node would be missing from the vector list until the build). In a long-lived process (the MCP server sets `set_background_build(true)`) the missing nodes are embedded in a background thread, 16 at a time, each chunk saved, so a killed build resumes; hooks and the CLI never build and never start a service. Once the edge row is complete, the next search reads it with no node embedding. The `embedded` count of a partial answer counts nodes that have a vector under the current recipe.
- *Cost of a title edit.* A node's text now depends on the titles of the nodes it points at: editing a topic's title re-embeds every fact under it (tested: topic plus 6 facts, 7 embeddings), editing a fact's title re-embeds its claims. Superseded vectors are not pruned (pre-existing; about 0.8 KB each at 768 dimensions).

## Results

### The implementation against today's search (`real_edge_search`, seed `0x70660001`, 970 nodes, 426 queries, the real EmbeddingGemma q4 at 256 wide)

The same synthetic corpus and queries as the spike, but the search under test is `memb_rag::hybrid_search_edges`, the code the product runs, reading a real store. `remember` holds the built-in edges (fact to topic with label `about`, claim to fact with label `backs`, the labels the spike used; the product default for a claim is `cites`). The `needs` edges between facts and the two-way `related` edges between topics are planted into the redb file, since the built-in forms refuse them (T062 will let a custom form hold them). Each topic carries the `related` edge on both ends, as in the spike. Cells are r@5 / r@8 / MRR@10 over the returned list (at most eight nodes).

| class (n) | C0 today | C1 boost+fill, plain text | C2 edge text only | **C3 all three (defaults)** | C4 boost only | C5 fill only |
|---|---|---|---|---|---|---|
| fact (60) | 0.95 / 1.00 / 0.68 | 1.00 / 1.00 / 0.86 | 0.95 / 1.00 / 0.66 | 0.98 / 1.00 / 0.84 | 1.00 / 1.00 / 0.86 | 0.95 / 1.00 / 0.68 |
| claim (60) | 1.00 / 1.00 / 0.98 | 1.00 / 1.00 / 0.96 | 1.00 / 1.00 / 0.98 | 1.00 / 1.00 / 0.96 | 1.00 / 1.00 / 0.96 | 1.00 / 1.00 / 0.98 |
| claimlike (60) | 0.10 / 1.00 / 0.17 | 0.43 / 1.00 / 0.33 | 0.12 / 1.00 / 0.18 | 0.48 / 1.00 / 0.32 | 0.43 / 1.00 / 0.33 | 0.10 / 1.00 / 0.17 |
| topic (48) | 0.48 / 0.36 / 1.00 | 0.49 / 0.63 / 1.00 | 0.70 / 0.46 / 1.00 | 0.70 / 0.68 / 1.00 | 0.49 / 0.34 / 1.00 | 0.48 / 0.54 / 1.00 |
| hint (60) | 0.53 / 0.80 / 0.29 | 0.60 / 0.82 / 0.42 | 0.87 / 0.92 / 0.83 | 0.93 / 0.97 / 0.89 | 0.60 / 0.78 / 0.41 | 0.53 / 0.83 / 0.30 |
| hint2 (30) | 0.53 / 0.83 / 0.33 | 0.60 / 0.83 / 0.41 | 0.50 / 0.83 / 0.45 | 0.63 / 0.87 / 0.50 | 0.60 / 0.83 / 0.41 | 0.53 / 0.87 / 0.33 |
| needs (40) | 0.03 / 0.05 / 0.01 | 0.07 / 0.90 / 0.14 | 0.05 / 0.05 / 0.01 | 0.07 / 0.90 / 0.15 | 0.07 / 0.07 / 0.03 | 0.03 / 0.62 / 0.09 |
| related (48) | 0.02 / 0.02 / 0.02 | 0.12 / 0.12 / 0.14 | 0.15 / 0.10 / 0.23 | 0.25 / 0.16 / 0.35 | 0.12 / 0.08 / 0.11 | 0.02 / 0.08 / 0.06 |
| **macro mean, 8 classes** | 0.45 / 0.63 / 0.44 | 0.54 / 0.79 / 0.53 | 0.54 / 0.67 / 0.54 | **0.63 / 0.82 / 0.63** | 0.54 / 0.64 / 0.51 | 0.45 / 0.74 / 0.45 |
| macro mean, the 6 classes with built-in edges only | 0.60 / 0.83 / 0.58 | 0.69 / 0.88 / 0.66 | 0.69 / 0.87 / 0.68 | **0.79 / 0.92 / 0.75** | 0.69 / 0.83 / 0.66 | 0.60 / 0.87 / 0.58 |

Off-topic questions (20): nodes listed on average: 4.3 (today) / 4.7 / 5.5 / **5.9** / 4.5 / 4.5. Per query on 970 nodes, the search call only: 59.8 ms for the first configuration (it also pays for warm-up), 29 to 34 ms for the others; not measured under controlled load.

What it shows:

- **The spike is reproduced.** C1 is the spike's S8 (boost 0.3, fill 0.5, plain text): macro r@8 0.79 and MRR 0.53, r@5 0.54, the same figures the spike printed; C4 and C5 match S4 and S7 (r@8 0.64 and 0.74). The implementation computes what the bench computed.
- **The defaults (C3) beat both halves.** Macro r@8 0.63 to 0.82, MRR 0.44 to 0.63, r@5 0.45 to 0.63 over all eight classes; 0.83 to 0.92, 0.58 to 0.75 and 0.60 to 0.79 over the six classes a real store can hold with the built-in edges alone (those six do not depend on planted edges).
- **No class loses r@8** (no cell below today's; fact r@5 and claim r@5 are 0.98 and 1.00 against 0.95 and 1.00). One MRR falls: claim 0.98 to 0.96 (a fact it cites is lifted past it).
- **Largest gains:** `needs` r@8 0.05 to 0.90 and hint r@8 0.80 to 0.97 (MRR 0.29 to 0.89); `related` r@8 0.02 to 0.16 (still the weakest class: the answer is up to 34 nodes); topic r@8 0.36 to 0.68; claim-like r@5 0.10 to 0.48 (its r@8 was already 1.00 through the parent-fact step).
- **Cost:** an unrelated question lists more nodes (5.9 against 4.3 on average): an off-topic query's weak candidates still have neighbours.
- **Exactness, asserted in the bench:** with every layer off, `hybrid_search_edges` returned the same nodes in the same order as `hybrid_search_with` on 426 of 426 queries.

### The old benches at 0/0/false against 0.25.0

`fusion_bench` (`fusion_sweep`, two corpora, weights and graph sweep) and `embed_bench` (`embeddinggemma_q4_speed_memory_and_retrieval_quality_on_this_machine`, which also searches through `memb_rag::search`) were run on this tree with `MEMB_RETRIEVAL_EDGE_BOOST=0`, `_FILL=0`, `_TEXT=false`, and on a clean worktree of the 0.25.0 commit (74f65a5), same machine, release builds.

- **`fusion_sweep` report: byte-identical** (`cmp` on the two files, 3,952 bytes).
- **`embed_bench`: every retrieval-quality figure identical** (lexical-only, the vector rows, hybrid search as shipped: 0.83 / 0.97 / 0.97 / 0.89, and the end-to-end search through memb on the 30-node store). Only wall-clock lines differ (first load, latency percentiles, hot-set build time, memory by a few MiB); those vary run to run on this machine, and the second run, the new tree, was not slower.

### Old binary, both directions (`scripts/search-compat-rehearsal.py`)

A real 0.25.0 binary (built from 74f65a5 in a temp worktree) and the new one, each on a copy of a store the other wrote, with the real model and in-process vectors; programs copied into the scratch folder; every MEMB_* cleared, temp data folders, the embedding services stopped at the end.

1. The old program wrote 2 topics, 4 facts and a claim and built its plain vector index; a vector-only query ("bright red apple" against "scarlet apples") finds the node.
2. The new program on a copy: **before any rebuild** a short-lived `memb search` still finds the vector-only node (the stale vectors stand in; the facts have new text and no vector under it); after a long-lived session built the edge-recipe index it finds it again; **with every layer off it lists exactly what the old program listed** (same titles, same order, using the old program's own index row).
3. The old program on a copy of what the new program wrote: finds the node through its own, untouched plain row, searches, writes a node; the new program reads that store again.
4. With every layer off and no embeddings, the new program lists the same nodes in the same order as the old one on 7 keyword queries.

`PASS` (exit 0). The planted-edge classes were not part of this rehearsal (a store written through the tools holds only built-in edges).

## Tests

- `memb-rag`: 29 tests pass (7 new in `edges`, 7 new in `lib`): the boost goes along the arrow and never against it; two-way and `in` edges; a retracted node has no arrows; the fill reaches neighbours in both directions after the seeds; the parent fact of a claim seed stays ahead of the fill; mentions are `label peer-title`, own out-edges only, capped at 8, retracted peers skipped; settings from the environment with the recommended defaults and invalid values falling back; every layer off equals the search without edges (vectors and keyword-only); the boost lifts the fact a claim points at and not the claim a fact is cited by; the fill lists a neighbour the old expansion never reaches; edge words make a node findable and nothing is written to the node; the adjacency is kept per version and rebuilt when the graph changes; **the edge recipe backfills stale vectors without waiting and leaves the plain set alone** (11 vectors from 1 fresh and 10 stale, nothing embedded by the search, a build embeds exactly the 10 facts with `about topic` in their description, the plain row is still there and complete, the edge row has its own tag); a title edit re-embeds the nodes that point at the edited node and no others.
- `memb`: the settings are in `memb config list/get/set/unset` and validated in config.toml (range 0 to 1), exported to the process environment like `top_k`.

## A1

- **Workspace tests:** `cargo test --workspace --locked --offline --no-fail-fast` (`CARGO_TARGET_DIR=C:	mp	067	arget`): 31 suites `ok`; the 32nd, the `memb` unit-test binary, **did not finish and I stopped it**: `models::tests::status_is_not_ready_when_verification_finds_a_corrupt_file_and_arguments_are_checked` sat blocked for 30 minutes at 44 s of CPU (the same test stalled 15 minutes in the full run of T061 and passes alone). Rerun separately: the 74 other unit tests of that binary `ok`, and that test alone `ok` in 9.3 s. The two T063 flaky tests did not fail. After that run I added two config tests (`config` unit test and `tests/config.rs`): both `ok`.
- **Release build, package, smoke:** `cargo build --release --locked --offline -p memb` in the real tree reports `memb 0.26.0`; `scripts/package.py` wrote `memb.plugin`, `memb-agy.zip`, `memb-codex.zip`; `scripts/smoke-packages.py` exit 0: hooks ok for all three, agy `plugin validate --strict` ok, `PASS: all three packaged binaries shared memory from separate stdio processes`.
- **Real-implementation numbers:** `real_edge_search` above; the exactness assert passed on 426 of 426 queries.
- **Old benches at 0/0/false:** `fusion_sweep` byte-identical to 0.25.0; `embed_bench` retrieval figures identical.
- **Compatibility rehearsal:** `scripts/search-compat-rehearsal.py` against a real 0.25.0 binary: `PASS`, exit 0.
- **Daemon:** PID 13348 and the task `MemberBerriesDaemon` untouched and still running.


## Re-verification after kb-qa rejection (P1, P2) — command -> result

**P1 (background build for every invocation): not reproduced, made explicit and tested.** `main.rs` reaches `set_background_build(true)` only after every other branch (hook, search, daemon, web, proposals...) has returned and `args == ["mcp"]` is checked (`if args != ["mcp"] { usage; exit(2) }`). Hooks never call search at all. The new `crates/memb/tests/background_build.rs` runs the real binary against a counting loopback embedding server and a 24-node store whose facts declare edges (so the edge recipe has no vectors): a hook makes 0 embedding requests; `memb search` makes at most 1 per run (the query) and none after exit; `memb mcp` embeds all 24 nodes in the background. Negative control: with `set_background_build(true)` put at the top of `main()` the CLI test fails ("run 1: 5 embedding requests"); reverted. The comment at the call now says it is mcp-only.

**P2 (adjacency version/load race): fixed.** `fuse_edges` reads `kb_version` first, then loads the nodes; `edges::adjacency(store, all, version)` caches under that earlier version. A write in between can only put newer nodes under an older key (the next search sees the newer version and rebuilds); old nodes can no longer be cached under a newer version. Test: `a_write_between_reading_the_version_and_loading_the_nodes_never_leaves_old_edges_under_the_new_version`.

All with every MEMB_* cleared (cargo runs with the real profile; every memb run in tests uses temp profile/data folders and `MEMB_DAEMON_TASK_NAME=MemberBerriesDaemon-test-<pid>`; the rehearsal clears its own).

| Command | Result |
|---|---|
| `cargo test -p memb --test background_build` | 2 passed (hook/CLI never embed documents; mcp builds in background) |
| same, with `set_background_build(true)` added at top of `main()` (mutation) | `a_hook_and_a_plain_cli_search_never_embed_documents` FAILED: 5 requests; reverted |
| `cargo test -p memb-rag -p memb-store -p memb-core -p memb-ops --lib` | core 21 ok; ops 12 ok; rag 30 ok (3 ignored; includes `with_every_edge_layer_off_the_search_is_exactly_the_search_without_edges` and the new race test); store 38 ok (1 ignored) |
| `cargo test -p memb --bins -- --skip status_is_not_ready` | 75 passed |
| `cargo test -p memb --bins -- status_is_not_ready` (alone; T072) | 1 passed (11 s) |
| `cargo test -p memb --tests` (every memb suite; the unit binary here ran all 76 incl. status_is_not_ready) | all suites ok, 0 FAILED (config 7, curate 7, daemon_task 2, diag 6, embed_service 1, errors 13, form_rename 2, graph_check 2, hooks 9, node_rename 2, setup 30, stdio 12, background_build 2; benches ignored) |
| `cargo build --release --locked --offline -p memb` | `memb 0.26.0` |
| `python -I scripts/search-compat-rehearsal.py <0.25.0 memb.exe> <0.26.0 memb.exe> <empty dir> <gemma dir>` | PASS, exit 0 (both directions; every layer off lists exactly the old program's results; 7 queries identical) |
| `fusion_bench` (`fusion_sweep`) at BOOST=0 FILL=0 TEXT=false, release | ok (400 s); report `cmp` byte-identical to the 0.25.0 report (`C:	mp	067usion-new2.md` vs `fusion-base.md`) |
| `embed_bench embeddinggemma_q4_speed...` at 0/0/false, release | ok (205 s); every retrieval-quality row identical to the 0.25.0 run (timings differ) |
| `python scripts/package.py` | wrote memb.plugin, memb-agy.zip, memb-codex.zip |
| `python scripts/smoke-packages.py` | exit 0: hooks ok x3, agy validate --strict ok, PASS shared memory across three binaries |

Real daemon (PID 13348), task `MemberBerriesDaemon`, `.memberBerries`, user env and the plugin binary were not touched.

## Not verified, limits

- **Synthetic, templated text only** (the spike's corpus). The weights were tuned on seed A; seed B of the spike was a stability check, not a held-out set, and the real implementation was measured on seed A only.
- **The real implementation was measured through `hybrid_search_edges`**, not end to end through the MCP tool. The product path differs from it only in reading the settings from the environment and fetching vectors from the hot set; the rehearsal exercises that path with real binaries on a small store.
- **Planted edges.** `needs` and `related` are written into the redb file by the bench, not through a tool; the built-in forms refuse them. In a real store those two classes cannot exist until the custom forms of T062. The six classes with built-in edges only are reported separately.
- **No real host** called the new behaviour; the reply shape is unchanged here (T071 decides the final one).
- **Claim label.** The bench labels claim edges `backs` (as the spike did); the product default is `cites`. The label words enter the indexed text, so numbers with `cites` may differ slightly. Not measured.
- **Edge-text churn on large graphs** (thousands of facts under one topic) was not measured: renaming such a topic re-embeds all of them, in the background, 16 at a time.
- **Latency** was measured once, not under controlled load.
- **The other embedding backends** (Snowflake, loopback server) take the same code path (the recipe tag is applied to their model tag) and are covered by the unit tests with fake embedders, not by a live run.
