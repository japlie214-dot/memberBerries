# T056: first run, memb config, memb setup, memb uninstall, new data folder default (0.21.0, 2026-12-01)

## T1 checkpoint

Claim: a user who installs memb gets capture and curation without editing config.toml or setting an environment variable,
can change settings with `memb config`, and can remove everything with `memb uninstall`; all of it was exercised against
temporary profiles only. User decisions behind it: capture and curation are on by default ("our user know what is memb"),
and a full uninstall deletes `.memberBerries` entirely including the config.

### What changed

| area | change |
|---|---|
| defaults | `scroll.capture` (new key) true; `curator.daemon_enabled` true (runs only when `agy` or `codex` is found, else the daemon logs why and doctor warns); `curator.auto_apply` stays false. `MEMB_SCROLL_CAPTURE=0/1` wins over the key; `MEMB_NO_MEMORY=1` and ignore dirs still win. |
| data folder | `MEMB_DATA_DIR`, then `%USERPROFILE%\.memberBerries\data` (when it exists or first run creates it), then the old `%LOCALAPPDATA%\memberBerries` while it holds a database and the per-user folder does not exist. Old store: offered for migration (`memb setup migrate` copies, never overwrites, never moves). |
| first run | only for the per-user folder, never with `MEMB_DATA_DIR`, never from a hook: folder, commented config (example plus `embeddings.auto_download = true`), stable copy of the exe, daemon task (registered and started), one notice on stderr, marker `.first-run-done`. |
| commands | `memb config list/get/set/unset/path` (validated, comment-preserving line editor); `memb setup [status/config/task/model/migrate/all]`; `memb uninstall [--yes] [--also-env] [--data-dir-too]` (dry run; typed `DELETE`; secrets folders need `DELETE-SECRETS`; safety rules below). |
| doctor | `data dir location` warns for the old folder and for a package folder; warns when curation is on and no curation program exists. |
| docs | README, Hooks, Configuration, Operations, Install (rewritten data-folder section, settings and removal), Architecture, Home, Phase-Coverage, config.example.toml, CHANGELOG 0.21.0. |

### Proof

| check | result |
|---|---|
| `cargo test --workspace --locked --offline --no-fail-fast` | 28 suites, 0 failed, run twice: once before and once after the byte-order-mark fix below |
| unit tests in `crates/memb/src/setup.rs` | 6 pass: resolution order, comment-preserving edits (CRLF, quoted `#`, multi-line refused), generated config equals the example with the download on, `config set` refusals, notice once and only for the per-user folder, answer parsing |
| `crates/memb/tests/setup.rs` | 5 pass, 1 opt-in: first run (notice once, config, marker, no `%LOCALAPPDATA%` folder), chosen folder and old store untouched, `config` refusals and defaults, uninstall dry run lists and removes nothing, wrong or missing word removes nothing, secrets kept then removed with the second word, other variables kept, custom data folder reported |
| opt-in `cargo test -p memb --test setup -- --ignored` | passes: a throwaway task is registered by first run, re-pointed by `setup task --no-start`, removed by uninstall; none left |
| existing tests adapted | diag (package advice text, chunk-read gate), hooks (capture on by default; config `capture = false`; environment `1` beats the file), stdio (explicit `0` for "off"); daemon unit tests use a config with curation off so no test hands synthetic chunks to a real `agy` or `codex` |
| `python scripts/smoke-packages.py` after `cargo build --release` and `scripts/package.py` | PASS at 0.21.0 (rebuilt after the last code change) |

### Fresh-profile run with the release binary (temporary `USERPROFILE`/`LOCALAPPDATA`, file standing in for the user variables, throwaway task name)

1. `memb doctor`: notice printed; `12 check(s), 0 failed, 0 warning(s)`; exit 0; throwaway task registered (State Ready); files: `bin\memb.exe`, `data\config.toml`, `data\memory.redb`, `data\.first-run-done`.
2. Second `doctor`: no notice. `config get scroll.capture` true, `curator.daemon_enabled` true, `curator.auto_apply` false.
3. `uninstall` (dry run) listed the task, `MEMB_DATA_DIR` and the whole `.memberBerries` folder; removed nothing. (First pass also listed `MEMB_SCROLL_CAPTURE` for removal: wrong, see the second pass.)
4. `"DELETE" | memb uninstall --yes`: the first attempt printed `Cancelled`: Windows PowerShell prefixed the piped word with a UTF-8 byte order mark. Fixed (the answer parser ignores a leading mark; unit test added), release rebuilt, repackaged, smoke re-run, and the second attempt removed the task, both variables and the folder: exit 0; afterwards no `.memberBerries` folder, no task, the stand-in variable file holds only `UNRELATED=keep`.
5. Cleanup: no `MembT056*` or `MembSetupTest*` task left, temp folder gone. The real `MemberBerriesDaemon` stayed Running, the real user variables `MEMB_DATA_DIR` and `MEMB_SCROLL_CAPTURE` unchanged, the real data folder and `bin\memb.exe` untouched.

### Decisions beyond the brief

