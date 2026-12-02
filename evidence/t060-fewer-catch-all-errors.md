# T060: fewer catch-all errors (2026-12-02; first pass 2026-12-01, kb-qa C057 fixes 2026-12-02)

## T1 checkpoint

Claim: a tool call that fails now says what kind of failure it was, in a fixed sentence that never quotes a path, note text, a query or a credential; failures of the machine or the store also go to a small local log (`memb.log`) that `memb doctor` points to; and the cases that used to end in the catch-all `local memory operation failed; check fields, data directory permissions, or retry if busy` (or in the vague argument errors) are named.

What was measured (all on temporary data folders, debug build, 0.21.2 code before the change and 0.22.0 after):

| Case | Reply before (0.21.2) | Reply after (0.22.0) |
|---|---|---|
| `search` with no `arguments` key | `arguments must be an object` | `search needs exactly one argument, "query": text of 1 to 512 bytes` |
| `search` with `arguments: null` | `arguments must be an object` | same sentence |
| `search` with `{}` | `invalid or extra arguments` | same sentence |
| `search` with `{"query": 5}` | `query must be text` | same sentence |
| `search` with an extra field | `invalid or extra arguments` | same sentence |
| `inspect` without `id` | `invalid or extra arguments` | `inspect needs exactly one argument, "id": a positive integer` |
| `remember` with a field missing or a wrong `kind` | `invalid note fields` | `remember needs "title", "desc", "kind" (topic, fact or claim) and "confirmed": true; a fact or claim also needs "parents" ...` |
| `update` or `retract` of a note that does not exist | the catch-all | `that note, or a parent or revision it refers to, was not found; search or inspect to find the right id` |
| `update` of a retracted note | the catch-all | `that note is not active (it was retracted or superseded); search for the current note` |
| store lock held by another process for more than 3 s (`search`, `remember`) | the catch-all (after 3.03 s) | `memb's store is busy: another memb process ... Wait a few seconds and retry the same call` (also after 3.03 s) |
| `memory.redb` replaced by garbage (`search`, `remember`) | the catch-all | `memb's store file looks damaged or inconsistent; retrying will not help. Run memb doctor and see memb.log ...` |
| `store.lock` replaced by a folder | the catch-all | `memb cannot use its data folder ... run memb doctor ...` |

Which the user's own failure was cannot be told from the transcript: the model reported a "local memory" error on the first `search` after the 0.21.1 install, then a retry worked. A `search` with no arguments gave `arguments must be an object` before this change, not the "local memory" text, so that was not it. The better fit is the launch path found in round 2 (F4): when the store is held by another memb process for more than 3 s at launch, `memb mcp` exited with `invalid startup configuration` and no reply; a host that restarts the server then sees a working second start. A lock held for more than 3 s in the middle of a session gives the catch-all (reproduced above, 3.03 s). Both are likelihoods, not proofs.

## E1: where the catch-all came from (inventory)

Every tool arm in `Server::call_inner` (`crates/memb/src/main.rs`) that returns a store or search error went through `public_error`, which knew about eleven fixed texts and returned the catch-all for everything else. The store reports its errors as `String`. The sources, grouped by what they mean:

| Source (crate, text) | Used to give | Kind now |
|---|---|---|
| `memb-store` lock: `timed out waiting for OS lock on ...`, `OS lock failed on ...` | catch-all | busy / data folder |
| `memb-store` open: `create data dir: ...`, `open lock file ...: Access is denied` | catch-all | data folder |
| redb open: `open redb: I/O error: invalid data` (garbage file), `Database already open ...`, `... being used by another process (os error 32)` | catch-all | damaged / busy |
| `store metadata unavailable`, `... key/id mismatch`, `... counter collision`, `invalid/missing ... counter`, `migration marker removed ...`, `legacy projects changed ...`, `aborting migration ...`, `inconsistent ...` | catch-all | damaged |
| `store reached its note limit (N)` | fixed hint (T054) | limit (unchanged) |
| `note N not found`, `revision N not found`, `parent note N does not exist`, `migrate_to_topic_id N does not exist` | catch-all | not found |
| `cannot update non-active note N`, `parent note N is not active` | catch-all | not active |
| `cannot retract/supersede non-active note`, `supersede is restricted to claim notes`, `migrate_to_topic_id must reference a different active topic`, the credential refusal | fixed texts | unchanged |
| `invalid properties JSON: <parser output>` | catch-all | invalid (a fixed sentence; the parser output is never echoed) |
| validation texts of `memb-core` (title, desc, parents, query) | fixed hints (T054) | unchanged |
| anything else | catch-all | internal (names `memb.log`) |

Argument-shape failures never reached `public_error`; they were the static strings `arguments must be an object`, `invalid or extra arguments`, `query must be text`, `id must be a positive integer`, `invalid note fields`, `invalid patch fields`, and a few more. They are now replaced, in one wrapper (`Server::call` over `call_inner`), by `argument_rule(tool)`, one fixed sentence per tool.

