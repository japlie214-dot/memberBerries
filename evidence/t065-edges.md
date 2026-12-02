# T065: first-class edges (version 0.25.0)

Date: 2026-12-02. Branch build/memb at 3fe176b (0.24.0) plus the uncommitted change. Ticket memberberries/release/T065. Design source: `evidence/design-pockets-forms.md` revision 3, section 3.

## T1 checkpoint

Done when: an edge is an arrow between two nodes (`out`, `in` or `both` relative to the node that declares it) with a free label of 1 to 10 characters, stored once on the declaring node; every Fact has 1 to 8 edges to active Topics (default label `about`), every Claim 1 to 8 edges to active Facts (default label `cites`), the built-in slots accept any label; `parents` stays derived and is still written so older binaries read new stores; input `parents` is the shorthand; replies carry `edges` and never `parents`; old data is read as it is and checked only when its edges are written; `memb graph check` lists nodes that break the built-in rules without changing anything; search ranking is untouched.

What changed, by crate:

- **memb-core:** `EdgeDir`, `Edge`, `EdgeSpec`, `edges_to`, `Form::default_edge_label`, `validate_edge_label`, `canonicalize_edges`, `normalize_edges`, `ValidDraft`; `Node.edges` replaces `Node.parents` (methods `parent_ids`, `has_edge_to`, `remove_edges_to`, `retarget_edges`); `Draft` and `NodePatch` carry `edges` and read `parents` as the short form (both at once is refused); `NodeWire` derives edges from `parents` when a record has no `edges`.
- **memb-store:** target checks (`verify_edge_targets`, `verify_stored_edges`) on remember, update, supersede and both rollbacks; retract cascades, the adjacency index and the one-hop expansion read edges; `stored_node_value` and `stored_rev` add the derived `parents` and the `kind` copy; v1 migration builds default-labelled edges; `graph()` carries `edges`; new `graph_check`; classifier patterns follow the new sentences.
- **memb-curator, memb-ops, memb:** merge proposals keep the survivor's labels (short `parents` form unless a label is not the default); the mirror's `## Parents` is `## Edges`; the tools take `edges`; fixed error sentences say edge; `memb graph check`; the viewer adapter derives the page's `parents` from out-edges.

## Design choices where the design was ambiguous (the more conservative option each time)

