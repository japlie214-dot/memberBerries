# T062 P7: compatibility with older programs, docs, packages (on top of 2266f56)

No code of the program changed in P7. Added: `scripts/pocket-compat-rehearsal.py`, the compatibility matrix in `wiki/Install.md`, Phase-Coverage row 36, two sentences corrected in `wiki/Install.md` (tool count) and `wiki/Operations.md` ("writes nothing"), and one name added to the scan skip list in `crates/memb/tests/form_rename.rs` (the new script must name the old input `kind`, like the two older rehearsal scripts). No version bump, no push.

## Older programs

Real builds from git, in temp worktrees (`C:\tmp\p7\src-<version>`, separate target dirs, every MEMB_* cleared): 0.21.0 (37ee85e), 0.22.0 (a3752c6), 0.23.0 (3b271ed), 0.24.0 (50e3b16), 0.25.0 (74f65a5), 0.29.0 (ad80a87), and 0.3.0 (e40d8be) for the migration rehearsal. The new program is this tree's debug build. Every run used temp data folders, a throwaway task name (`MemberBerriesDaemon-test-*`), `MEMB_NO_FIRST_RUN`, and never the real data folder. After the runs: daemon PID 13348 alive, task `\MemberBerriesDaemon` Running.

| Command | Result |
|---|---|
| `python -I scripts/pocket-compat-rehearsal.py <new> <dir> <0.21.0> <0.22.0> <0.23.0> <0.29.0>` | PASS. For each: the older program searches and inspects the Memory Pocket nodes the new program wrote (topic, fact, claim) and writes a claim the new program reads back; a `config.toml` with a `[pockets]` table is refused (store untouched), the same file with the table commented out is read again; the older program on a custom pocket's folder answers an error for the custom-form node (three calls, the server keeps answering), the reply does not echo the node, and the node is unchanged when the new program reads it back |
| same script with `<0.24.0> <0.25.0>` | PASS, same results |
| positive controls inside the script | the config `memb setup config` writes, the shipped `config.example.toml`, and a known table (`[retrieval] top_k`) are read by 0.29.0; for older programs they are read once the keys added later are removed (see findings) |
| `python -I scripts/node-compat-rehearsal.py <0.23.0> <new> <dir>` | PASS (both directions, no old key in any reply) |
| `python -I scripts/form-compat-rehearsal.py <0.22.0> <new> <dir>` and with `<0.21.0>` | PASS, PASS |
| `python -I scripts/edge-compat-rehearsal.py <0.24.0> <new> <dir>` | PASS, `memb graph check` on the final store: no problems |
| `REHEARSAL_HOLD_SECONDS=90 python -I scripts/search-compat-rehearsal.py <0.25.0> <new> <dir> dist\embedding-runtime\gemma2-onnx-q4-daa72c51` | PASS with the real EmbeddingGemma model: vector-only node found before and after the rebuild, with every layer off the new program lists what the old one lists on 7 queries, the old program reads and writes what the new one wrote |
| `python -I scripts/migration-rehearsal.py <0.3.0> <new> <dir>` | runs to "REHEARSAL DONE" (it prints, it asserts nothing at the end): migration of a copy works, live and backup untouched, an old binary can write to the migrated copy, and the new program then refuses that store as damaged. The same run with 0.29.0 as the new program prints the same refusal, so it is not caused by pockets |
| `MEMB_OLD_MEMB=<0.29.0> cargo test -p memb --test pocket_compat --test custom_form_compat --test pocket_health --test setup -- --ignored` | 8 tests passed (pocket_compat 1, custom_form_compat 1, pocket_health 1, setup 5 including the real Task Scheduler cases under throwaway names) |

### Matrix (also in `wiki/Install.md`)

| older program | Memory Pocket written by the new program | config with `[pockets]` | config the new program writes | node of a custom form |
|---|---|---|---|---|
| 0.21.0, 0.22.0, 0.23.0 | read and written | refused | refused (`storage.max_nodes`, `retrieval.edge_*`) | refused, node unchanged |
| 0.24.0, 0.25.0 | read and written | refused | refused (`retrieval.edge_*`) | refused, node unchanged |
| 0.29.0 | read and written | refused | read | refused, node unchanged |