## E2: design choices

- **Kind from text, in one place.** The store returns `String` errors from about 80 sites (many are `redb` error text). Changing them all to a type would touch the whole of `memb-store` and its callers for no behavioural gain. Instead `memb_store::classify(&str) -> ErrorKind` (`crates/memb-store/src/kind.rs`) maps the store's own fixed messages and the OS and redb texts to eight kinds. **What is enforced** (corrected in round 2; the first pass claimed more than the test did): the test `every_error_literal_in_the_store_source_has_a_kind` reads `memb-store/src/lib.rs`, collects every string literal inside an `Err(..)`, `ok_or(..)`, `ok_or_else(..)` or `map_err(..)` call outside the test modules, and fails when one has no kind. It was shown to fail on a probe literal (`zzz brand new failure nobody classified`, added temporarily and removed) and, on its first real run, it found `MEMB_DATA_DIR must be an absolute path`, which is now a data-folder message. **Not enforced:** a message built another way (a literal kept in a variable, a message from another crate) and OS or redb error text, which the patterns match and the sample tests check.
- **Replies are fixed sentences** (`kind_sentence` in `main.rs`); none quotes anything.
- **Search and the embedding model.** Every embedding failure (service, model folder, loopback server, Snowflake) falls back to keyword search inside `memb-rag`, and since round 2 the answer says so: `memb_rag::search_noted` returns whether the answer is keyword-only because a chosen backend did not answer (a thread-local flag set in one helper, `lexical_fallback`, used at every such fallback site), and the `search` tool adds a fixed `notice` field. Not flagged, on purpose: embeddings switched off (`MEMB_EMBED_DISABLE`) and no backend chosen, or a loopback server without a model identity: that keyword search is what was asked for.

## E3: the log

