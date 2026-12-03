# T063: the flaky parallel first-run tests

## What failed (baseline code, 8403db6 plus the test-only T068 change)

| Run | Failure |
|---|---|
| full workspace run 2 | `four_parallel_first_runs_give_one_bootstrap_and_one_notice`: one of the four doctors exits 1 with `FAIL database: memory.redb opened but its nodes could not be read`. Also `a_future_dated_lock_is_taken_over_at_once`: "no 20 second wait: 21.3985346s" (setup suite took 138 s that run; the machine was loaded and slept during the run) |
| full workspace run 3 (624 s) | `four_parallel_first_runs_…`: the same FAIL database line |
| T060's earlier report | the same test failed 2 of 3 setup-only runs, also on unchanged b02d545 |

## Cause

**The parallel first runs: a real product defect.** Four `memb doctor` processes start on one fresh profile. Every store operation takes the OS store lock with a 3 s wait (`memb_store::acquire_os_lock`). With four processes each opening, migrating and reading, one doctor can miss its 3 s window. `load_all_nodes` then returns the busy error, and doctor turned it into `FAIL database: … nodes could not be read` and exit code 1. The store was fine; it was only in use. That is a false diagnosis.

The diagnosis is confirmed by the fix's discriminator. With zero patience, the busy error surfaces as the new busy warning, not some other error. See "Proof".

**The future-dated lock: a test artifact.** The test asserted a fixed 15 s wall-clock bound for one debug `memb doctor`. On a loaded machine one doctor alone can take that long. The bound was meant to catch the 20 s wait for a live lock. That wait prints "another memb process has been setting up … continuing without waiting" and never prints the first-run notice, so the reply text tells the two apart without relying on a fixed clock.

**The parallel stable-program install: also a real product defect.** It showed up in run 10 of the first 20-run round (after the doctor fix), with one installer exiting 1:

```
memb: daemon install-exe failed: cannot move the existing …\stablebin\memb.exe aside: …\memb.exe does not really lie inside …\stablebin; refused
```

Installer B saw `memb.exe` present and decided to move it aside. Before B's rename, installer A moved that same file aside. B's path-safety check then could not resolve the vanished file and refused. The message is the guard's, but the cause is the race. Under stress the old code failed 14 of 24 test processes: 8 at a time, 3 batches, each with 5 rounds of 4 parallel installers. 12 failed with "cannot move the existing … aside" and 2 with "cannot place …".

## Fix

- `crates/memb/src/diag.rs`:
  - `while_busy(patience, f)` runs a store call again while it fails only because the store is busy (`memb_store::classify(..) == Busy`), for up to `STORE_PATIENCE` (30 s).
  - The doctor database check uses it for the open (when the caller could not open the store) and for reading the nodes.
  - A store still busy after 30 s gives `warn database: memory.redb is busy: another memb process kept it for over 30 s; nothing was found wrong with it. Run memb doctor again when that process is done`.
  - Any other error is still the same FAIL.
- `crates/memb/src/main.rs` (`install_stable_exe`, plus the new `place_staged`): the swap is tried up to 5 times. Each attempt first checks whether a byte-identical program is already at the name, which another installer may have just placed, and then counts as done. A failed swap puts the aside copy back only when nothing else took the name meanwhile. The path-safety guards are unchanged.
- `crates/memb/tests/setup.rs` (`four_parallel_installs_…`): 5 rounds instead of 1, because the race shows in a minority of rounds.
- `crates/memb/tests/setup.rs` (`a_future_dated_lock_is_taken_over_at_once`): the test times a lock-free first run on a second profile at the same moment. It requires the take-over run to stay within that time plus 10 s, and requires the reply to show no live-lock wait.

## Proof

| Command | Result |
|---|---|
| `cargo test -p memb --bin memb diag::` | 6 passed, including `a_busy_store_is_retried_and_other_errors_are_not` and `doctor_waits_for_a_store_another_process_holds_briefly` (a lock held for 4.5 s, longer than one 3 s wait: database ok) |
| the same test with `STORE_PATIENCE` = 0 (discriminator, then restored) | FAILED: `warn database: memory.redb is busy …`. Without the wait, doctor gives up on a briefly held store, and the error class is Busy |
| first 20-run round of the setup suite (doctor fix only) | stopped after 14 runs: 13 ok, run 10 failed `four_parallel_installs_…` (the install race above); no doctor or future-lock failure |
| install stress on the OLD install code (24 processes × 5 rounds × 4 installers) | 14 of 24 FAILED |
| the same stress with the install fix | 24 of 24 ok |
| `cargo test -p memb --test setup` ×20, all fixes | 20 of 20 ok (30 passed, 4 ignored each; 36 to 67 s) |
| `cargo test --workspace --no-fail-fast` ×3, all fixes (T072, T068, T063) | exit 0 each, 264 s / 281 s / 303 s, 355 passed, 0 FAILED |

All runs used `CARGO_TARGET_DIR=C:	mp\hyg` with MEMB_* cleared, in worktree agent-af29257b2de1ee082, with throwaway profiles only. No real task name, real store or daemon was touched; the scheduler-touching tests stay `#[ignore]`.
