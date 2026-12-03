# T062 P2: pocket storage, the `pocket` argument and embedding at write

Ticket: `memberberries/release/T062`, plan node B2 (phase P2 of evidence/design-pockets-forms.md revision 3, sections 6, 7, 12 and 13).
Base: ad80a87 (0.29.0) plus the merge of P1 (`memb-forms`, abc97f4). No version bump and no CHANGELOG entry: the parent decides when to release.

## What P2 adds

| Where | What |
|---|---|
| `memb-store/src/pocket.rs` (new) | Pocket ids (`[a-z][a-z0-9-]{0,31}`, no trailing `-`, no `--`, the reserved list of section 13 including the Windows device names); `Store::create_pocket` (internal until P3), `Store::open_pocket` (never creates), `pocket_ids`, `Store::update_pocket_meta` (internal until `update_pocket`), `pocket_meta_v1` (id, title, description, enabled, mode, attached forms, times, `schema: 1`) in the pocket's own redb; the pockets admin lock `pockets/.admin.lock` (shared while a pocket is opened, exclusive while one is created); plain-folder checks (no link, junction or file at `pockets/` or `pockets/<id>`); limits 16 pockets and 20,000 nodes each; the write rules `check_pocket_write` (switched on, read-write, form attached). |
| `memb-store/src/lib.rs` | `Store` knows its pocket (`pocket_id()`, `max_nodes()`); `remember` and `supersede` stamp the node with it; `remember`, `update`, `supersede` and `retract` call `check_pocket_write` first (the Memory Pocket has no record and no rules); `Store` derives `Debug`. Nothing else in the Memory Pocket path changed. |
| `memb-store/src/kind.rs` | Pocket sentences classified (invalid, not found, limit, data folder, busy, damaged); the completeness test now scans `pocket.rs` as well as `lib.rs`; every pocket message is in the sample table. |
| `memb-rag/src/lib.rs` | `embed_after_write(store, id)`: best effort, bounded by 3 s on a worker thread, never starts the embedding service (a thread flag turns the service call into "short deadline, no start"), stores the vector under the same key search uses (model tag, title and the indexed description including the edge words); answers `Embedded`, `NoBackend` or `Pending`. |
| `memb/src/main.rs` | Optional `pocket` on `remember`, `search`, `inspect`, `update`, `supersede`, `retract` (default `memory`; a custom pocket is opened for the call only; a switched-off pocket refuses every call); after a successful write the node is embedded and a pending embedding adds `notice`; the outline names the pocket searched (an empty result in `lab` says `pocket lab`); fixed sentences for the pocket refusals; the schema and the tool rules mention `pocket`. |
| Docs | `wiki/Memory.md` (a Pockets section and the tool table), `wiki/Phase-Coverage.md` row 32. |

## The fixed sentences

| Situation | Reply |
|---|---|
| unknown id, or a reserved id (`default`, `all`, ...) | `no such pocket: use "memory" or the id of an existing pocket` (nothing is created) |
| an id that is not valid | `pocket must be "memory" or the id of a pocket (a to z, 0 to 9 and -, starting with a letter, 32 characters at most)` |
| `enabled` false | `that pocket is switched off` |
| mode `read-only` | `that pocket is read-only` |
| a form that is not attached | `that form is not attached to this pocket` |
| embedding pending after a write | `notice`: `saved; it will be searchable by meaning once the embedding backend answers` |

No reply quotes the id, a path or node text; the tests assert it.

## Command-to-result table

All runs: `CARGO_TARGET_DIR=C:\tmp\p2`, the real USERPROFILE and LOCALAPPDATA, every `MEMB_*` variable unset, temporary data folders, throwaway task name. No real store, task or daemon.

