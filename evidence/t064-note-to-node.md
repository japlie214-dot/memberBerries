# T064: rename note to node (0.24.0)

Ticket: memberberries/release/T064. User decision: the atomic knowledge object is a node; no "note" where a user or an agent reads, and in internal type names. Reply keys rename outright (no period emitting both). The surface-by-surface mapping and the do-not-change list are section 2.1 of `evidence/design-pockets-forms.md`.

## T1 checkpoint

- The rename is mechanical (one script with a protected-token list, then hand fixes), and the compiler plus the tests were the check. Nothing stored changed (details below).
- Workspace tests: 31 suites ok, 0 failed (`cargo test --workspace --locked --offline --no-fail-fast`, `CARGO_TARGET_DIR=C:\tmp\t064\target`). The T063 flaky tests did not fail in this run.
- Real old binary: `scripts/node-compat-rehearsal.py` with a 0.23.0 binary built from `git archive HEAD` and the new 0.24.0 binary passes in both directions.
- Release build `memb 0.24.0`, `package.py`, `smoke-packages.py` pass. Daemon (PID 13348) and its task untouched and running.

## What was renamed (before and after)

| Surface | Before | After |
|---|---|---|
| Reply keys | `note`, `notes`, `affected_notes`, `note_id` (retract reply) | `node`, `nodes`, `affected_nodes`, `node_id` |
| Rust types | `Note`, `NoteStatus`, `NotePatch`, `NoteWire`, `LegacyNote`, `PromptNote`, `NoteEmbedder`, `load_all_notes`, `NOTES_TABLE`, `MAX_NOTES`, `search_noted` | `Node`, `NodeStatus`, `NodePatch`, `NodeWire`, `LegacyNode`, `PromptNode`, `NodeEmbedder`, `load_all_nodes`, `NODES_TABLE`, `MAX_NODES`, `search_with_notice` |
| Tool descriptions, server instructions, error and hint sentences, curator prompt, viewer, mirror prose, CLI text | "note" | "node" |
| Docs, wiki, README, example config, plugin skill text, tests, scripts | "note" | "node" |
| Config key | `storage.max_notes` | `storage.max_nodes` (the old name still loads in `config.toml` and works in `memb config get/set/unset`; a set drops the old line) |
| CLI flag | `memb history --note <id>` | `--node <id>`; `--note` still accepted |
| Hook text, `models.rs` message prefix | `note: automatic use is disabled` | `notice: automatic use is disabled` |

Unchanged on purpose, with a test or rehearsal for each: redb table names (`notes_v2`, `revisions_v2`, `meta_v2`, `adjacency_v1`); every key of the stored node record; the revision record key `note_id` (`#[serde(rename = "note_id", alias = "node_id")]`); the curator ledger row key `note_id`; the embedding wire keys `note_id` and `related_note_ids` (rename plus alias); the legacy v1 project file key `notes` (rename, and its migration test fixtures keep `notes`); mirror file names and front-matter keys; curator action names (`KNOWLEDGE_UPSERT`, `CLAIM_ADD`, ...); the evidence-packet hash input `note:{}:{}` (changing it would make every packet look new to the ledger).

## Tests added

- `crates/memb/tests/node_rename.rs`: scans docs, wiki, README, example config, package text, scripts and every crate's `src` for the old word. Allowed only by an explicit list of compatibility names (and the rehearsal scripts that drive old programs). A second test proves the scanner notices the old word and lets the allowed names through.
- `crates/memb/tests/stdio.rs` `node_is_the_only_word_advertised_replied_and_used_in_errors_and_the_old_cli_flag_still_works`: `tools/list` and the server instructions never say note; every tool reply (remember, update, supersede, inspect, search, retract) says node/nodes; the not-found, no-parent, absent-parent, cascade-refusal and bad-argument sentences never say note; `memb history --node` and `--note` both work.
- `crates/memb-store` revision test: a stored revision keeps `note_id` and not `node_id`, and the new spelling is read too. `crates/memb-curator` tests: ledger row and wire records keep `note_id` / `related_note_ids` and read the new spelling.
- `crates/memb/tests/config.rs`: a `config.toml` with `max_notes = 1` still caps the store, `memb config get/set/unset` accept the old name, a set leaves only `max_nodes`.

## Compatibility results

`python scripts/node-compat-rehearsal.py <0.23.0 memb.exe> <0.24.0 memb.exe> <empty dir>` (temp folders, all `MEMB_*` cleared, first run off):

1. 0.23.0 wrote topic, fact, claim and an update (4 revision records).
2. 0.24.0 opened a copy: read every node and revision, replies say node/nodes only (a recursive check for any `note`, `notes`, `affected_notes`, `note_id` key), history works with `--node` and `--note`; it wrote a node, updated, superseded, retracted.
3. 0.23.0 opened a copy of that store: read, searched and listed history of the new program's nodes and revision records and wrote again; 0.24.0 read that again. Output: `PASS`.

Older rehearsal scripts (`form-compat-rehearsal.py`, `migration-rehearsal.py`) now normalise replies with a `norm()` helper so they read either spelling. `form-compat-rehearsal.py` is written for a 0.22.0 binary (it asserts that the old program's replies say `kind`); run against a 0.23.0 binary it stops at that assertion, as designed, so it was not re-run here.

## A1 (mandatory acceptance)

- `cargo test --workspace --locked --offline --no-fail-fast`: exit 0, 31 suites ok, 0 failed.
- `cargo build --release --locked --offline -p memb` in the real tree: `memb 0.24.0`.
- `python scripts/package.py`: wrote `memb.plugin`, `memb-agy.zip`, `memb-codex.zip`.
- `python scripts/smoke-packages.py`: exit 0; hooks ok for all three; agy validate --strict ok; shared memory across stdio processes PASS.
- `node-compat-rehearsal.py`: PASS both directions (above). Scan test and stdio vocabulary test pass.
- Daemon: scheduled task Running and PID 13348 alive after all runs.

## Not verified

- No real host (Claude Code desktop, Codex, Antigravity, Cowork) called the renamed tools. A host that cached its tool list shows old text until it refreshes; the server answers the same inputs.
- The 0.21.0 daemon binary and 0.22.0 binary were not run against a 0.24.0 store; the 0.23.0 binary was, and the record formats and table names are unchanged since 0.21.0.
- Persisted keys in the curator ledger and embedding wire are covered by unit tests of the serialised form, not by a rehearsal with a live curator run.
- `form-compat-rehearsal.py` and `migration-rehearsal.py` were updated but not run against their intended old binaries.
- Prose in `evidence/` history files and `CHANGELOG.md` entries before 0.24.0 keep the word note as written (the ticket says history stays).