### Negative controls

| Control | Result |
|---|---|
| the new program named as the "older" program in `pocket-compat-rehearsal.py` | FAILS ("the store changed under a refused config"): it accepts the `[pockets]` table, so the script tells a refusing program from an accepting one |
| inside the script: a known table, the commented-out `[pockets]` and the stripped generated config must be read | they are asserted; the refusal is therefore about `[pockets]` and nothing else |
| `smoke-packages.py` with two tools removed from `EXPECTED_TOOLS` (temporary copy, deleted) | AssertionError on the tool list |

### Findings

1. **A config written by this build is refused by older programs for reasons that are not pockets.** `storage.max_nodes` (0.24.0 renamed `max_notes`) is refused by 0.21.0 to 0.23.0; `retrieval.edge_boost`, `edge_fill`, `edge_text` (0.26.0) are refused by everything before 0.26.0. They are active lines in the generated config and the example. Going back that far needs those keys deleted. Not changed here: the `[pockets]` table was the only one in P7's scope. If wanted, the same comment-out treatment would fix it (the keys equal their defaults).
2. A node of a custom form is unreadable to every older program, as designed. Pointing an older program at a pocket folder by hand gives an error and leaves the node unchanged. The file bytes may change (the older program opens its own tables), which is why the earlier sentence "writes nothing" was corrected in `wiki/Operations.md`.
3. The 0.3.0 migration rehearsal ends with the new program refusing a migrated store that the 0.3.0 program wrote to afterwards. Same on 0.29.0, so it predates pockets; the migration is one way.
4. `setup.rs`'s ignored real-task test left a PowerShell module cache (`crates/memb/Microsoft\...\ModuleAnalysisCache`) in the source tree (the fake `LOCALAPPDATA` plus the working directory). I deleted it; it is untracked and not committed. A later test run could recreate it.

## Docs and packages

- Terminology pass over `README.md`, `wiki/*`, `packages/*`, `config.example.toml`: no "note" for a node, no `kind` for a form (`node_rename` and `form_rename` scans pass). `wiki/Install.md` said the packages expose "the exact ten-tool list": corrected to the eighteen tools (what `smoke-packages.py` asserts).
- `packages/*` manifests are at 0.29.0 (no bump in P7). The plugin skill text (`packages/cowork/skills/memb/SKILL.md`) already covers pockets, forms, `list_pockets`, `describe_form`, the owner's switches and the untrusted form instruction.
- `cargo build --release --locked --offline -p memb` (2m05s): `memb 0.29.0`. `python -I scripts/package.py` wrote `memb.plugin`, `memb-agy.zip`, `memb-codex.zip` into `dist/` (ignored by git). `python -I scripts/smoke-packages.py C:\tmp\p7`: hooks ok for all three, `agy plugin validate --strict` ok, PASS (three packaged binaries shared memory from separate stdio processes, eighteen tools). Nothing was published.

## Tests

`cargo test --workspace --locked --offline --no-fail-fast`: 487 passed, 2 failed, 33 ignored. The two failures were mine: `form_rename` (`kind` in the new script) and `node_rename` (`notes` in the new script). After the fix (skip-list entry for the old input name; variable renamed) both scans pass: `form_rename` 2, `node_rename` 3. The full workspace run was not repeated after that fix.

`memb-embed` `a_service_answers_pings_and_embeddings_errors_and_many_clients_at_once`: 5 of 5 alone, and it passed in the workspace run (the single failure in P5 did not recur here). Flaky under load once; not explained.

## Not verified

- Builds 0.26.0, 0.27.0 and 0.28.0 (0.29.0 stands for them; same config keys, not run).
- Host checks: Claude Cowork import, Codex and Antigravity real-host installs of these packages.
- The 24 h and 48 h daemon gates, and a real logon start.
- `memb graph check` on the real store (agents never open it).
- The kb-qa audit of P1 to P7 (none of it is certified), the version bump and CHANGELOG entry, the push.
- The workspace run after the last small fix (only the two scan tests were re-run).

## Follow-up: generated config no longer names keys older programs refuse

