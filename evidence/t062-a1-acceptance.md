# T062 A1: acceptance run of pockets and forms (0.30.0, build/memb at 45df457)

The worked example of `evidence/design-pockets-forms.md` section 16, run on a real **release** build (`memb 0.30.0`) in a temp profile, over stdio (`memb mcp`) and the owner's CLI, plus the protections of the Memory Pocket and the built-in forms, the workspace test run and the package smoke. Added: `scripts/pockets-acceptance.py` (84 checks). No program code changed. No version bump, no push.

Every run used temp folders (`C:\tmp\p9-run*`), `MEMB_DATA_DIR` set to that folder, every other `MEMB_*` variable cleared, `MEMB_NO_FIRST_RUN`, `MEMB_NO_TASK_SETUP`, `MEMB_NO_TASK_START`, `MEMB_EMBED_DISABLE`, and the throwaway task name `MemberBerriesDaemon-test-pocketacceptance`. The real data folder, daemon PID 13348 and task `MemberBerriesDaemon` were not touched. Cargo used `CARGO_TARGET_DIR=C:\tmp\p9` (mutations: `C:\tmp\p9m`) with the real USERPROFILE/LOCALAPPDATA.

## Commands and results

| Command | Result |
|---|---|
| `cargo build --release --locked --offline -p memb` (target `C:\tmp\p9`) | `memb 0.30.0`, 2m26s |
| `python scripts/pockets-acceptance.py C:\tmp\p9\release\memb.exe <empty dir>` (first run) | 79 of 80: one check was too strict: it expected the sentence `that pocket is read-only`, the CLI's owner switch answers `that pocket is read-only by the owner (config pockets.read_only)` (the layered sentence of P4). The check now asserts the prefix for the owner switch |
| same script after adding step 10b (the pocket's own mode set by `update_pocket mode`, which the store enforces) | **84 of 84 passed**, exit 0 |
| `cargo test --workspace --locked --offline --no-fail-fast` (target `C:\tmp\p9`, 0.30.0 tree) | exit 0: 48 test programs, **490 passed, 0 failed, 33 ignored** (ignored are the real-host and older-binary tests; the older-binary ones ran in P7). No flaky test this time, including the `memb-embed` service test |
| `cargo build --release` binary copied to `target\release\memb.exe`; `python -I scripts/package.py` | `memb.plugin`, `memb-agy.zip`, `memb-codex.zip` in `dist/` (ignored by git) |
| `python -I scripts/smoke-packages.py C:\tmp\p9-smoke` | PASS: hooks ok for all three, `agy plugin validate --strict` ok, three packaged binaries shared memory from separate stdio processes, eighteen tools |

### What the 84 checks cover (step numbers = design section 16)

| Step | Checks | Result |
|---|---|---|
| 1 tool list | 18 tools; the eight pocket and form tools are listed | pass |
| 2 `define_form` | reply is exactly `{"form":"decision","version":1,"changes":["new form"],"attached_to":[]}` | pass |
| 3 `create_pocket` | `project-x` is `on`, `decision` attached, the pocket is a folder with its own `memory.redb` | pass |
| 4 `describe_form` | template names `edges (slot basis): 1 to 4 arrows out to nodes of form decision`; the instruction appears only here, labelled untrusted; without a form: topic, fact, claim, decision | pass |
| 5 validation | `remember` without a basis is refused; the sentence names `slot "basis"` and `1 to 4`; no node title or rationale in it | pass |
| 6 additive update | `update_form` min 1 to 0 gives version 2 with the change `slot basis: min 1 -> 0`; the first decision is written at `form_version` 2 in `project-x` | pass |
| 7 edges and fields | no label takes the default `follows`; free label `refutes` accepted; an 11-character label refused (`1 to 10 characters`); bad enum names the property and values; missing required property named; an edge to a missing node refused | pass |
| 8 siloed search | found with `pocket: project-x`; the same query without `pocket` never sees it; a Memory Pocket node is never found from `project-x` | pass |
| 9 refused delete | `delete_form` refused while attached (`form "decision" is attached to pocket "project-x"`); detaching a form that nodes use refused | pass |
| 10 read-only | `memb pocket read-only` then the write is refused with the owner sentence, reads still work, `read-write` restores the write; the pocket's own `update_pocket mode read-only` refuses the write with the fixed sentence `that pocket is read-only` and `read-write` restores it | pass |
| 11 trash | a stale `node_count` refused with the live count; a wrong id echo refused; nothing moved after either; the right count moves the folder to `pockets/.trash/project-x-<timestamp>`; `delete_form` refused while the trashed pocket uses it; the trashed pocket cannot be searched; `memb pocket trash` lists it; `memb pocket restore project-x` brings it back and its nodes are searchable again; `list_pockets` shows it `on` | pass |
| 12 protections | six tool calls on `memory` (create, update title, switch off, read-only, detach, delete) each answer exactly `the Memory Pocket is built in and cannot be changed`; for each of `topic`, `fact`, `claim`, `knowledge`: `define_form`, `update_form` (definition), `update_form` (retire), `delete_form` each answer exactly `built-in forms cannot be changed`; CLI `pocket create/update/disable/read-only/delete` on `memory` refused (exit 1, the same sentence); CLI `form retire fact`, `form delete topic --yes`, `form unretire claim`, `form define` with a built-in name refused; config `pockets.off` and `pockets.read_only` naming `memory` refused; `config.toml` byte-identical afterwards; the forms registry file hash unchanged; the Memory Pocket still takes a write; the built-ins are still exactly topic, fact, claim | pass |
| 13 privacy | across every reply of the run: no temp path, no `memory.redb` or `forms.redb`, and no refusal repeats a node title or rationale | pass |

## Negative controls (mutate a copy, build, run the script, expect failures, restore by hash)

The copy is `C:\tmp\p9-mut` (crates, `Cargo.toml`, `Cargo.lock`, `config.example.toml`, `scripts\install-daemon-task.ps1`), built with `CARGO_TARGET_DIR=C:\tmp\p9m`. The repository tree was never mutated. After each run the mutated file was put back from its saved copy and its sha256 compared with the original: identical every time.

| Mutation | Result |
|---|---|
| M1: `if id == MEMORY_POCKET {` guards in `crates/memb/src/pockets.rs` switched off (`if false &&`) | script **fails**: 7 of 80 checks fail, all six tool calls on `memory` in step 12 (the sentence is no longer the built-in one) plus one further check (the output of the run kept only the first six failures); restored hash-identical |
| M2 (first attempt): only the `RESERVED_FORM_NAMES` guards in `pockets.rs` switched off | script **still passes** (80 of 80): the same refusal exists a second time in `memb-forms` (`def.rs` `check`, `registry.rs`). That is defence in depth, not a gap in the script. Recorded; replaced by the next row |
| M2 (all layers): the `pockets.rs` guards, `def.rs` `check` and both `registry.rs` `BUILTIN` returns switched off | script **fails**: 22 of 84 fail (`define_form`, both `update_form` and `delete_form` on `topic`, `fact`, `claim`, `knowledge`); restored hash-identical |
| M3 (first attempt): the read-only check in `crates/memb-store/src/pocket.rs` switched off | script **still passed** (80 of 80): the script only used the owner's config switch, which a different layer enforces before the store. A real gap in the script; I added step 10b (the pocket's own mode through `update_pocket`) |
| M3 (rerun with step 10b): same mutation | script **fails**: 9 of 84 (the mode read-only write is accepted, so the numbering and the stale-count and trash checks that follow fail too); restored hash-identical |
| M4: the stale-count check `if usage.total != expected_nodes {` in `pocket.rs` switched off | script **fails**: 3 of 80 (a stale `node_count` moves the pocket to the trash, so "nothing moved" and "the right count moves the pocket" fail); restored hash-identical |