| Command | Result |
|---|---|
| `cargo test -p memb-store` | 50 passed, 1 ignored (12 new pocket tests: id rules and reserved list, create and never-create, missing data folder, silo and per-pocket numbering, Memory Pocket file byte-identical after pocket writes, 16-pocket and node limits, attach/read-only/off checks on remember, update and retract, damaged record, junction at `pockets/` and at `pockets/<id>` with nothing written through it, six concurrent creates of one id leave one pocket, a held lock on one pocket delays neither another pocket nor memory; the classification completeness scan includes `pocket.rs`). |
| `cargo test -p memb --test pockets` | 7 passed: silo and ids, the fixed sentences and no path, rules through the tools, the schema (`pocket` optional, only on the six node tools), embedded right away in every pocket (vectors found in the memory file and in the lab file under the search key, a fact under its indexed text), a down backend (the write succeeds, the reply has the notice, under 8 s), no backend (the reply is exactly what it was). |
| Negative controls on `pockets` | With `embed_at_write` forced to "not pending" and the attached-form check removed: 3 of the 7 failed (the down-backend notice, the attached-form refusal, the vector at write); both mutations were restored and the 7 passed again in the next full run. |
| `MEMB_OLD_MEMB=C:\tmp\t0690\debug\memb.exe cargo test -p memb --test pocket_compat -- --ignored` | 1 passed. A real 0.29.0 program (the build before pockets) read nodes the new build wrote, byte for byte (`inspect` replies equal), found them by search, wrote a claim and an update to the Memory Pocket beside a `pockets/` folder; the new build read both back and its lab pocket was intact. |
| `cargo test --workspace --offline --no-fail-fast` (first run) | 5 failures: `node_rename` (my test string `scratch notes`, renamed), `config` embedding settings (its seeding write now reaches the configured port; the test drains the listener after seeding), and three timing failures under full parallel load that passed alone (`background_build` and `stdio`, "store is busy" after a 3 s lock wait; the curator `the_command_gets_stdin_and_memb_internal...` took over 10 s). |
| `cargo test -p memb` (after the two fixes) | every test passed, including `node_rename` 3, `config` 7, `background_build` 2, `stdio` 12. |
| `cargo test --workspace --offline --no-fail-fast` (final) | exit 0, 0 failed (see the last section) |

## Deviations from the directive and the design

1. **`FormName` and custom-form nodes are not built.** `Node.form` is still the three-value `Form` enum (about 270 uses across the crates). A custom form cannot be written into a node yet, so the pocket's attached list holds only `topic`, `fact` and `claim`, and `create_pocket` refuses anything else. P3 (`define_form`) is where a custom form first exists, so it is where `FormName` has to land; doing it here would have changed every crate for a feature nothing can reach.
2. **The write paths still use the compiled validators, for the Memory Pocket and for custom pockets.** The generic check of P1 (`memb-forms`) is proven equal to them by the differential test (3,193 cases) but is not switched on: its error sentences differ from the compiled ones, and the Memory Pocket's replies and error sentences must stay byte-identical (the `errors` and `stdio` tests pin them). It becomes the write path for custom forms together with `FormName`.
3. **The admin lock is held only while a pocket is opened or created.** Delete, restore and purge (P3 and P4) will hold it for the whole operation, as section 6 says.
4. **A write notice appears only when a configured backend gave no vector.** The design says "no backend configured" is also a notice; it would put a new key into every Memory Pocket write reply on a machine with no embeddings, which the directive forbids. This follows the `embed_offline` rule of T069.
5. **The CLI and the hooks are Memory Pocket only**, as designed: `memb search`, `memb mirror`, `memb rollback`, the daemon, the curator and capture take no `pocket`.
6. **The pocket node limit is 20,000 and not configurable**; it is also clamped by the store's own ceiling.
7. **The embed at write loads every node of the pocket once** (to compute the indexed text with the edge words). It runs outside the write lock, but a very large pocket pays a full read per write. An optimisation (embed the title and description plus the node's own edge words without loading the whole pocket) is possible and was not needed for the 20,000-node ceiling.
8. **A node whose indexed text depends on another node's title** (an edge word that names a peer) is not re-embedded when that peer is renamed; its vector is refreshed by the existing lazy backfill on the next search, as before.
9. **`update` and `retract` do not embed a retracted node**; a retracted node is not indexed.

## Not verified

- The real embedding model and the shared embedding service were not exercised; the embedding tests use the loopback fake server. The service-side `no start, 3 s` path (`WRITE_EMBED` in `service_embed`) compiles and is covered only by the bounded worker thread, not by a test with a real pipe service.
- The old-binary rehearsal ran against a 0.29.0 debug build (`C:\tmp\t0690\debug\memb.exe`), not against 0.21.0, 0.22.0 or 0.23.0; that matrix is P7.
- The Task Scheduler tests (`#[ignore]`) and the host checks (Claude desktop, Codex, Antigravity) were not run; the plugin packages were not rebuilt.
- Load-sensitive timing tests (`background_build`, `stdio`, the curator backend test) fail intermittently in a full parallel workspace run on this machine and pass alone; they were not changed beyond the two edits above.
- `memb doctor`, uninstall and `inspect` with pockets are P5.
- A pocket folder deleted between `open_pocket` and the next store call would be recreated empty by `acquire_os_lock` (`create_dir_all`); the admin lock and the plain-folder check make this impossible for create and open, and delete (P3) will hold the admin lock.

## Final workspace run

`cargo test --workspace --offline --no-fail-fast` on the final tree: exit 0, 41 test binaries ok, 0 failed (the T072 models test did not stall; the load-sensitive tests passed in this run). `cargo clippy -p memb-store -p memb-rag -p memb --all-targets`: exit 0; the one warning in the new code (a redundant closure in `pocket.rs`) was fixed afterwards and the store unit tests rerun; the other warnings are in code this ticket did not touch.
