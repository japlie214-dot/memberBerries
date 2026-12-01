# T055: one fixed data folder for every host (2026-12-01)

## T1 checkpoint

Claim: `memb doctor` warns (Windows) when `MEMB_DATA_DIR` is unset or the data folder is inside an app package, and prints the fix; the
install docs describe the fixed folder; the daemon console prints a start banner (version, data folder, curation, routine time, mirror), a
warning when the data folder may differ between hosts, and a UTC time on every later status line. Version 0.20.0 (minor: new doctor
check and daemon output).

Background: on 2026-12-01 the Claude desktop app and the scheduled task were found to use two different stores, because the app is a
packaged app whose `%LOCALAPPDATA%` writes are redirected into `%LOCALAPPDATA%\Packages\Claude_...\LocalCache\Local\...` (T035 evidence).

### What changed

| file | change |
|---|---|
| `crates/memb/src/diag.rs` | `data_dir_advice(root, env_set)` (pure, tested) and a `data dir location` warning in `doctor` on Windows |
| `crates/memb/src/main.rs` | `utc_stamp`, `daemon_log`, `daemon_banner`; the daemon prints the banner and a one-line warning at start; its status lines (memory pressure, routine done or failed, curation done or skipped) go through `daemon_log` |
| `wiki/Install.md` | new first section "One data folder for every host" with the one-line fix and how to keep an existing store |
| `wiki/Operations.md` | "Console log" bullet: banner, UTC times, closing the window stops the daemon |
| `CHANGELOG.md`, manifests | 0.20.0 |

The code reads the environment and the data folder path only; it never moves, copies or rewrites a store.

### Proof

| check | result |
|---|---|
| unit test `data_dir_advice_flags_a_package_folder_and_an_unset_variable` | package path warns with the variable set or not; forward slashes and upper case count; a fixed folder with the variable set is clean; the default folder without the variable warns and names `SetEnvironmentVariable('MEMB_DATA_DIR'`; a folder merely named `Packages` is clean |
| integration test `doctor_warns_about_an_app_package_data_folder_and_not_about_a_fixed_one` | a fixed `MEMB_DATA_DIR`: no `data dir location` line; a made-up `...\Packages\Claude_x\LocalCache\Local\memberBerries`: `warn data dir location:` with "inside an app package", the fix and "restart every host", exit code 0, "1 warning(s)" |
| unit tests `utc_stamp_formats_known_instants`, `the_daemon_banner_names_version_data_dir_and_curation` | 1970-01-01, a leap day, the day after, 2026-12-01 04:27:42 and 2099-12-31 23:59:59 format correctly; the banner names the version, the data folder, curation and auto-apply on/off, routine time and mirror |
| real daemon on a temporary folder (`target\release\memb.exe daemon`, started and then stopped by its own PID) | plain folder: `2026-12-01 04:56:11Z memb daemon 0.20.0 started; data dir ...\t055_daemon\plain; curation off, auto-apply off; routine at 15:45 WIB, cooldown 20 h; mirror off`. A folder with `\Packages\...\LocalCache\` in its path: the same line plus `2026-12-01 04:56:16Z memb: warning: the data folder may differ between hosts; run `memb doctor` for the fix` |
| `cargo test --workspace --locked --offline --no-fail-fast` | 217 passed, 0 failed |
| release build, `scripts/package.py` (dist rebuilt after the release build), `scripts/smoke-packages.py` | `memb 0.20.0`; smoke PASS (hooks ok for all three packages, `agy plugin validate --strict` ok, three packaged binaries share memory) |

## What was not verified

- The warning logic runs on paths and on a doctor run with a made-up package folder, not inside the real Claude app. The unset-variable branch is covered only by the unit test (an integration run without `MEMB_DATA_DIR` would open the user's real default folder, so none was made).
- The banner and timestamps were seen from a daemon started by hand on a temporary folder, not from the scheduled task's window.
- No heartbeat: between routines a quiet console prints nothing.
- The user's running daemon (started from the 0.18.0 build), data folder, scheduled task and environment variables were not touched; they keep running the old build until the user restarts them.
