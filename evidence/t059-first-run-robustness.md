# T059: first run robustness (2026-12-01, memb 0.21.2)

## T1 checkpoint

Claim: (1) a first run that died half way is finished by the next run and is not mistaken for an existing install; (2) two or more
memb processes starting at once on an empty per-user folder bootstrap it once, and only the winner prints the notice; (3) the stable
program copy uses per-process temporary names; (4) the notice says what actually happened in each case. T058's behaviour for an old
populated install (no started marker) is unchanged: untouched except a marker file.

## Design (decision recorded)

| item | rule |
|---|---|
| markers | `.first-run-started` is written FIRST (before config, program copy, task); `.first-run-done` LAST. |
| state read from the folder | done marker: nothing to do. Started but not done: resume. Neither marker, but `memory.redb` or `config.toml` present: old populated install, only `.first-run-done` ("existing") is written. Otherwise: fresh. |
| resume | every step is idempotent: config only if absent (an existing one is kept as it was), program copy skipped when byte-identical, task registration is register-or-re-point under the strict task-name rule. |
| lock | `.first-run-lock`, created with create-new, content `<pid> <nanos>`. Held by a guard that removes the file on drop only if the content is still its own token. A lock older than 180 s is taken over (remove, retry). A starter that cannot get the lock waits up to 20 s, re-checking the done marker; if the winner finished it returns without printing, if the wait ends it returns without printing and without changing anything. |
| lock vs old populated folder | the lock is taken before the existing-install decision, so two starters on an old install write the marker and print the notice once; the lock file is removed again (no extra file stays). |
| program copy | `memb.exe.new.<pid>` and `memb.exe.old.<pid>`; earlier `.old.*` leftovers are removed when they can be (one a running daemon still uses cannot be deleted); a `.new.*` file only when created more than 600 s ago. |
| notices | fresh: "memb first run: set up ..."; resumed: "finished the set-up of ... that an earlier run did not complete" and, if config.toml was there, "config.toml was already there and is kept"; old install: "already holds memb data (it was set up before first run existed). Nothing was changed there except a marker file ...". |
| uninstall | `.first-run-started` and `.first-run-lock` are in memb's own file list (removed with the rest). |

Known limit (not fixable from the folder): a folder interrupted by an OLDER memb (0.21.0, 0.21.1: no started marker) is
indistinguishable from an old install; `memb setup all` finishes it. Documented in `wiki/Install.md` and the CHANGELOG.

## Proof

Commands were run with every `MEMB_*` variable cleared first (the shell inherits the real `MEMB_DATA_DIR` and `MEMB_SCROLL_CAPTURE`);
all integration runs use a temp USERPROFILE/LOCALAPPDATA, a file standing in for the user variables, and a throwaway task
`MemberBerriesDaemon-test-*`.

| check | result |
|---|---|
| `cargo test -p memb --bin memb` | 64 passed (5 new lock tests: stale takeover, live lock waited out, winner finishes while a starter waits, release on failure and owner-only removal) |
| `cargo test -p memb --test setup` | 25 passed, 4 ignored (new: interrupted run finished; fresh run leaves both markers and no lock; 4 parallel first runs x 3 rounds give exactly one notice, none says "already holds", no lock left; 4 parallel installs leave one byte-identical program and no temporary file) |
| `cargo test -p memb --test setup -- --ignored` (throwaway tasks only) | 4 passed, including the new `four_parallel_first_runs_register_one_task_and_copy_one_program` (task exists once, `bin` holds only `memb.exe`, identical to the source, one notice) |
| leftovers after the ignored run | no task named `MemberBerriesDaemon-test-*` or `Membership*`; real task `MemberBerriesDaemon` Running, daemon PID 13348 (started 2026-12-01 14:44:24) still alive |
| populated old install (T058 test, assertions updated to the new notice text) | marker added, hashes of the existing files unchanged, no started marker, no lock left |

