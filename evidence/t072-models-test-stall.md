# T072: the models test that stalled in full workspace runs

## Cause

`memb models remove` without `--yes` asks "Type yes to delete …" through `confirm()`. `confirm()` reads a line from stdin whenever stdin is a terminal. On Windows, Rust's `is_terminal` is true for a console and also for an msys/Git-Bash pty pipe.

The unit test `models::tests::status_is_not_ready_when_verification_finds_a_corrupt_file_and_arguments_are_checked` runs `remove` without `--yes` and expects exit code 1. With a pipe or the null device as stdin, `confirm()` returns false at once and the test passes. With a terminal as stdin, it waits for an answer nobody types, with no CPU activity and no end. That is why it "passed alone" in some shells and hung in other full runs.

This was not a lock, a port or file contention.

## Reproduction (before the fix, commit 8403db6)

The test was started in a new console window, so its stdin was a console:

```
Start-Process cmd.exe '/c <memb test exe> --exact models::tests::status_is_not_ready_… > out.txt' -WindowStyle Minimized
```

| Observation | Result |
|---|---|
| After 90 s | still running; test exe CPU flat at 9.5 s (the hashing done, then idle) |
| libtest | "has been running for over 60 seconds" |
| Its console process killed by hand | read_line returned, `confirm()` gave "no", test reported ok after 96.04 s |
| Same test with stdin from a pipe (Bash tool) | ok in 14.36 s |

## Fix (crates/memb/src/models.rs)

- `models::run(root, args)` keeps the real question (stdin).
- `run_with(root, args, confirm)` takes the yes/no question as a function. The unit tests use a local `run` that answers "no" without touching stdin.
- New test `the_question_goes_through_the_given_function_and_yes_skips_it`: `remove` asks once through the given function, a "no" keeps the files, `--yes` never asks, a "yes" removes.
- `status --verify` hashed every installed file twice: once for the listing and again for the ready/not-ready verdict. It now hashes once and reuses the result. The test time alone went from 14.4 s to about 7 s.

`setup.rs` still calls `models::run(root, ["install"])` for the interactive first-run offer. That is by design and unchanged.

## Proof (after the fix)

| Command | Result |
|---|---|
| `cargo test -p memb --bin memb` | 77 passed (76 before + 1 new) |
| models tests in a new console window (stdin = console) | exited by itself, 9 passed, 6.92 s |
| `cargo test --workspace --no-fail-fast`, run 1 | exit 0, 363 s, 0 FAILED |
| run 2 | completed (exit 101 only from T063's two setup tests; the wall time spans a machine sleep overnight); no stall |
| run 3 | completed in 624 s (exit 101 only from T063's `four_parallel_first_runs…`); no stall |

All runs used `CARGO_TARGET_DIR=C:\tmp\hyg` with MEMB_* cleared, in worktree agent-af29257b2de1ee082. The full runs include the T068 test-only change to `node_rename.rs`.

No run stalled and no models test failed. The remaining failures in runs 2 and 3 are T063's (a busy store reported as a doctor FAIL). T063 is fixed in the next commit, and its proof includes clean full runs.