- `embeddings.auto_download` stays false in the built-in defaults (a test or daemon run must never fetch 207 MB by surprise); only the file the first run writes sets it true. A user with no `config.toml` therefore gets the model only through `memb setup model` or after the first run wrote the file.
- First run registers **and starts** the task (the console window is the daemon's log, as the user prefers). `MEMB_NO_TASK_START=1` registers only.
- The first-run setup runs for every command that opens the store through `settings_with_config` and for `doctor`, not for hooks, `config`, `setup`, `uninstall`, `models` or `embed-service`.
- Uninstall stops only processes whose program is inside the folder being removed, plus the task; a host's embedding service or MCP server started from a plugin folder is left alone, and files it holds open are reported.
- The line editor replaces comment alignment with a single space before a trailing comment.

### Not verified

- No live host session ran the first-run path; a real logon start of the task is untested.
- Uninstall while a host holds files open (`memb mcp`, an embedding service from a plugin folder) was reasoned about, not exercised; the deferred removal of a folder that holds the running program is untested.
- The model download in the first routine was not run.
- Registry-backed user variables are read and removed through PowerShell only in the real path; the tests use the stand-in file, and the earlier probe (T056 node S1) showed a variable set from the packaged app persists.

## Second pass: kb-qa rejected the first build (three safety defects in `memb uninstall`)

Each defect was reproduced by kb-qa in temp folders; each now has a test that fails against the first build's behaviour. Version stays 0.21.0 (fixes to an unreleased iteration; the CHANGELOG entry says so).

| # | defect | fix | test (all temp profiles; Windows junctions via `cmd /c mklink /J`) |
|---|---|---|---|
| 1 | junction traversal: `home\data` a junction to a victim folder, a kept `secrets` path "inside" it made the walk read through the junction and delete `victim\other.txt`; the deferred branch used `is_dir()`, which follows junctions | `is_link` (symbolic links and any Windows reparse point, via `symlink_metadata`); every removal walk (`remove_entry`, `remove_all_but`, the deferred branch) removes a link as a link and never reads through it; a `secrets` folder is listed only when no link is on the way to it; a memb folder that is itself a link is removed as a link | `uninstall_never_follows_a_junction_even_when_it_runs_from_inside_the_folder` (both with a copy of the program inside `home\bin` and without: `other.txt` and `secrets\k.p8` behind the junction survive, the junction is gone, the dry run does not list the secrets path); `a_junction_as_the_memb_folder_itself_is_removed_as_a_link` |
| 2 | empty or relative `LOCALAPPDATA` (and `USERPROFILE`): the legacy folder became the relative path `memberBerries` and the current folder's copy was deleted | `absolute_env` (empty or relative counts as unset) feeds the folder resolution, and `uninstall` refuses unless both are absolute; `check_target` refuses a relative path, a drive root, the profile folder, a folder containing the profile, the current folder and any folder containing it | `uninstall_refuses_empty_or_relative_profile_variables` (five combinations, dry run and `--yes`, nothing removed, the current folder's `memberBerries` untouched); `uninstall_refuses_the_profile_the_current_folder_and_their_ancestors`; unit test `a_delete_target_must_be_an_ordinary_absolute_folder_away_from_the_profile_and_cwd` |
| 3 | environment variables: `MEMB_DATA_DIR` removed whenever it equalled the resolved folder even outside memb's folders; `MEMB_SCROLL_CAPTURE=1` removed although memb never writes user variables | `MEMB_DATA_DIR` removed only when its value is inside `%USERPROFILE%\.memberBerries` or the old `%LOCALAPPDATA%\memberBerries`; every other variable is listed as `found, not set by memb, not removed`; `--also-env` removes `MEMB_SCROLL_CAPTURE` and `MEMB_NO_MEMORY` only. Ownership guard: a data folder outside memb's folders is never removed unless it holds `memory.redb` or `config.toml` AND `--data-dir-too` is given, then only memb's own files in it (not the folder's other files); the dry run says which case applies | `only_a_variable_pointing_into_the_removed_folders_is_removed_and_also_env_adds_the_two_switches`; `a_data_folder_outside_memb_folders_needs_its_own_flag_holds_memb_files_and_loses_only_those`; `uninstall_lists_first_and_removes_everything_only_after_a_typed_word` now expects `MEMB_SCROLL_CAPTURE=1` to stay until `--also-env` |

Also fixed in this pass: the CHANGELOG first-run line had a backspace control character in `\bin` (from a `\b` in the script that wrote it; the same slip was in `wiki/Install.md`); the CHANGELOG and `wiki/Install.md` now state the new variable rule; `wiki/Phase-Coverage.md` no longer says curation is off unless `daemon_enabled` is set; with both profile variables empty the refusal now says so (it came from the earlier "no local data directory" message).

### Proof of the second pass

