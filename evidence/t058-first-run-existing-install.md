# T058: first run must not touch an existing install (2026-12-01, memb 0.21.1)

## T1 checkpoint

Claim: a per-user data folder that already holds memb data (`memory.redb` or `config.toml`) but has no `.first-run-done` marker is
no longer bootstrapped, and a byte-identical stable program is never replaced or moved aside. A fresh, empty folder still bootstraps once.

Why: T057 found that the user's real data folder (`%USERPROFILE%\.memberBerries\data`) predates the marker, and that Codex does not pass
`MEMB_DATA_DIR` to its MCP server, so the first real Codex start would have run the 0.21.0 bootstrap against it: copy that package's
`memb.exe` into `bin`, move the program the daemon runs from aside, and re-point and start the task.

## What changed

- `crates/memb/src/setup.rs`, `first_run_if_needed`: after the marker check, a folder with `memory.redb` or `config.toml` gets only the marker
  (content `existing`) and one short notice (defaults now: capture on, curation on when agy/codex found, how to turn each off, `memb setup task`,
  `memb uninstall`). No config written, no program copy, no task call. If the marker cannot be written it prints nothing (no repeated notice).
- `crates/memb/src/main.rs`, `install_stable_exe`: new `files_identical` (length first, then 64 KiB blocks, stop at the first difference, any read error means
  "not identical"). An identical `bin\memb.exe` is left alone: no `.new`, no `.old`, no move-aside, no rewrite (same mtime). A different one is replaced as in 0.21.0.
- CHANGELOG 0.21.1 (patch, hedged), `wiki/Install.md` paragraph in "One data folder for every host", version bump with `scripts/bump-version.py`.

## Decision: does the MCP server start run first run at all?

Checked in `main.rs`: `data_root_bootstrapped()` is called by `run_doctor` and by `settings_with_config()`; `settings_with_config()` is what `memb mcp` (`run()`),
`daemon`, `routine run-now`, `curate`, `proposals` and `inspect` use. Hooks use `data_root()` (no bootstrap). So a host starting `memb mcp` in an unknown
environment CAN trigger first run. Decision: keep that (it is how a plugin user is set up with no manual step, the product decision of 2026-12-01), and make it safe
instead of restricting it: it can only act on an empty or absent folder (this change), and the strict task-name rule, the path layer and the `MEMB_DATA_DIR`-set skip
from T056 are untouched. Anyone who wants it off sets `MEMB_NO_FIRST_RUN=1`. Not changed: hooks still never bootstrap.

## Proof

| check | result |
|---|---|
| `cargo test -p memb --test setup --locked --offline` | 21 passed, 0 failed, 3 ignored (the three opt-in throwaway-task tests) |
| same with `-- --ignored` (throwaway task names `MemberBerriesDaemon-test-*`) | 3 passed; afterwards `Get-ScheduledTask` lists only the real `MemberBerriesDaemon` |
| new integration test `an_existing_install_without_the_marker_is_not_bootstrapped` | stand-in `memory.redb` + hand-made `config.toml`, no marker: only the notice; every file byte-identical except the marker and the empty `store.lock` that `doctor` itself takes; no `bin` folder; notice not repeated |
| new integration test `an_identical_stable_program_is_left_alone_and_a_different_one_is_replaced` | first install prints `Installed`; second prints `Already in place`, same length and mtime, no `.new`/`.old`; a copy with one byte appended replaces it (length + 1) |
| new ignored test `an_existing_install_gets_no_task_and_no_copy_even_with_the_scheduler_on` | with the real Task Scheduler and a throwaway name: no task registered, no `bin` created |
| new unit test `a_folder_that_already_holds_memb_data_is_never_bootstrapped` | passes for `memory.redb`-only and `config.toml`-only folders; existing bytes unchanged; once only |
| `cargo test --workspace --locked --offline --no-fail-fast` | 28 suites ok, exit 0 (log in the scratchpad) |
| release build, `scripts/package.py`, `scripts/smoke-packages.py` | pass at 0.21.1 (`memb 0.21.1`) |
| fresh temp profile, release binary (`USERPROFILE`/`LOCALAPPDATA`/`APPDATA` in a temp folder, throwaway task name, `MEMB_NO_TASK_SETUP=1`) | first `doctor`: `memb first run: set up ...`, 12 checks 0 failed; second `doctor`: no notice; folder holds marker, config, store |
| populated temp profile, release binary | notice `was set up before first run existed; nothing was changed there`; sha256 of `memory.redb` and `config.toml` identical before and after; only `.first-run-done` and `store.lock` appeared; no `bin` |

## Real machine

Not touched. Before and after: `MemberBerriesDaemon` Running, daemon PID 13348 still running; no first run, setup, install-exe or uninstall was run against the real folder;
all MEMB_* variables were cleared in the shell first (the shell had inherited the real `MEMB_DATA_DIR`) and every command used a temp profile and a throwaway task name.
The real `bin\memb.exe` is still 0.21.0 (the new build is in `target` and `dist` only).

## Not verified

- The folder test uses a stand-in database file, not a real populated store (a real redb file was not copied into the test).
- No live host (Codex, Claude desktop, Antigravity) started memb on a populated folder with this build; the Codex path was reasoned from T057.
- The full-comparison path for a program that differs only after the first block is covered by the one-byte-appended test only.
- `memb setup task` on the user's real install is still the way to register or repair the task by hand; not run here.