## Plan item A1, point by point

| A1 asks for | Evidence |
|---|---|
| the worked example on the real release binary in a temp profile (define form, create pocket, validation errors name field and rule, labelled edges, siloed search, additive update, refused delete, read-only, trash and restore) | above, 84 of 84 (this file) |
| a Memory Pocket store written by the final build is read and written by 0.21.0, 0.22.0 and 0.23.0 | `evidence/t062-p7-compat-packages.md`: `pocket-compat-rehearsal.py` against real 0.21.0, 0.22.0, 0.23.0, 0.24.0, 0.25.0 and 0.29.0 programs, with the config follow-up. **Not rerun on this 0.30.0 binary**; the Memory Pocket format and the generated config did not change between 2266f56 and 45df457 except the config comment-out (rehearsed in the follow-up) |
| isolation, privacy, kill-switch, embedding-down and uninstall tests pass | the workspace run above (490 passed, 0 failed): `pockets.rs`, `pocket_tools.rs` (privacy test `replies_are_fixed_and_never_carry_a_path_node_text_or_a_query`), `switches.rs`, `pocket_cli.rs`, the embed-down cases in `pockets.rs`, `pocket_health.rs` and the uninstall tests in `setup.rs`; their own mutation controls are in the P2 to P5 evidence |
| built-in forms and the Memory Pocket cannot be changed through any tool, CLI or config path | step 12, plus M1 and M2 |
| `cargo test --workspace --locked --offline` | exit 0, 490 passed, 0 failed, 33 ignored |
| `smoke-packages` | PASS on the 0.30.0 packages |
| kb-qa certifies every B ticket | **not done here**; the parent launches kb-qa after this. A1 is ticked with that proviso |