1. **Built-in forms accept only `out` edges and one edge per target.** `in`/`both` are in the model, the stored form and the unit tests, but `normalize_edges` refuses them for a topic/fact/claim with the sentence "the edges of a fact or claim must point out of it". The tool schemas advertise `to` and `label` only (no `dir`); `dir` is still parsed so the refusal can be specific.
2. **Labels are trimmed, not rejected for surrounding spaces**; length counts characters after trimming (1 to 10, and at most 40 bytes); control characters, line breaks and anything `reject_secrets` matches are refused.
3. **`parents` plus `edges` in one call is refused** (the tool's argument rule), not merged.
4. **The curator's model-facing wire keeps `parents`** (`KNOWLEDGE_UPSERT`, `CLAIM_ADD`, `CLAIM_SUPERSEDE`) and the ledger keeps its JSON: a merge proposal is written as `parents` when every label is the default (so the 0.21.0 daemon reads it) and as `edges` when a label is not.
5. **A merge keeps the survivor's labels** and adds the duplicate's other targets in target order (the old code sorted the union of ids).
6. **A v1-migrated node with parents that has no default label** (a topic with parents) gets the neutral label `parent`; `memb graph check` lists it.
7. **`retarget_edges` removes then appends**, keeping the first edge's label and direction, which is what moving a fact to another topic always did to its parent list.
8. **`parents` copy order** is the out-edges' order, without repeats.
9. **Rollback re-validation is stricter in one way:** a restored node's edges must equal their normalised form (a record with non-canonical edges is refused); before it was the shape rule only.
10. **`graph check` opens the store like every other command** (the store version init runs) and then only reads; it checks active nodes, plus a raw read of each record to compare the stored `parents` copy with the edges.
11. **The graph feed (`Store::graph`) keeps `parents` and adds `edges`; the viewer page still reads `parents`**, derived by the adapter from out-edges (the viewer is not changed otherwise).
12. **Mirror labels are sanitised** (characters a Markdown or wiki-link reader acts on are replaced), because a label is free text.

## Before and after

| Surface | 0.24.0 | 0.25.0 |
|---|---|---|
| `remember` / `supersede` input | `parents: [ids]` | `edges: [{to, label?}]`; `parents` accepted, not advertised |
| `update` input | `parents: [ids]` | `edges: [{to, label?}]`; `parents` accepted, not advertised |
| node in every reply | `parents: [ids]` | `edges: [{to, label}]` (`dir` only when not out); no `parents` |
| stored node | `parents` | `edges` and a derived `parents` (and the `kind` copy) |
| stored revision before/after | `parents` | the same two keys as the node |
| mirror file | `## Parents` | `## Edges` (`- about -> [[topic-3]]`) |
| error sentences | "a parent id does not refer to an existing node" and the like | "an edge target does not refer to an existing node", "an edge label must be 1 to 10 characters", ... |
| `revisions` `changed` list | `parents` | `edges` |
| CLI | | new `memb graph check` |
| default labels | none | `about` (fact), `cites` (claim) |

## Results

- **Workspace tests:** `cargo test --workspace --locked --offline --no-fail-fast` (CARGO_TARGET_DIR=C:	mp	065	arget, MEMB_* cleared) exit 0: 32 result blocks ok, 331 passed, 0 failed. Neither known flaky T059/T063 test failed in this run. One test was added after that run (the viewer adapter test, `the_page_gets_one_parents_entry_per_out_edge_as_string_ids`, in the `memb` binary's unit tests); it passes on its own and changes no shipped code.
- **New tests:** memb-core `edge_tests` (11: label length 0/1/10/11 and characters-not-bytes, trimming, control characters, credentials, exact comparison, duplicates and the out plus in merge, the 32 cap, the built-in shape rules, default labels, direction refusal, serialization without `dir`, the `parents` short form, old records with only `parents`, edges winning over parents, `parent_ids`, `retarget_edges`); memb-store `edge_store_tests` (10: stored `edges` plus derived `parents` and `kind`, replies without `parents`, the target rules on remember/update/supersede, edges untouched by a rename, rollback of labelled edges (single and grouped), an old record with only `parents`, retract cascades with labels, the sole-linked refusal, a migrated v1 graph with `graph_check`, a disagreeing `parents` copy, expansion over labelled edges); memb-curator (2 merge tests: labels kept and the short form); memb-ops (mirror label sanitising and arrows); stdio (`edges_carry_a_label...`, plus the updated validation sentences and eleven new refusal cases); `tests/graph_check.rs` (the real binary: a clean graph, usage, a migrated graph listed without node text, nothing changed).
- **Compatibility rehearsal:** `scripts/edge-compat-rehearsal.py` PASS against a real 0.24.0 binary built from git 3fe176b (debug build of that commit in a temp worktree, removed afterwards) and the new debug build: 0.24.0 writes a store; 0.25.0 reads a copy (old parents are out-edges with the default label, no reply carries `parents`), writes labelled edges (own label, `refutes`, `backs`, a moved edge), the `parents` short form, and refuses an inward edge, a label of 12 characters and `parents` plus `edges`; 0.24.0 then reads a copy of that store (its `parents` equal the edge targets), lists the history, rewrites two nodes that carry labelled edges and writes a claim; 0.25.0 reads that again: targets survive, the rewritten nodes' labels read back as the default, a node the old program did not rewrite keeps its label; `memb graph check` on the final store reports nothing.
- **Release build:** `cargo build --release --locked --offline -p memb` in the real tree: `memb 0.25.0`; `python scripts/package.py` wrote `memb.plugin`, `memb-agy.zip`, `memb-codex.zip`; `python scripts/smoke-packages.py` exit 0 (hooks ok for the three, agy validate --strict ok, PASS shared memory across stdio processes).
- **Daemon:** the scheduled task is Running and PID 13348 is alive (read-only checks; the daemon, the task, the real data folder, `bin\memb.exe` and user variables were not touched).

## Not verified

- No real host (Claude Desktop, Codex, Antigravity) called the new `edges` argument.
- **Two-way (`both`) and inward (`in`) edges cannot be produced through the tools yet** (the built-in forms refuse them, by design choice 1), so old-binary readability of such a stored edge is covered by the core and store unit tests (parse and stored form) and by construction (an older program ignores the `edges` key), not by a rehearsal run.
- The 0.21.0 daemon binary itself was not run against a 0.25.0 store: the rehearsal used a real 0.24.0 binary, whose stored-node reader is the same shape as 0.21.0's for this purpose (it requires `kind` and `parents`, ignores unknown keys).
- Search ranking is untouched on purpose (T066); the edge labels are not used by search.
- `memb graph check` was run only on temp stores; it was not run on the user's real store (off limits to this work).
- The viewer was not opened in a browser; its adapter is covered by the `viewer.rs` unit test above and derives `parents` from out-edges.

## A1 (acceptance)

Plan item A1 (`cargo test --workspace --locked --offline`; release build 0.25.0; `package.py`; `smoke-packages.py`; compatibility rehearsal PASS): all five done, results above.
