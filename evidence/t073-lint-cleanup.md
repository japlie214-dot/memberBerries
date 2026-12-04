# T073: rustfmt and clippy clean under the CI commands (0.30.1)

Ticket: memberberries/release/T073. Base: build/memb at 43b6982 (0.30.0). Result: version 0.30.1, 84 files changed (74 Rust sources and tests, 10 version, changelog and wiki files). Nothing committed or pushed before kb-qa.

The CI steps (`.github/workflows/windows.yml`):

```
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
```

All commands ran with a separate `CARGO_TARGET_DIR` (`C:\tmp\lint`), the real `USERPROFILE` and `LOCALAPPDATA`, and `MEMB_DATA_DIR` and `MEMB_SCROLL_CAPTURE` removed from the environment. No probe touched the real data folder, the daemon (PID 13348) or the task `MemberBerriesDaemon`.

## Command to result

| Command | Result |
|---|---|
| `cargo fmt --all -- --check` before | 2240 diff hunks (exit 1) |
| `cargo fmt --all`, then `-- --check` | exit 0 |
| `cargo clippy ... --all-targets --locked` before (no `-D`) | 47 warnings in six crates |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` after | exit 0 |
| `cargo test --workspace --locked --offline --no-fail-fast`, first run after the lint fixes | 490 passed, 1 FAILED, 33 ignored: `memb-curator` `approved_action_stamps_provenance_and_validates_parents` (see below) |
| the same after fixing that test | **491 passed, 0 failed, 33 ignored** (same counts as 0.30.0) |
| `cargo build --release --locked --offline -p memb`, `memb --version` | `memb 0.30.1` |
| `python scripts/pocket-compat-rehearsal.py` (new release exe; real 0.21.0, 0.22.0, 0.23.0, 0.29.0 programs from `C:\tmp\p7`) | PASS, all four rows as before |
| `python scripts/node-compat-rehearsal.py` (real 0.23.0) | PASS |
| `python scripts/package.py`, `python scripts/smoke-packages.py` | PASS (three packaged binaries share memory; `agy plugin validate --strict` ok; hooks ok) |
| negative control (copy of the tree with `pub fn   negative_control( v:&Vec<u8> )->bool{ v.len()==0 }` appended to `memb-core`) | `cargo fmt --all -- --check` exit 1; clippy `-D warnings` exit 101 (`ptr_arg`, `len_zero`); the repo itself does not contain the line |

## A clippy autofix that changed behaviour, caught by the tests

`cargo clippy --fix` rewrote `.find(|n| n["id"] == id.to_string())` (`cmp_owned`) in a `memb-curator` test to `.find(|n| n["id"] == id)`. The graph JSON carries the id as a string, so the new comparison matched nothing and the test failed at `lib.rs:446`. It is now `.find(|n| n["id"].as_str() == Some(format!("{id}").as_str()))`, which compares the same values as before and passes clippy. The lesson is in the process: machine-applied fixes were reviewed one by one against the diff below and the full workspace run decided the rest.

## Every non-formatting change (diff against the formatted tree before the lint fixes)

| File | Change | Why it does not change behaviour |
|---|---|---|
| `memb/src/curate.rs` | `&[plan.hash.clone()]` becomes `std::slice::from_ref(&plan.hash)`; test `.get("merged_from").is_none()` becomes `!...contains_key("merged_from")` | same slice, same lookup |
| `memb/src/diag.rs` | `is_busy(&e)` becomes `is_busy(e)` | `e` was already a reference |
| `memb/src/errlog.rs` | `rotated >= CAP && rotated < CAP + 1_000` becomes `(CAP..CAP + 1_000).contains(&rotated)` | same range |
| `memb/src/main.rs` | `Session::Waiting(Waiting)` becomes `Session::Waiting(Box<Waiting>)` (variant size) | same fields, same dispatch |
| `memb/src/setup.rs`, `memb-win/src/lib.rs` | `return x;` at the end of a block becomes `x` | same value |
| `memb/src/web.rs` | `Err(err) => return Err(err.into())` becomes `Err(err)` | the conversion was identity |
| `memb/tests/config.rs` | `assert_eq!(x, true)` becomes `assert!(x)` | same check |
| `memb/tests/edge_bench.rs` | two `Some(Prop{..}).filter(\|_\| cond)` become `cond.then(\|\| Prop{..})`; one `0..6` indexed add becomes a `zip`; one `compose(&[x.clone()])` becomes `from_ref`; two `#[allow(clippy::needless_range_loop)]` with comments (the index also names parallel arrays) | same values |
| `memb/tests/errors.rs` | four lock-file `OpenOptions` get `.truncate(false)` | what the default already did |
| `memb/tests/fusion_bench.rs` | a local type alias `Style<'a>` for a boxed closure | type only |
| `memb-curator/src/backend.rs`, `consolidate.rs` | `vec![..]` becomes an array in tests | same contents |
| `memb-curator/src/lib.rs` | a `match` arm with an inner `if` becomes a guarded arm (the fall-through is the empty `_ => {}`); `build_evidence_packets(&[c.clone()], ..)` becomes `from_ref`; the test id comparison (see above) | same outcomes |
| `memb-curator/src/links.rs` | two doc lines get a `>` quote marker | documentation only |
| `memb-curator/src/quota.rs` | `split(\|c\| c == ' ' \|\| c == ',')` becomes `split([' ', ','])` | same split |
| `memb-embed/src/lib.rs` | indexed loop becomes `iter().enumerate().take(queries)` (test) | same elements |
| `memb-embed/src/snowflake.rs` | stays `t.len() % 4 != 0` with `#[allow(clippy::manual_is_multiple_of)]` and a comment: `is_multiple_of` needs a newer Rust than the project's 1.89 minimum | none |
| `memb-rag/src/edges.rs` | boolean `match` becomes `!matches!(..)` | same result |
| `memb-rag/src/lib.rs` | two collapsed `if`s (same short-circuit, `?` still evaluated last); two public type aliases `NodeVectors`, `DocEmbedder`; a test constant assertion becomes `const { assert!(..) }`; one `assert_eq!(x, true)` becomes `assert!(x)`; one `#[allow(clippy::needless_range_loop)]` with a comment | same checks and types |
| `memb-store/src/lib.rs` | the lock file gets `.truncate(false)`; `contains_key` then `insert` becomes `Entry::Vacant`; `map_or(true, ..)` becomes `is_none_or(..)`; `.err().expect(..)` becomes `.expect_err(..)` (test) | same effect |
| `memb-win/src/lib.rs`, `spawn.rs` | `(1..4096).contains(&used)` in a test; `repeat(BS).take(n)` becomes `repeat_n(BS, n)` | same values |

