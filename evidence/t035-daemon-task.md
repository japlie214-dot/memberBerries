# T035: the MemberBerriesDaemon task could not launch its program (2026-12-01)

## T1 checkpoint

Claim: after this change a scheduled task can be pointed at a memb.exe that Task Scheduler can actually see, with
two commands, and `memb doctor` names them when the program is missing. Done ahead of 1.0.0 because the first logon
run of the real task failed.

| step | result |
|---|---|
| Logon run, 2026-11-30 09:00 | `LastTaskResult` 0x80070002 (file not found); task action `%LOCALAPPDATA%\memberBerries\bin\memb.exe` |
| `memb doctor` (release 0.17.4) from the Claude Code session | `warn scheduled task: ... points at a program that does not exist` while that file did not exist from the session; after a copy was made from the session it reported `ok` |
| `Start-ScheduledTask` after copying to that path from the session (10:59) | event 203 "failed to launch action", error 2147942402 again, although `Test-Path` from the session said True |
| Throwaway tasks, same user and settings (not the real task) | `cmd.exe` action: result 0; the same memb.exe copied to `C:\tmp`: result 0; the same file at `%LOCALAPPDATA%\memberBerries\bin`: result 2147942402 |
| A throwaway task that listed the folder | in the scheduler's view `%LOCALAPPDATA%\memberBerries` held only `config.toml` and `secrets`; no `bin`, no `memory.redb` |
| Package folder | `%LOCALAPPDATA%\Packages\Claude_pzs8sxrjxfjjc\LocalCache\Local\memberBerries` held `bin\memb.exe`, `memory.redb`, `models`, `curator-sandbox` |

Cause (supported by the rows above, not by Microsoft documentation I read): the Claude desktop app is a packaged app and its
writes under `%LOCALAPPDATA%` are redirected to its package folder, so a file it writes there is not visible to Task Scheduler.
Not established: how the original copy of 2026-11-25 came to be missing from the session's own view at the start of 2026-12-01.

Fix: `memb daemon install-exe` (copy the running executable to `%USERPROFILE%\.memberBerries\bin`, `MEMB_BIN_DIR` overrides;
moves an older copy aside first), `scripts/install-daemon-task.ps1 -Repoint` (changes only the program of an existing task) and
a default `-ExePath` at that folder; the doctor warning names both commands. Opt-in test
`cargo test -p memb --test daemon_task -- --ignored` registers a throwaway task, removes its program (doctor warns), installs
and re-points (doctor ok) and unregisters it; it passed (3 passed), and only the real task was left in the Task Scheduler.

Proof runs (0.17.5): `cargo test --workspace --locked --offline` all suites ok, `cargo build --release --locked --offline` ok,
`python scripts/smoke-packages.py` PASS.

## The real task, restored

Under the existing approval for the MemberBerriesDaemon task (D3 in T014), and with the program location changed from the
approved `%LOCALAPPDATA%` one to `%USERPROFILE%\.memberBerries\bin`: `memb daemon install-exe` from the release build,
`install-daemon-task.ps1 -Repoint` (before `...\AppData\Local\memberBerries\bin\memb.exe daemon`, after
`...\.memberBerries\bin\memb.exe daemon`), `Start-ScheduledTask`. Ten seconds later: state Running, `LastTaskResult` 267009
(running), process memb.exe (PID 37672) started from the new path at 10:07:13. `curator.daemon_enabled` is not set in
config.toml, so curation stays off. Not verified: a run started by a real logon, and a long unattended run.

## Not covered, found on the way

The same redirection applies to the data folder. A memb started from the Claude app reads and writes the package's
`memberBerries` folder (here 9:59 changes to its `memory.redb`); the daemon the task starts, a hook of another host or a terminal sees the real
folder, which held only `config.toml` and `secrets`. So the daemon may work on a different database from the one Claude
Desktop sessions use. Not examined; needs a decision (a fixed `MEMB_DATA_DIR` outside AppData for every host) before 1.0.0.
`memb doctor` run from inside the app shares the app's view and cannot detect this.
