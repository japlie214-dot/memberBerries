# T047: flaky `server_indexes_all_notes_and_invalidates_durable_cache` (2026-11-30, memb 0.17.2)

## T1 checkpoint

Claim: the test passes reliably, 20 of 20 runs of `cargo test -p memb-rag --locked --offline` and 5 of 5 of
`cargo test --workspace --locked --offline`, and the cause is stated.

## Reproduction (not achieved for the named test)

- Test binary alone, no load: 20 of 20 pass. Under 40 busy processes: 30 of 30 pass.
- Whole `memb-rag` lib suite under 16 busy processes: 14 of 15 pass (the failure was
  `a_slow_service_makes_a_hook_give_up_...`, line 999, a neighbour, not reproduced in 25 isolated runs under load),
  then 20 of 20 pass.
- So the failure of the named test was never seen again. The cause below is a hypothesis from reading the code.

## Cause (hypothesis) and fix

The fake server was one thread, one connection at a time, with `unwrap` on every read and write. `memb_embed::local_embedding`
gives up after 2 s; on a loaded machine a dropped connection made the server thread panic, the background build
(`let _ = hot_set_batch(..)`) then failed silently, the target note had no vector and the search returned nothing.
Fix: one handler thread per connection, errors end only that connection (test code only).

## Second flaky test found by the proof runs

`a_search_never_waits_for_the_vector_index_and_the_background_build_completes_it` failed in 2 of 20 plain suite runs
(runs 8 and 20, line 1099 `assert!(!build_in_progress(..))`): the build saves the finished set before its thread clears the
in-progress flag, so a search can see `Complete` an instant earlier. Fix: `wait_for_builds()` before the assert.

## Proof after the fixes

| command | runs | result |
|---|---|---|
| `cargo test -p memb-rag --locked --offline` | 20 | 20 pass, 0 fail |
| `cargo test --workspace --locked --offline` | 5 | 5 pass, 0 fail |