Everything else in the 74 source files is whitespace and line wrapping from `cargo fmt --all`.

## Wording and version

- `wiki/Hooks.md`: the two places that said the server lists "10 tools" now say the host checks ran on a ten-tool build and the list is 18 now.
- `wiki/Install.md`: the smoke-test sentence starts "Since v0.30.0" instead of "v0.29.0".
- `CHANGELOG.md`: a 0.30.1 entry. `python scripts/bump-version.py patch`: 0.30.0 to 0.30.1 in `Cargo.toml`, `Cargo.lock`, the four host manifests and the wiki's version sentence.

## Found while packaging

`scripts/package.py` packed `target/release/memb.exe` without checking that it matched the manifests (it now does; see "Complete verification run"). The first packaging run here packed a 0.30.0 program left there by the final-gates run. I copied the 0.30.1 release build to `target/release/memb.exe` (ignored by git), repackaged and re-ran the smoke test. If the packages are built again, build the release binary first.

Artifact hashes (sha256), 0.30.1:

- `target/release/memb.exe` 89d68d1da4e0f0f19e83c47d115ee2b7afe6a06ba50bd048e3499a316c6a6276
- `dist/memb.plugin` 0dc73937cb7af94d0ad5255f420297c2bef16ab80ce06517a2d7b1f14c044c46
- `dist/memb-agy.zip` 34447c9b2752ce70e5cc3914a1f7c80038d1a65b0e25f164b5f72ae3e0ee56a7
- `dist/memb-codex.zip` baf26fd02d01337938e2d96b133a709933ec014940cd038a55686ee7de265b1e

## Not verified

- Host checks on the packages, the daemon restart onto this build, and a real logon start.
- The search, edge and form rehearsals were not re-run for this change (only pocket and node), since no persisted format, reply or tool changed; the 491 tests and the two rehearsals passed.
- The old programs are the debug builds from `C:\tmp\p7`; builds 0.26.0 to 0.28.0 are represented by 0.29.0.

## Complete verification run