| `cargo test --workspace --locked --offline --no-fail-fast` | every suite `ok`, 0 failed (memb bin 64, setup 25 + 4 ignored, hooks 9, stdio 9, diag 9, others unchanged) |
| release build, `scripts/package.py`, `scripts/smoke-packages.py` | pass at 0.21.2 (`memb 0.21.2`, hooks ok for all three packages, `agy plugin validate --strict` ok, shared memory over stdio PASS) |
| release binary, temp profile (USERPROFILE/LOCALAPPDATA/APPDATA in a temp folder, throwaway task name, scheduler off, `MEMB_DATA_DIR` verified empty) | a folder with `config.toml` and `.first-run-started` but no done marker: "finished the set-up of ... that an earlier run did not complete" and "config.toml was already there and is kept"; `.first-run-done` written; second run silent; no lock left; temp folder removed, no throwaway task left |

(A `curl ... 404` line in the workspace log comes from an existing models test that checks a failing download.)

## Not verified

- A real host (Codex, Claude, Antigravity) starting memb at the same moment as another host on an empty folder: only parallel
  `memb doctor` processes were used.
- A lock held by a live process for more than three minutes would be taken over.
- A first run interrupted by an older memb (no started marker).
- The takeover of a stale lock by two processes at the very same moment (benign by design, since every step is idempotent, but not
  reproduced).

## Real machine

Not touched: the daemon (PID 13348), the task `MemberBerriesDaemon`, `%USERPROFILE%\.memberBerries\data`, the old `%LOCALAPPDATA%`
folder, `bin\memb.exe`, the user variables, the Claude plugin folders. No `install-exe`, `setup`, `uninstall` or first run ran
against them.

## Second pass (kb-qa C054: three findings)

### F1 future-dated or odd lock (P1)

- `lock_age()` (None for a future mtime, so never stale) is replaced by `lock_state()`: missing, stale (older than the limit, dated in
  the future, or with no readable time) or fresh; a lock that is a folder or a link, or cannot be inspected, is an error naming the path.
- On Windows `create_new` on a folder returns "access denied", not "exists": the generic error arm now asks `lock_state` first, so the
  message says what is in the way.
- A starter whose wait ran out no longer stays silent: it prints that another memb process has been setting up the folder and how to
  clear a stuck lock (it still changes nothing and does not block longer than 20 s).
- Tests: unit `a_lock_dated_in_the_future_counts_as_left_behind`, `a_lock_that_is_a_folder_is_a_loud_error_and_nothing_is_changed`,
  updated `a_live_lock_makes_a_second_starter_wait_and_change_nothing`; integration `a_future_dated_lock_is_taken_over_at_once`
  (mtime one day ahead: takeover well under the 20 s wait) and `a_lock_that_is_a_folder_is_reported_loudly_and_left_alone`.

### F2 program folder outside the path-safety layer (P1)

`install_stable_exe` (main.rs) now calls only these helpers in setup.rs, which use the T056 `guard`, `is_link`, `lexnorm`, `canon_key`:

| helper | rule |
|---|---|
| `prepare_bin_dir(bin)` | absolute and normalised (no `..`); the nearest existing folder is checked BEFORE anything is created, the folder itself AFTER: not a link, canonical form equals the normalised one (not reached through a link or alias), is a folder |
| `exe_leftover(name, file)` | exact `<name>.old.<digits>` / `<name>.new.<digits>`, nothing else |
| `remove_plain_file(bin, path)` | `guard(bin, path)`, then only an ordinary file (never a folder or link; already gone is fine) |
| `guarded_rename(bin, from, to)` | `guard` on both ends, source must be an ordinary file, an existing target must be an ordinary file |
| `guarded_copy(bin, from, to)` | `guard(bin, to)`, an existing target must be an ordinary file (the copy is never written through a link or into a folder) |

Leftover cleanup skips every entry that is not an ordinary file with an exact name (a look-alike folder or junction is not walked into,
followed or removed), and removes a `.new.*` file only when it was created more than ten minutes ago.

Sweep of every remove/rename/create/copy call added or changed by T059 (non-test code):