## Not verified

- Host checks: Claude Cowork import, Codex and Antigravity real-host installs of the 0.30.0 packages.
- The real embedding model and service with pockets (the acceptance script runs with embeddings off; the P2 to P5 tests cover the embed-down path, and the P7 search rehearsal ran the real model on 0.25.0 against the Memory Pocket).
- The daemon: PID 13348 (0.21.0) was not touched; no real logon start, no 24 h or 48 h gate, no restart onto 0.30.0.
- The older-binary matrix on the final 0.30.0 binary (above) and builds 0.26.0 to 0.28.0.
- `memb graph check` on the real store, and any kb-qa audit.
- The real Task Scheduler and user-variable paths of uninstall (as in P5).

## Ticket paperwork

The kanban gates refused the first moves: a ticket in backlog must go through build, and a build entry is refused while an acceptance node is already ticked, so T062 A1 and T070 T1 to T3 were unticked, the tickets moved to build, and the same nodes ticked again with the proofs above. The T062 A1 proof says in plain words that the kb-qa certification of every B ticket (the last clause of A1) is still to come. The move to verify also needs an uncommitted change in the repository, so this section is that change; commit it with the kb-qa certification.

## Final-build re-run (0.30.0), after the kb-qa rejection (Case C089)

The A1 clause on the 0.21.0, 0.22.0 and 0.23.0 programs reading and writing a Memory Pocket store written by the final build is now proven on the 0.30.0 release binary: `scripts/pocket-compat-rehearsal.py` passes for 0.21.0, 0.22.0, 0.23.0, 0.24.0, 0.25.0 and 0.29.0; the node, form, edge and search (real model) rehearsals pass; smoke-packages passes on the 0.30.0 packages; the workspace run is 490 passed, 0 failed, 33 ignored. Command table: `evidence/t062-p7-compat-packages.md`, section "Final-build re-run (0.30.0)". The kb-qa certification of every B item still has to follow.

## Re-submission after kb-qa C089 (2026-12-04)

kb-qa rejected the first submission because the 0.21.0 to 0.23.0 reads of a 0.30.0-written store were only proven on earlier builds. The final-build re-run (commit 2f95c35) closes that. B5 and B6 are re-submitted for certification with it.