Added after kb-qa rejected the first submission (Case C092) for an unfinished verification, not for a defect. Every command below ran to completion on the uncommitted 0.30.1 tree (HEAD 43b6982 plus the work), with `MEMB_*` cleared, temp profiles only, nothing touching the real data folder, the daemon or its task. Logs are in `C:\tmp\lint2-logs\`.

| Command | Result | Log |
|---|---|---|
| `cargo test --workspace --locked --offline --no-fail-fast` (target `C:\tmp\lint2`) | exit 0; 491 passed, 0 failed, 33 ignored; no flaky test | `workspace-test.log`, `workspace-test.exit` |
| `cargo test -p memb --test node_rename --test form_rename` (after the package.py edit) | exit 0; 2 and 3 passed | `scans.log` |
| `cargo fmt --all -- --check` | exit 0 | `fmt.log`, `fmt.exit` |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | exit 0 | `clippy.log`, `clippy.exit` |
| Negative control, copy of the tree in `C:\tmp\lint2-neg`: one misformatted line appended to `memb-core/src/lib.rs`, `cargo fmt --all -- --check` | exit 1 (as required); restored copy exits 0 | `neg-fmt.log`, `neg-fmt.exit` |
| Negative control, same copy: one `&Vec<u8>` parameter (clippy `ptr_arg`), `cargo fmt --check` still 0, `cargo clippy -p memb-core --locked --offline -- -D warnings` | exit 101 (as required); restored copy exits 0 | `neg-clippy.log`, `neg-clippy.exit` |
| `cargo build --release --locked --offline` (target `C:\tmp\lint2r`) then `memb.exe --version` | exit 0; `memb 0.30.1` | `release-build.log`, `release-build.exit` |
| `python scripts/package.py` with that program copied to `target\release\memb.exe` | exit 0; three packages | `package.log`, `package.exit` |
| `scripts/pocket-compat-rehearsal.py` with the 0.30.1 program against real 0.21.0, 0.22.0, 0.23.0, 0.24.0, 0.25.0 and 0.29.0 programs | exit 0, PASS | `pocket.log` |
| `scripts/node-compat-rehearsal.py` (0.23.0) | exit 0, PASS | `node.log` |
| `scripts/form-compat-rehearsal.py` (0.22.0 and 0.21.0) | exit 0, PASS twice | `form22.log`, `form21.log` |
| `scripts/edge-compat-rehearsal.py` (0.24.0) | exit 0, PASS | `edge.log` |
| `scripts/smoke-packages.py` on the new `dist` packages | exit 0, PASS; `agy plugin validate --strict: ok`; 18 tools | `smoke.log`, `smoke.exit` |
| `package.py` stale-binary check (below), a 0.30.0 program offered for 0.30.1 | refused with a one-line reason | `package-check.log` |

The rehearsals' exit codes are also in `rehearsals.exit`. The old programs are the debug builds from `C:\tmp\p7`; builds 0.26.0 to 0.28.0 are represented by 0.29.0. The search rehearsal was not re-run: no persisted format, reply or tool changed in this ticket.

### `scripts/package.py` refuses a stale program

The trap found in this ticket (the first packaging run packed a 0.30.0 program under 0.30.1) is closed. `check_binary(version)` runs `target\release\memb.exe --version` and raises unless it prints `memb <workspace version>`; `main` calls it right after `check_versions()`. Negative control: `check_binary("0.30.1", C:\tmp\gc\memb.exe)` (a real 0.30.0 program) raised `reports 'memb 0.30.0', expected 'memb 0.30.1': rebuild with cargo build --release --locked`; the 0.30.1 build passes it, and `package.py` ran to the end. The CHANGELOG 0.30.1 entry mentions it.

### Hashes of this run (sha256; they supersede the ones above)

A different target folder gives a different binary, so these belong to the build in `C:\tmp\lint2r`:

- `target/release/memb.exe` 067bc501c5d91636ef34540d2ece5f700801b504092db471b8e24c834c3d50d3
- `dist/memb.plugin` 1eca264e2c05398830de9624d73b8191c8b1cb20344ad18e1eaf27a5643000bb
- `dist/memb-agy.zip` 8ebadbff99c87e3977dd4f3e8bb3b9119d26d4fb01a48c01d34ec6c8de9938d0
- `dist/memb-codex.zip` cfa41efcbb4fee07061cfe1e57d428c3a63263ff50cffc37ea4622f8334118e3

Still not verified: host checks on the packages, the daemon restart onto this build, a real logon start.