| check | result |
|---|---|
| `crates/memb/tests/setup.rs` | 11 pass, 1 opt-in; opt-in throwaway-task test passes (first run registers, `setup task --no-start` re-points, uninstall removes; none left) |
| unit tests in `setup.rs` | 7 pass |
| `cargo test --workspace --locked --offline --no-fail-fast` | 28 suites, 0 failed |
| `cargo build --release`, `scripts/package.py`, `python scripts/smoke-packages.py` | PASS at 0.21.0 (memb.plugin, memb-agy.zip, memb-codex.zip rebuilt) |
| fresh temp profile, release binary, throwaway task | doctor: first-run notice, 12 checks 0 failed 0 warnings, task registered; dry run lists the task, `MEMB_DATA_DIR` and the folder, and `Found, not set by memb, not removed: MEMB_SCROLL_CAPTURE=1`; with `LOCALAPPDATA=''` and a `memberBerries` folder in the current folder, `uninstall --yes` printed `uninstall refused: USERPROFILE and LOCALAPPDATA must both be set to absolute folders`, exit 1, the file in the current folder survived; the real run (`"DELETE" |` pipe) removed the task, `MEMB_DATA_DIR` (the stand-in file kept `MEMB_SCROLL_CAPTURE=1` and `UNRELATED=keep`) and the folder, exit 0 |
| cleanup | no throwaway task and no temp folder left; the real `MemberBerriesDaemon` still Running, the real user variables unchanged, the real data folder, old `%LOCALAPPDATA%` folder and `bin\memb.exe` untouched; no uninstall or setup was ever run against the real machine |

### Not verified (second pass)

- Symbolic links (as opposed to junctions) are covered by the same `is_link` check but were not exercised by a test: creating a symlink on Windows needs a privilege the test account may not have.
- Canonical-path checks are by absolute path and link detection, not by resolving every parent: a link above the profile folder itself (the profile reached through a junction) is followed, as it is the user's own profile.
- A kept `secrets` folder inside a folder that holds the running program (deferred removal) was not exercised; uninstalling while a host holds files open and the deferred removal of the program's own folder remain untested.

## Third pass: kb-qa rejected the second build (case C044: two path-handling holes in `memb uninstall`)

kb-qa's two failing probes, both reproduced before the fix and now covered by tests:

- **H4** `MEMB_DATA_DIR=<profile>\.memberBerries\..\Documents\Work`: `ours()`/`covered()` compared strings, so a path that really lies outside memb's folders counted as inside and the user variable was removed (no file was deleted).
- **H5** `--data-dir-too` with `MEMB_DATA_DIR` set to a junction whose target holds `memory.redb`: the custom branch joined memb's own entries onto the link and deleted `memory.redb` in the target.

Rather than patch those two, the path handling was rebuilt as ONE layer in `crates/memb/src/setup.rs` ("the path-safety layer", above `plan_uninstall`), used by every comparison and every delete in `uninstall`:

| piece | what it does |
|---|---|
| `lexnorm` | normalises first: `.`/`..` resolved, doubled and trailing separators dropped, `\\?\` and `\\?\UNC\` stripped, `/` to `\`; returns `None` for a relative path or a `..` that climbs above the drive, and the result never contains `..` |
| `lexkey` / `canon_key` / `forms` | comparison keys: lower case, no trailing separator; the canonical (real) form too where the path exists |
| `inside_any` | "refuse" checks (profile, cwd, ancestors, exe-in-folder): true if ANY form is inside, so it errs towards refusing |
| `inside_all` | "ours/covered" decisions (is `MEMB_DATA_DIR` inside memb's folders): the normalised form AND the canonical form (when the path exists) must both be inside, so it errs towards "not ours" |
| `guard(boundary, path)` | a path may be deleted only if it is inside the boundary, the boundary is not a link, and no link lies on any folder between the boundary and the path; the path itself may be a link and is then removed as a link; the canonical form must also lie inside the boundary |
| `safe_remove` / `safe_remove_all_but` / `safe_remove_empty_dir` | the only delete entry points: each calls `guard` first; `walk`, `all_but` and `remove_link` are private and reached only through them |
| `custom_refusal` | a data folder outside memb's folders is refused when it (or the raw value) is a link, when its real path differs from its normalised path (a link or alias on the way), or when it holds no plain `memory.redb`/`config.toml`; checked at plan time and again right before deleting |
| `check_target` | now works on normalised and canonical forms: refuses a drive root, the profile, the current folder and their ancestors by either form |
| `run_uninstall` | refuses `USERPROFILE`/`LOCALAPPDATA` that contain `..`; nothing is ever joined onto a link |

Also fixed: the process-stop step (`Stop-Process` of memb programs running from inside the folders) matched the folder by prefix, so a sibling such as `.memberBerries-old` would have matched; it now matches with a trailing separator.

### Advisory from C044: `bin\memb.exe` still present about 12 s after exit

Diagnosed, reproduced and fixed. With the second-build release binary copied into `<profile>\.memberBerries\bin` of a temp profile (path without spaces), `uninstall --yes` printed "removed a few seconds after it exits" and the folder was still there after 25 s. **Cause:** the helper was started as `Command::new("cmd.exe").args(["/C", "ping ... & rmdir /s /q \"<folder>\""])`; Rust quotes that argument for the Windows command line by escaping the inner quotes with backslashes, which `cmd` does not understand, so `rmdir` never got a valid path (and the helper stayed attached to the launcher's job object). **Fix:** `spawn_deferred_removal` passes the line raw (`raw_arg`, wrapped in the outer quotes `cmd /C` expects) and detached (`CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW`, plus `CREATE_BREAKAWAY_FROM_JOB` when the launcher's job allows it, with a fallback without it). With the fixed binary the folder was gone when the command returned. New test `the_folder_holding_the_program_is_removed_a_few_seconds_after_it_exits_even_with_spaces_in_the_path` runs the copy from a path with spaces and waits up to 30 s for the folder to disappear.

### New tests (temp profiles; junctions via `cmd /c mklink /J`; every earlier test kept)

- `h4_a_data_dir_with_dotdot_that_leaves_memb_folders_is_not_removed_and_one_that_stays_inside_is`: the H4 value is listed as "found, not removed", the variable stays after `--yes`, `Documents\Work` is intact; a mixed-case, trailing-slash, `..`-inside-the-folder value is removed with the folder.
- `h4_dotdot_in_the_profile_variables_is_refused`.
- `h5_a_custom_data_folder_that_is_a_junction_or_behind_one_is_never_written_through`: (1) MEMB_DATA_DIR is a junction whose target holds memb files: the dry run says "is a link", `--data-dir-too` (dry run and `--yes`) refuses, the target is intact; (2) a junction as an ancestor of the data folder: refused, intact; (3) `link\..\plain`: Windows resolves `..` in the text, so only `plain` is acted on and the junction's target is untouched; (4) the same folder by a plain path (upper case, `.`/`..`, trailing separators): only memb's own files go, `notes.txt` stays.
- `h5_a_junction_between_the_memb_folder_and_what_is_deleted_inside_it_is_removed_as_a_link` (two nested junctions inside `data`).
- Unit tests: `normalising_resolves_dots_separators_prefixes_and_case_and_rejects_what_it_cannot`, `the_guard_accepts_only_paths_inside_the_boundary_with_no_link_on_the_way`.

### Self-review sweep of `setup.rs` (every delete, rename, create, spawn and registry/environment call outside the tests)

Deleting or removing, all in `uninstall`, all through the layer:

| call | where | goes through |
|---|---|---|
| `remove_dir` / `remove_file` of a link | `remove_link` | private; only `walk` and `all_but` call it; reached only after `guard` |
| `remove_file`, `remove_dir` | `walk`, `retry` | private; `walk` never follows a link (`is_link` first) and is reached only via `safe_remove` and `safe_remove_all_but` (both call `guard` first) |
| `remove_dir` of the custom data folder | `safe_remove_empty_dir` | `guard` + not a link, and only when empty |
| every delete in `run_uninstall` (home/legacy link, the entries beside the running program, the folders, memb's own entries of a custom folder) | `run_uninstall` | `safe_remove`, `safe_remove_all_but`, `safe_remove_empty_dir`; `run_uninstall` itself makes no `fs::remove_*` call |
| `cmd.exe /C ... rmdir /s /q` after exit | `spawn_deferred_removal` | started only after `guard(folder, folder)` and `!is_link(folder)`, for a folder that is `plan.home` or `plan.legacy` (normalised) |
| `Stop-Process` | `run_uninstall` (powershell) | matches only processes whose path starts with the memb folder plus a separator, never this process |
| `Stop-ScheduledTask` / `Unregister-ScheduledTask` | `run_uninstall` (powershell) | the task name only (`MEMB_DAEMON_TASK_NAME` or `MemberBerriesDaemon`), no path |
| user environment variable removal | `user_env_remove` | names are fixed; `MEMB_DATA_DIR` only when `inside_all` says it is in memb's folders; `MEMB_SCROLL_CAPTURE`/`MEMB_NO_MEMORY` only with `--also-env`; the test hook writes only the stand-in file |

Creating or renaming, none of which deletes user data (outside the uninstall layer, listed for completeness):

| call | what it touches |
|---|---|
| `write_atomically`: `write` + `rename` of `config.toml.tmp` over `config.toml`, `remove_file(tmp)` on failure | the data folder's own `config.toml` and its own temp file |
| `run_config`, `first_run_if_needed`, `run_setup`: `create_dir_all(root)`, `write(config.toml)` only when it does not exist, the marker file | the resolved data folder; nothing is overwritten |
| `migrate`, `copy_dir`: `create_dir_all`, `copy` | copies the old store into the per-user folder; never overwrites a database or an existing file, never deletes the source |
| `ensure_task`: writes `memb-install-task-<pid>.ps1` in the temp folder, `remove_file` of it afterwards; powershell runs it | its own pid-named temp file; the task script registers or re-points a task by name |
| `ps(...)` queries and `Start-ScheduledTask` | read-only, or start by task name |

A grep for `fs::(remove|rename|write|copy|create)`, `File::create`, `Command::new`, `spawn`, `output` and `set_var` over the non-test part of `setup.rs` found nothing else; no direct `remove_*` call exists outside `walk`, `retry`, `remove_link` and `safe_remove_empty_dir`.

### Not verified (third pass)

- Symbolic links (as opposed to junctions) go through the same `is_link`/`guard`, but no test creates one (a symlink needs a privilege the test account may lack).
- Short (8.3) names: a current folder or profile given as a short name is compared by its normalised text and by its canonical form (which expands short names), but no test uses one.
- Files held open by a host while uninstalling, and the installed (not copied) program removing its own folder, were not exercised; the deferred removal is tested with a copy of the program in a temp profile.
- A profile reached through a junction above it is followed (it is the user's own profile); not tested.

### Proof of the third pass

| check | result |
|---|---|
| `crates/memb/tests/setup.rs` | 16 pass, 1 opt-in (11 before; 5 new: H4 x2, H5 x2, deferred removal); opt-in throwaway-task test passes with `--ignored` (none left) |
| unit tests in `setup.rs` | 9 pass (7 before, 2 new) |
| `cargo test --workspace --locked --offline --no-fail-fast` (background) | 28 suites, 0 failed (`t056_workspace3.log`) |
| `cargo build --release`, `scripts/package.py`, `scripts/smoke-packages.py` | PASS at 0.21.0 (memb.plugin, memb-agy.zip, memb-codex.zip rebuilt; smoke: three packaged binaries shared memory) |
| fresh temp profile, release binary, throwaway task `MembT056Throwaway4` | first run printed the notice and wrote `config.toml`, the task was registered; H4 value (`<profile>\.memberBerries\..\Work`) listed as "found, not removed", `uninstall --yes` removed the task and folder, the variable stayed in the stand-in file and `Work\memory.redb` survived; H5 (`MEMB_DATA_DIR` = junction to `Work`, `--data-dir-too --yes`) refused with "is a link", exit 1, `Work\memory.redb` survived; a second first run + `uninstall --yes` removed the task, the in-folder `MEMB_DATA_DIR` and the folder, kept `MEMB_SCROLL_CAPTURE=1` and `UNRELATED=keep` |
| cleanup | no throwaway task, no temp folder left; the real `MemberBerriesDaemon` task still Running, daemon PID 44280 alive, real user variables unchanged, `bin\memb.exe` of the real install present |

**Mistake in this run, disclosed:** my first fresh-profile attempt (`fresh3`) inherited the real user variable `MEMB_DATA_DIR` from my own shell, so `memb doctor` ran against the REAL data folder (opened `memory.redb`, which refreshed its timestamp and `kb.version`; the size, 2784 KiB, is unchanged) and the first-run path was skipped. Its `uninstall` runs did not pass `--data-dir-too`, so nothing was removed (the dry-run text said "Not removed ... pass --data-dir-too"), and the later probe pointed `MEMB_DATA_DIR` at a temp junction and was refused. I then cleared `MEMB_DATA_DIR`, `MEMB_SCROLL_CAPTURE`, `MEMB_NO_MEMORY` and `MEMB_NO_TASK_SETUP` from the shell and repeated the run (`fresh4`, the table row above). The real data folder's files are all present; nothing of it was deleted or rewritten beyond that read-open of `doctor`.

## Fourth pass: kb-qa rejected the third build (case C045: a test seam shipped in the release binary)

**Defect (P1):** `user_env_get` and `user_env_remove` honoured `MEMB_FAKE_USER_ENV` in every build, and `user_env_remove` rewrote whatever file that variable named with `std::fs::write`. kb-qa reproduced it: a file holding `MEMB_DATA_DIR=<home>` and `important=keep-me` was rewritten by `memb uninstall --yes`. That is a shipped way to rewrite a file outside memb's folders.

**Fix:** the seam is behind one function, `fake_user_env()`, that is `#[cfg(debug_assertions)]` (reads `MEMB_FAKE_USER_ENV`) in debug builds and `#[cfg(not(debug_assertions))]` (always `None`) in release builds; both `user_env_get` and `user_env_remove` call only that function. `cargo test` runs on the debug profile, so every test that uses the stand-in keeps working; the release binary has no seam at all.