`crates/memb/src/errlog.rs`. One line per failure of the machine or the store (busy, data folder, damaged, internal; never a caller's mistake): `<seconds since 1970> <tool> <kind> <technical text, cut to 400 characters>`. Text that looks like a credential is withheld; control characters become spaces; the tool name is reduced to letters, digits and `_`. Rotation at 256 KiB to one copy, `memb.log.1`. Written only when `memb.log` is an ordinary file (a link or a folder in its place is left alone; the same `is_plain_file` check as T056). Any failure to log is ignored: logging never makes a tool call fail. `memb doctor` has an `error log` line (info): the path, the number of lines and the kinds of the last three; the technical text stays in the file.

## Proof

Tests added:
- `crates/memb/tests/errors.rs` (stdio, temp data folders): shape errors for seven tools with no arguments, `null`, a wrong type, a wrong value and an extra field; missing and inactive note; held lock reported busy, logged and then the same call succeeds; damaged store file; blocked lock path; the privacy test; the missing embedding model. Two ignored probes print every reply (used for the table above).
- The privacy test feeds a distinctive credential, note text and query into caller mistakes and into faults (held lock, damaged file), then checks that no reply contains any of them, the temporary folder, `AppData`, `C:\` or `C:/`, and that the log contains none of the three strings (the log does contain the path of the data folder, by design).
- `crates/memb-store/src/kind.rs` (unit): every fixed store message has its kind; only machine and store failures are faults.
- `crates/memb/src/errlog.rs` (unit): line format, the cap and rotation (2,000 lines of 300 bytes: live file under cap plus one line, rotated file at least the cap, only two files), credential-like text withheld, long text cut, a folder in the place of the log left alone, tool name reduced.
- `crates/memb/src/diag.rs` (unit): the `error log` line.

## Round 2 (kb-qa C057, 2026-12-02)

| Finding | What changed | Proof |
|---|---|---|
| F1 (reject reason): search must flag the keyword-only fallback | `memb_rag::search_noted`, `lexical_fallback`; `search` adds `"notice"` (fixed text, no path or detail) | `memb-rag` Snowflake mock test: flag false for a normal search, true when the backend fails (also for the next call), false with embeddings off. Stdio: `a_search_has_no_keyword_only_notice_when_the_embedding_backend_answers_and_has_one_when_it_does_not` (a fake loopback embedding server answers: no `notice`; the server stops: `notice` present), `a_search_still_answers_when_the_embedding_model_is_unavailable` (missing model folder: `notice` present, no path in it, no log line), `a_search_with_embeddings_switched_off_on_purpose_has_no_notice` |
| F2: `legacy table/snapshot unavailable` classified internal | classified damaged | `kind.rs` tests `the_messages_hit_on_every_open_and_by_migration_are_damage` |
| F3: claim that a test lists every store message was false | migration messages (`aborting v1->v2 migration ...`, `migration ID overflow`) and the F2 strings added; rollback refusals reclassified as refused requests (they were caught by the `inconsistent` damage pattern); `MEMB_DATA_DIR must be an absolute path` added; the test now scans the source and fails on an unclassified literal; the claim is corrected above, in the CHANGELOG and in the module comment | `every_error_literal_in_the_store_source_has_a_kind` (and the temporary probe literal made it fail, see E2), `the_scanner_reads_literals_inside_error_calls_only`, `requests_the_store_refuses_are_invalid_not_damage` |
| F4: store busy or damaged at launch made `memb mcp` exit with `invalid startup configuration` | `run()` opens the store separately; when that fails the server stays up as a `Waiting` session: protocol works, every tool call gets the classified sentence, one `memb.log` line for the start (`startup`) and one per failed call, and the store is opened on the first call that finds it usable. A bad `config.toml` or data folder setting still stops the server with its stderr message | stdio: `a_store_held_at_launch_gives_the_busy_sentence_logs_it_and_recovers_when_released` (held lock at launch: busy sentence, `tools/list` works, log has `startup busy` and per-call lines, no query or note text, then `remember` and `search` work after release), `a_damaged_store_file_at_launch_...`, `a_blocked_lock_path_at_launch_...`, `an_invalid_config_still_stops_the_server_with_a_message_on_stderr`; no reply contains the data folder path, `AppData`, the query or note text, or `invalid startup configuration` |
| F5/F6: dates, `inspect` of a missing id | CHANGELOG entry is dated 2026-12-02 and so is this file; the ticket's own `since` field is set by the board and was not editable here (noted in the ticket log) | Deliberate non-change: `inspect` of a missing id still answers `{"note":null}`, not an error |

Also changed: the `Invalid` sentence no longer says "properties" only (the kind now covers every refused request); `public_error` (test-only) removed; `crates/memb/tests/setup.rs` assertion message for the T059 parallel first-run test now includes stdout (see A1).

## A1: results (round 2; MEMB_* cleared in every shell, temp data folders, no daemon, real task, real data folder, `bin\memb.exe` or user variable touched; the daemon PID 13348 was still running from `C:\Users\10102721\.memberBerries\bin\memb.exe` at the end)

- `cargo test --workspace --locked --offline --no-fail-fast`, run with `CARGO_TARGET_DIR=C:\tmp\t060\target` because three `embed-service` processes started by earlier test runs from this repository's `target\` folder held `target\debug\memb.exe` and a stop was not permitted; they had exited by the time of the release build. **Result: every suite passed (28 `test result: ok`) except one test, `four_parallel_first_runs_give_one_bootstrap_and_one_notice` (T059), which failed in all 3 full runs of round 2 and in 2 of 3 runs of the `setup` file alone (the full run before the round 2 changes had passed).** It passes when run alone (`cargo test -p memb --test setup four_parallel`), and it is not caused by T060: the same file at the unchanged commit b02d545 (built in a temporary worktree, removed afterwards) failed 1 of 3 runs the same way. The failing check, shown by the improved assertion message, is `doctor`: `FAIL database: memory.redb opened but its notes could not be read`, which is `load_all_notes` giving up on the 3-second store lock wait when four first-run processes and the rest of the suite compete for the machine. `four_parallel_installs_of_the_stable_program_leave_one_identical_copy` failed once in the first full run (`... is not an ordinary file; refused`, a rename race) and passed in every later run. These are existing races in T059's concurrency tests and their code, **not fixed here**; so no full workspace run of round 2 was green.
- `crates/memb/tests/errors.rs`: 13 passed, 2 ignored (manual probes). `memb-store` `kind` tests and `memb-rag` Snowflake test: pass. `memb` binary unit tests: 74 passed.
- `cargo build --release --locked --offline`: ok, `memb 0.22.0`. `python scripts/package.py`: wrote `memb.plugin`, `memb-agy.zip`, `memb-codex.zip`. `python scripts/smoke-packages.py`: exit 0, hooks ok for all three, `agy plugin validate --strict: ok`, `PASS: all three packaged binaries shared memory from separate stdio processes`.

## Not verified

- A real host calling the tools with the new texts, and the first `local memory` failure itself: neither was reproduced in a host. The launch-path explanation (F4) and the lock-held-mid-session explanation are likelihoods.
- The T059 flake above: a full `cargo test --workspace` is not green on this machine because of it (existing at b02d545, not fixed here).
- Damage was simulated with a file of garbage, not with a real redb corruption; the classifier's patterns for OS and redb texts were checked on Windows only.
- The completeness test covers literals in `Err(..)`, `ok_or(..)`, `ok_or_else(..)` and `map_err(..)` calls in `memb-store/src/lib.rs`; nothing enforces messages built another way or from another crate.
- The keyword-only notice is on the `search` tool only, not on the `memb search` CLI or the hook injection.
- A tool call arriving while the store is unavailable reopens it, which waits up to 3 s for the lock each time (a busy launch makes each failing call take about 3 s).