| place | call | goes through |
|---|---|---|
| main.rs `install_stable_exe` | prepare folder | `setup::prepare_bin_dir` |
| main.rs leftover loop | remove | `setup::exe_leftover` + `is_plain_file` + `setup::remove_plain_file` |
| main.rs own temp names | remove staged/old | `setup::remove_plain_file` (refuses a folder or link) |
| main.rs | copy to staged | `setup::guarded_copy` |
| main.rs | move aside, place, roll back | `setup::guarded_rename` (three calls) |
| main.rs | remove staged on failure, remove old | `setup::remove_plain_file` |
| setup.rs first run | `create_dir_all(root)` | the per-user data folder itself (a user may have made it a junction on purpose: not link-guarded, documented) |
| setup.rs lock | create (`create_new`), release, stale takeover, cleanup after a failed write | `OpenOptions::create_new` (never overwrites); release and takeover only through `remove_own_file` (ordinary file only, never a folder or link); `lock_state` refuses a folder or link first |
| setup.rs markers | `.first-run-started`, `.first-run-done` | `write_marker` -> `plain_target` (refuses a link or folder in the place) |
| setup.rs config | `config.toml`, `config.toml.tmp` | `write_atomically` -> `plain_target` on both names, write temp, rename |
| setup.rs config backup | `config.toml.bad-<secs>` | `save_copy`: `create_new` (never over an existing file), contents read first |

Tests: unit `the_program_copy_refuses_a_link_or_folder_in_the_way_and_touches_nothing_outside` (staged name is a junction to a victim,
own aside name is a folder with content, program folder is a junction, program folder lies behind a junction: all refused, the victim's
file list and contents unchanged, nothing created through a link) and `leftover_names_are_matched_exactly`; integration
`look_alike_folders_and_links_in_the_program_folder_are_never_touched` (a folder and two junctions with look-alike names, plus
non-matching names: victims' snapshots identical, the folder's content intact, only the ordinary exact-name leftover removed, the
install still succeeds) and `a_program_folder_that_is_a_link_or_behind_one_is_refused`.

### F3 half-written or invalid config on resume (P2)

Decision: never overwrite text a user may have written. `config.toml` is written through `config.toml.tmp` + rename. On a resumed run:
valid -> kept ("is valid and is kept"); empty -> rewritten with the complete commented file; a cut-off beginning of the generated file
(`generated_config().starts_with(text)` and shorter, i.e. an interrupted write by an older memb) -> copied to `config.toml.bad-<secs>`
then replaced; any other file that does not parse -> left as it is, the notice says "config.toml is NOT valid and was left as it is:
<reason>" and what to do. A file that cannot be read is also left alone and reported.
Test `a_resumed_first_run_checks_the_config_it_finds` covers (a) cut mid table header (the cut text is built from the generated config a
fresh first run writes, not from the example, because the example mixes line endings and the generated file normalises them), (b) empty,
(c) a typo that is not a cut-off: untouched, no copy, notice says NOT valid, the set-up still finishes.

### Second-pass proof

All commands with every `MEMB_*` variable cleared first; integration runs use temp profiles and throwaway task names.

| check | result |
|---|---|
| `cargo test -p memb --bin memb` | 68 passed (new: future-dated lock, lock that is a folder, exact leftover names, program copy refusing links/folders) |
| `cargo test -p memb --test setup` | 30 passed, 4 ignored (new: future-dated lock taken over at once, lock that is a folder reported, look-alike folders and links in the program folder, program folder that is a link or behind one, resumed config checks) |
| `cargo test -p memb --test setup -- --ignored` (throwaway tasks only) | 4 passed; afterwards no task named `MemberBerriesDaemon-test-*` or `Membership*`; real task `MemberBerriesDaemon` Running |
| `cargo test --workspace --locked --offline --no-fail-fast` | 29 suites `ok`, none failed |
| release build, `scripts/package.py`, `scripts/smoke-packages.py` | pass at 0.21.2 (`memb 0.21.2`; hooks ok for all three packages; `agy plugin validate --strict` ok; shared memory over stdio PASS) |
| real machine | daemon PID 13348 (started 2026-12-01 14:44:24) still alive, task Running, nothing run against the real folders, task or variables |

Not verified in the second pass: a real host starting memb while another does; a data folder that is a junction on purpose (still written
through by first run and config commands, by design); a lock held by a live process for more than three minutes (taken over); NTFS
8.3 short names for the program folder (the canonical-form check compares the long form).