**Proof the release build has no seam:**
- Regression test `the_user_environment_stand_in_file_is_a_debug_build_seam_only` (`tests/setup.rs`): runs `uninstall --yes` with `MEMB_FAKE_USER_ENV` naming a file with `MEMB_DATA_DIR=<temp home>` and `important=keep-me`; under debug it expects the stand-in to be honoured, under release it expects the file byte for byte unchanged. Unit test `the_user_environment_stand_in_is_compiled_out_of_release_builds` asserts `fake_user_env().is_some() == cfg!(debug_assertions)`. Both pass under the normal debug profile AND under `cargo test --release` (run for exactly these two tests; the unit test deliberately never calls `user_env_remove`, which without the seam would touch the real variables).
- Manual probe with the release binary (`target\release\memb.exe`, temp profile): the same file content, `MEMB_FAKE_USER_ENV` set, `uninstall --yes` removed the temp task and the temp folder and left the file unchanged (`file unchanged: True`). The release binary read the real user variables (read-only, listed as "found, not set by memb, not removed") because it has no stand-in.

### Sweep of every environment override in non-test code

Searched all `crates/*/src` for `MEMB_*` outside `#[cfg(test)]` code (the `MEMB_TEST_*`, `MEMB_CFG_TEST_*`, `MEMB_JOB_TEST_CHILD` ones are inside `mod tests` blocks: `memb-store`, `memb-rag`, `memb-embed/gemma.rs`, `memb-win`, `memb/config.rs`; they are not compiled into a binary).