The P7 finding (older programs refuse `storage.max_nodes` before 0.24.0 and `retrieval.edge_boost`, `edge_fill`, `edge_text` before 0.26.0) is fixed the same way as `[pockets]`: `config.example.toml`, and so the file memb writes on first run, carries those four keys as comments (their values are the defaults, so nothing changes for the new program).

| check | result |
|---|---|
| `cargo test -p memb --bin memb setup::` (new `the_generated_config_names_no_key_an_older_memb_refuses`: no active key, still documented, defaults unchanged, `config set` writes it active, `unset` returns the exact text) | 24 passed |
| `scripts/pocket-compat-rehearsal.py` with 0.21.0, 0.23.0, 0.25.0, 0.29.0 (generated config and example are read by each; every older program that predates a key refuses the same text with that key made active) | PASS, config column now "reads it" for all rows |
| negative control: `config.example.toml` with `max_nodes` made active, run against 0.21.0 | fails: `unknown field max_nodes` on the example |

## Final-build re-run (0.30.0)

Re-run after the kb-qa rejection of T062 (Case C089): the A1 clause "0.21.0, 0.22.0 and 0.23.0 programs read and write a Memory Pocket store written by the final build" and the B5 and B6 tests had only been run on pre-0.30.0 trees. Tree: build/memb at 3ae9adc (0.30.0). New program: `cargo build --release -p memb --locked --offline` into a separate target (`C:\tmp\p10`), `memb 0.30.0`. Older programs: the debug builds from git under `C:\tmp\p7` (0.21.0, 0.22.0, 0.23.0, 0.24.0, 0.25.0, 0.29.0, 0.3.0). Every run used temp folders, MEMB_* cleared, throwaway task names; the real data folder, daemon PID 13348 and task MemberBerriesDaemon were not touched.

| Command | Result |
|---|---|
| `python -I scripts/pocket-compat-rehearsal.py <0.30.0> <dir> <0.21.0> <0.22.0> <0.23.0> <0.24.0> <0.25.0> <0.29.0>` | PASS for all six: each reads and writes the Memory Pocket the 0.30.0 build wrote; each refuses a `[pockets]` table and reads the generated config and the example; each refuses a custom-form node with no echo, node unchanged |
| `python -I scripts/node-compat-rehearsal.py <0.23.0> <0.30.0> <dir>` | PASS: compatible in both directions |
| `python -I scripts/form-compat-rehearsal.py <0.22.0> <0.30.0> <dir>` | PASS |
| `python -I scripts/form-compat-rehearsal.py <0.21.0> <0.30.0> <dir>` | PASS |
| `python -I scripts/edge-compat-rehearsal.py <0.24.0> <0.30.0> <dir>` | PASS (`memb graph check` on the final store: no problems found) |
| `REHEARSAL_HOLD_SECONDS=90 python -I scripts/search-compat-rehearsal.py <0.25.0> <0.30.0> <dir> dist\embedding-runtime\gemma2-onnx-q4-daa72c51` | PASS with the real EmbeddingGemma model: vector-only node found, 7 queries equal with every layer off, old program reads and writes what the new one wrote |
| `python -I scripts/migration-rehearsal.py <0.3.0> <0.30.0> <dir>` | prints rather than asserts; same known one-way result as in P7 (the new program refuses a store the 0.3.0 program wrote to after migration) |
| `cargo test --locked --offline -p memb --test pocket_health --test pocket_compat --test custom_form_compat -- --ignored` with `MEMB_OLD_MEMB` = 0.29.0 | 3 passed (the old-binary tests, including the B5 `pocket_health` one) |
| `python -I scripts/package.py`, then `python -I scripts/smoke-packages.py C:\tmp\p10\smoke` | PASS: hooks ok for all three packages, `agy plugin validate --strict` ok, three packaged binaries shared memory over separate stdio processes |
| `cargo test --workspace --locked --offline --no-fail-fast` (target `C:\tmp\p10`, includes `pocket_health` 8 passed, the uninstall and setup tests, node_rename and form_rename scans) | exit 0, 48 programs, 490 passed, 0 failed, 33 ignored; no flaky test this run (the memb-embed service test passed) |

Not re-run or still unverified: builds 0.26.0 to 0.28.0 (0.29.0 stands in), host checks, the real daemon gates, `memb graph check` on the real store.