| variable | where | can a release build honour it? | can it make uninstall rewrite or delete anything outside memb's folders? |
|---|---|---|---|
| `MEMB_FAKE_USER_ENV` | `setup.rs` | **no, debug builds only (fixed)** | n/a: absent from release |
| `MEMB_NO_TASK_SETUP`, `MEMB_NO_TASK_START`, `MEMB_NO_FIRST_RUN` | `setup.rs` | yes: each only makes memb do less (skip Task Scheduler calls, skip starting the task, skip the bootstrap) | no: no path, only skips actions (with `MEMB_NO_TASK_SETUP`, uninstall skips the task removal and the process stop) |
| `MEMB_DAEMON_TASK_NAME` | `setup.rs`, `diag.rs` | yes, user-facing: names the scheduled task | it reaches Task Scheduler as a name only (`Stop-`/`Unregister-ScheduledTask -TaskName`), never a path. New guard: uninstall only unregisters a task whose name starts with `Memb`, so the variable cannot aim it at someone else's task (test `uninstall_only_unregisters_a_task_whose_name_says_it_is_memb`) |
| `MEMB_BIN_DIR` | `main.rs` `stable_bin_dir` | yes, user-facing: where `install-exe`/first run copies memb for the task | not read by uninstall at all; uninstall never deletes through it (a copy placed there outside memb's folders is left, not removed) |
| `MEMB_DATA_DIR` | `setup.rs` | yes, user-facing | outside memb's folders it is only listed; the `--data-dir-too` rules and the link/real-path checks apply (third pass) |
| `MEMB_SCROLL_CAPTURE`, `MEMB_NO_MEMORY`, `MEMB_IGNORE_DIRS`, `MEMB_INTERNAL` | capture gates | yes | no path is written or deleted |
| `MEMB_EMBED_*`, `MEMB_GEMMA_MODEL_DIR`, `MEMB_SNOWFLAKE_*`, `MEMB_RETRIEVAL_*`, `MEMB_IN_SERVICE` | embeddings, retrieval | yes, product settings | uninstall does not read them; they are not used to choose anything it deletes |

### Other fixes in this pass

- **P3 wording:** when the default per-user data folder `home\data` is itself a junction and `MEMB_DATA_DIR` is unset, the dry run said "(MEMB_DATA_DIR) is a link". The `(MEMB_DATA_DIR)` label is now printed only when the folder came from that variable (`Plan.custom_label`); the existing junction test asserts the text no longer names the variable.
- **Link wording (A-3):** `memb config set`, `memb setup` and the first run write under the data folder without a link check, and a user may relocate the data folder with a junction on purpose, so a refuse-if-link check there would break that. The wiki and the CHANGELOG now say the link guarantee covers `uninstall` only.

### Proof of the fourth pass

| check | result |
|---|---|
| `crates/memb/tests/setup.rs` | 18 pass, 1 opt-in (16 before; 2 new: seam, task name); opt-in throwaway-task test passes with `--ignored`; no `MembSetupTest` task left |
| unit tests in `setup.rs` | 10 pass (9 before; 1 new) |
| the two seam tests under `cargo test --release` | pass |
| `cargo test --workspace --locked --offline --no-fail-fast` (background; shell had every `MEMB_*` variable cleared) | 28 suites, 0 failed (`t056_workspace4.log`) |
| `cargo build --release`, `scripts/package.py`, `scripts/smoke-packages.py` | PASS at 0.21.0 |
| release binary, temp profile, throwaway task `MembT056Fourrel` | first run printed the notice once (not on the second `doctor`), `12 check(s), 0 failed, 0 warning(s)`, task registered; the dry run listed the task and folder; the seam probe above |
| debug binary, temp profile, throwaway task `MembT056Fourdbg`, stand-in file | full uninstall: removed the task, the in-folder `MEMB_DATA_DIR` and the folder; the stand-in kept `MEMB_SCROLL_CAPTURE=1` and `UNRELATED=keep` |
| cleanup | no throwaway task, no temp folder; real `MemberBerriesDaemon` Running, daemon PID 44280 alive, real `config.toml` hash unchanged, real user variables not written |

All `MEMB_*` variables were cleared from the shell before any memb run in this pass (the shell had inherited the real `MEMB_DATA_DIR`).

### Not verified (fourth pass)

- Symbolic links (as opposed to junctions), 8.3 short names, uninstalling while a host holds files open, the installed program removing its own folder and a profile reached through a junction are still not exercised (see the earlier passes).
- A debug build still has the stand-in seam by design; it is never packaged (`scripts/package.py` ships the release build), which is checked by the release probe above, not by inspecting the packaged binaries.
- A copy of memb placed by `MEMB_BIN_DIR` outside memb's folders is not removed by uninstall (not listed either).

## Fifth pass: kb-qa rejected the fourth build (case C046: the task-name guard matched too much)

**Defect (P1):** the guard added in the fourth pass accepted any `MEMB_DAEMON_TASK_NAME` that started with `memb` (lower-cased), so `MEMB_DAEMON_TASK_NAME=MembershipQA_T056 memb uninstall --yes` unregistered a user's unrelated task `MembershipQA_T056`.

**Fix:** one rule, `valid_task_name` in `setup.rs`: the name must be **exactly `MemberBerriesDaemon`**, or `MemberBerriesDaemon-` followed by **1 to 40 ASCII letters, digits, `-` or `_`**, case-sensitive. Anything else is refused with a message that names the rule.

- `task_name()` (the only reader of the variable in `setup.rs`) validates and returns `Result`; a non-Unicode value is refused too (it used to fall back silently to the default).
- `task_ps()` is the only way `setup.rs` talks to Task Scheduler for a named task, and it validates again before every call (defence in depth), so `task_exists`, `Start-ScheduledTask` and the `Stop-`/`Unregister-ScheduledTask` of uninstall cannot be reached with a bad name even by a future caller.
- `ensure_task` (used by the first run, `memb setup task` and `memb setup all`) now validates **before** it copies the program or runs anything.
- `uninstall` with a refused name prints `memb: not touching any scheduled task: MEMB_DAEMON_TASK_NAME=... is refused: <rule>` and goes on to remove only the folders (the folders do not depend on the name).
- `memb setup status` and `memb doctor` report the refusal ("not queried") instead of looking the task up.
- `scripts/install-daemon-task.ps1` and `scripts/uninstall-daemon-task.ps1` check `-TaskName` with `[ValidateScript({ $_ -cmatch '^MemberBerriesDaemon(-[A-Za-z0-9_-]{1,40})?\z' })]` (`-cmatch`: case-sensitive, so the Kelvin sign and similar look-alikes do not match `[A-Za-z]`; `\z`: a trailing newline does not slip past `$`). The parameter check runs before `-WhatIf` and before anything else in the script.
- The tests' throwaway names are now `MemberBerriesDaemon-test-<short><pid>` (`tests/setup.rs`, `tests/daemon_task.rs`).

### Every place the task name reaches a command

| where | how the name is passed | validated |
|---|---|---|
| `task_exists` (uninstall plan, `setup status`) | `powershell -Command "Get-ScheduledTask -TaskName $env:MEMB_PS_TASK"`, name in an environment variable, never in the script text | `task_ps` |
| `Start-ScheduledTask` after registering | same, environment variable | `task_ps` |
| `Stop-ScheduledTask` / `Unregister-ScheduledTask` in `uninstall` | same, environment variable | `task_ps` |
| `ensure_task`: `powershell -File install-daemon-task.ps1 -TaskName <name>` (and `-Repoint`) | a separate argument of `Command` (no shell, no string building) | `task_name()` before anything, then the script's own `ValidateScript` |
| inside `install-daemon-task.ps1` / `uninstall-daemon-task.ps1` | PowerShell parameter `$TaskName` passed to `Get-/Register-/Set-/Stop-/Unregister-ScheduledTask`; also printed in messages | `ValidateScript` at parameter binding |
| `doctor` (`diag.rs`): `schtasks /Query /TN <name> /V /FO LIST` | a separate argument of `Command` | `valid_task_name` before the query, otherwise "not queried" |
| tests' cleanup (`schtasks /Delete /TN <name> /F`) | a separate argument | names made by the tests themselves |

No place builds a command line or script text from the name by string interpolation.

### Near-miss names tried (all refused; unit test `task_names_are_exactly_memberberriesdaemon_or_that_with_a_short_safe_suffix`, integration test `only_memberberriesdaemon_task_names_are_ever_used` through `uninstall`, `setup task`, `setup status`, `doctor`, and `the_task_scripts_refuse_a_name_that_is_not_memberberries_daemon` for both scripts)

`MembershipQA_T056`, `MembSetupTest1`, `SomeoneElsesBackup`, `MemberBerriesDaemonX`, `MemberBerriesDaemon-`, `memberberriesdaemon`, a name with a space, `*` or `?` wildcards (`MemberBerries*`), `..\x`, `/` and `\` separators (`\Microsoft\Windows\MemberBerriesDaemon`), `"`, `'`, `;`, `$`, a backtick, a trailing or embedded newline, leading or trailing space, a 41-character suffix, the Kelvin sign U+212A, Cherokee letters, a full-width `M`, an accented letter. Accepted: `MemberBerriesDaemon`, `MemberBerriesDaemon-test-x`, `MemberBerriesDaemon-A_b-9`, a 40-character suffix.

### Regression tests that touch a real task

`a_foreign_task_with_a_memb_like_name_survives_uninstall_and_setup` (opt-in, `--ignored`): registers a real throwaway task `MembershipXYZ<pid>` (not memb's, action `cmd.exe /c exit 0`), then runs `memb uninstall --yes`, `memb setup task`, and a first run (`doctor`) all with `MEMB_DAEMON_TASK_NAME` set to it. The task still exists, its XML is byte-identical, and no `memb.exe` was copied. The existing opt-in test `first_run_registers_the_task_and_uninstall_removes_it` now uses a `MemberBerriesDaemon-test-...` name (registered, re-pointed, removed). Both remove their task in a drop guard.

### Also fixed from the self-review

- **`cmd` metacharacters in the deferred removal:** the folder goes into `cmd /C "... rmdir /s /q "<folder>""`, where `%` is expanded even inside quotes (a folder literally named `%TEMP%` would have aimed `rmdir` at the real temp folder). `spawn_deferred_removal` now refuses a folder name containing `%`, `^`, `&`, `|`, `<`, `>`, `!` or `"`; uninstall then says to delete the folder by hand (unit test `the_deferred_removal_helper_refuses_a_folder_name_cmd_would_interpret`).
- **Line breaks in `memb config set`:** `set_key` refuses a value containing a line break (it could have written a second key or table into `config.toml`). The strict re-parse already refused the cases I tried (probe: a quote-and-newline value, an unknown table, a value of `"; rm -rf /`: all refused, the file unchanged), so this is a second, explicit check (unit test).

### Final self-review from the attacker's view: what a hostile or merely odd value can make these commands do

| input | worst thing it can do now | why |
|---|---|---|
| `USERPROFILE`, `LOCALAPPDATA`: empty, relative, `..`, a drive root, the cwd, an ancestor, a junction, a short (8.3) name | nothing is deleted; the command refuses and says why | `absolute_env`, `lexnorm`, `check_target` on normalised and canonical forms (tests) |
| `MEMB_DATA_DIR`: `..` out of memb's folders, junction, junction ancestor, UNC, verbatim `\\?\`, trailing separators, case | the variable is kept and the folder is left alone unless it is a plain folder holding `memory.redb`/`config.toml` and `--data-dir-too` is given; then only memb's own entries go | `inside_all`, `custom_refusal`, `guard` (tests; kb-qa probes) |
| `MEMB_DAEMON_TASK_NAME`: any name other than `MemberBerriesDaemon[-suffix]` | nothing registered, started, re-pointed or unregistered; refused with the rule | `valid_task_name` (this pass) |
| `MEMB_BIN_DIR`: any absolute folder | `install-exe`/the first run write `memb.exe` (and move an old `memb.exe` aside as `memb.exe.old`, deleting only `memb.exe.old`/`memb.exe.new`) in that folder; uninstall never reads it and deletes nothing there | user-facing override, documented; the write is the point of the variable |
| `MEMB_NO_TASK_SETUP`, `MEMB_NO_TASK_START`, `MEMB_NO_FIRST_RUN` | memb does less | no path involved |
| `MEMB_FAKE_USER_ENV` | nothing in a release build; a debug build (never shipped) honours it | `cfg(debug_assertions)` (fourth pass) |
| `MEMB_SCROLL_CAPTURE`, `MEMB_NO_MEMORY`, `MEMB_IGNORE_DIRS` | change what is captured; no path is written or deleted by them | capture gates |
| command-line arguments of `uninstall`, `setup`, `config` | an unknown flag is a usage error (exit 2); `uninstall` needs `--yes` and then the exact word `DELETE` on stdin (a BOM is ignored; anything else cancels) | `run_uninstall` argument loop |
| `memb config set`: an unknown key, a bad type, a value with quotes or a line break | refused, file unchanged | `known_key`, strict re-parse, line-break check |
| file and folder names inside memb's folders (spaces, `%`, `&`, reserved-looking names, links) | removed as ordinary entries or as links; never followed; a name with `%^&|<>!"` only stops the deferred `cmd` removal of the folder holding the running program | `walk`, `guard`, `spawn_deferred_removal` check |
| the current folder | uninstall refuses if it is, or is inside, a folder it would delete | `check_target` |
| `config.toml` contents (written by the user, read by every command) | not used by uninstall; setup edits only known keys | n/a to uninstall |
| processes: the daemon and embedding service | only `memb.exe` processes whose path starts with the memb folder plus a separator are stopped, never this process, never a host's plugin copy | `Stop-Process` filter |

### Proof of the fifth pass

| check | result |
|---|---|
| `crates/memb/tests/setup.rs` | 19 pass, 2 opt-in (18 before; new: task-name rule, the two scripts; the foreign-task test is opt-in); both opt-in tests pass with `--ignored`: `a_foreign_task_with_a_memb_like_name_survives_uninstall_and_setup` (real task `MembershipXYZ<pid>` survives uninstall, `setup task` and a first run with its XML byte-identical) and `first_run_registers_the_task_and_uninstall_removes_it` |
| `crates/memb/tests/daemon_task.rs` opt-in test (registers, re-points and removes a throwaway task through the PowerShell scripts, now named `MemberBerriesDaemon-test-<pid>`) | pass |
| unit tests in `setup.rs` | 12 pass (new: task-name rule, deferred-removal metacharacters; the config test gained the line-break cases) |
| `cargo test --workspace --locked --offline --no-fail-fast` (background; all `MEMB_*` variables cleared from the shell) | 28 suites, 0 failed (`t056_workspace5.log`) |
| `cargo build --release`, `scripts/package.py`, `scripts/smoke-packages.py` | PASS at 0.21.0 |
| release binary, temp profile, task `MemberBerriesDaemon-test-p5rel` | first run notice once, `12 check(s), 0 failed, 0 warning(s)`, task registered, dry run lists task and folder; `MEMB_FAKE_USER_ENV` probe: file unchanged; uninstall removed the task and folder |
| debug binary, temp profile, task `MemberBerriesDaemon-test-p5dbg`, stand-in file | full uninstall removed the task, the in-folder `MEMB_DATA_DIR` and the folder; the stand-in kept `MEMB_SCROLL_CAPTURE=1` and `UNRELATED=keep` |
| cleanup | no `MembershipXYZ` or `MemberBerriesDaemon-test` task left, no temp folder left; real `MemberBerriesDaemon` Running, PID 44280 alive, real `config.toml` hash unchanged, real user variables not written, `bin\memb.exe` of the real install untouched |

### Not verified (fifth pass)

- Symbolic links (as opposed to junctions), 8.3 short names, uninstall with files held open by a host, the installed program removing its own folder and a profile reached through a junction are still not exercised by tests.
- The scripts' `-cmatch` rule was tested with a Kelvin-sign name and the usual near misses, not with every Unicode look-alike.
- Names are checked by rule, not against the real task list: a task that really is called `MemberBerriesDaemon-<suffix>` but was created by someone else is, by definition of the rule, treated as memb's.
