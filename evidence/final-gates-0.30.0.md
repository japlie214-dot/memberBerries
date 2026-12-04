# Final gates for 0.30.0 (release candidate)

Run on build/memb at 66cfd22 (pushed), 2026-12-04, from the main checkout with no source edits. Build target `C:\tmp\fg`, the real `USERPROFILE` and `LOCALAPPDATA`, every `MEMB_*` variable cleared (the shell had `MEMB_DATA_DIR` and `MEMB_SCROLL_CAPTURE` set; each probe overrode or cleared them). Old programs are the debug builds under `C:\tmp\p7`. Daemon PID 13348 and the task `MemberBerriesDaemon` were not touched; the real data folder was never opened.

## Artifacts

| File | sha256 |
|---|---|
| `target\release\memb.exe` (built into `C:\tmp\fg\release\memb.exe`, `memb 0.30.0`) | `97bacfe3b51bb34fba43b3160b0803807004527e1b8bb66a12fbf090b6f05343` |
| `dist\memb.plugin` | `794c2af68894e416337a388324131fb7c8773d4da7e39ecd95fc280ac82bca1e` |
| `dist\memb-agy.zip` | `78dfb953ec1a870b11e9ed7061d09451c349608e33a7f26224bbf10c80b29186` |
| `dist\memb-codex.zip` | `c3e7747b8d7e42a18b2d013eb58c48c015fca481d40b0a22052f22faab3165bd` |

The `server/memb.exe` inside `memb.plugin` has the release program's hash. `scripts/package.py` ran offline; it refuses to package unless the four host manifests and the workspace agree, and `CHANGELOG.md` has a `## 0.30.0` entry. `dist` and `target\release\memb.exe` are ignored by git; `target\release\memb.exe` was replaced with this build to feed `package.py`.

## Command and result

| Gate | Command | Result |
|---|---|---|
| 1 | `cargo build --release --locked --offline` | PASS, 2m 12s |
| 1 | `python -I scripts/package.py` | PASS, versions agree on 0.30.0 |
| 2 | `scripts/pocket-compat-rehearsal.py` against 0.21.0, 0.22.0, 0.23.0, 0.24.0, 0.25.0, 0.29.0 | PASS, all six |
| 2 | `scripts/node-compat-rehearsal.py` (0.23.0) | PASS |
| 2 | `scripts/form-compat-rehearsal.py` (0.22.0, then 0.21.0) | PASS, PASS |
| 2 | `scripts/edge-compat-rehearsal.py` (0.24.0; its last step runs `memb graph check` on a temp store) | PASS, no problems found |
| 2 | `REHEARSAL_HOLD_SECONDS=90 scripts/search-compat-rehearsal.py` (0.25.0, real EmbeddingGemma from `dist\embedding-runtime`) | PASS |
| 2 | `scripts/migration-rehearsal.py` (0.3.0) | prints rather than asserts; ends `REHEARSAL DONE` with the known result that the new program refuses a store the 0.3.0 program wrote to after migration (same as in P7, also with 0.29.0 as the new program) |
| 2 | `scripts/smoke-packages.py` | PASS, three packaged binaries, exact 18-tool list, `agy plugin validate --strict` ok |
| 2 | `scripts/pockets-acceptance.py` on the release binary | 84 of 84 |
| 3 | `cargo test --workspace --locked --offline --no-fail-fast` | exit 0: 491 passed, 0 failed, 33 ignored, 48 programs. **No flaky test**, so nothing was re-run |
| 3 | `cargo clippy --workspace --all-targets --locked -- -D warnings` (the CI command) | **FAIL**, exit 101, see Findings |
| 3 | `cargo fmt --all -- --check` (the CI command) | **FAIL**, see Findings |
| 4 | clean-profile first run, `C:\tmp\fg\firstrun.py` | 22 of 22, below |
| 5 | release hygiene greps | below |

### Clean-profile first run (temp `USERPROFILE`, packaged exe)

Throwaway task `MemberBerriesDaemon-fg1`, `MEMB_FAKE_USER_ENV`, `MEMB_NO_TASK_START=1`, `MEMB_EMBED_SERVICE=0`.

| Step | Result |
|---|---|
| exe from `memb.plugin` equals the release build | hash above |
| `memb --version` | `memb 0.30.0` |
| `memb doctor` on an empty profile | exit 0, first run created `<temp profile>\.memberBerries\data`; no line names the real profile |
| `memb setup status`, `memb setup task --no-start` | exit 0; the throwaway task is registered (`schtasks` exit 0) |
| MCP stdio session | 18 tools; `remember` (topic in the Memory Pocket), `search` finds it, `list_pockets` answers; stderr empty |
| `memb uninstall` (plan) | lists only the temp `.memberBerries` folder, removes nothing |
| `memb uninstall --yes` (typed `DELETE`) | exit 0; no file of memb left in the temp profile; the throwaway task is gone |
| real profile | file names under `~\.memberBerries` before and after: 0 added, 0 removed (names and sizes only, no contents read); real `MemberBerriesDaemon` still registered; PID 13348 alive; real user variables `MEMB_SCROLL_CAPTURE` and `MEMB_DATA_DIR` unchanged |

Negative controls:
- The pocket rehearsal with the new program standing in as the "older" one fails with "the store changed under a refused config" (exit 1).
- In the first attempt the harness used a task name `MembFgProbe1`; memb refused it ("the task name must be exactly MemberBerriesDaemon, or MemberBerriesDaemon- followed by ..."), so the guard that stops memb registering or removing any other task works. The same attempt also showed `--data-dir-too` refused when no outside folder exists.

### Release hygiene

| Check | Result |
|---|---|
| Version | `Cargo.toml`, the four manifests and `wiki/Phase-Coverage.md` say 0.30.0; `CHANGELOG.md` has `## 0.30.0 (2026-12-04)` |
| Tool count | `smoke-packages.py` and `wiki/Install.md` say eighteen (ten node and curation tools plus eight pocket and form tools); the CHANGELOG says 18; README names no count |
| Phase-Coverage | 53 numbered rows, the last is 36; the only open-looking rows are 3 (partial, approved) and 22 (`claude -p` backend, T026, approved) |
| TODO, FIXME, XXX, HACK added since ad80a87 | none as markers: three hits are a test fixture string (`crates/memb-forms/tests/differential.rs`) and the words "TODOs" in the instruction text of the `remember` tool and the plugin skill |
| Stray files | none: `git status` is clean, no `crates/memb/Microsoft`, no tracked `.log`, `.bak`, `.tmp` |
| `.gitignore` | ignores `target/`, `dist/`, `.claude/`, `board/`, `*.redb`, `*.gguf`, `/memd-phase*-windows/`, `/phase_*.md`, `.env*`, `__pycache__/` |

## Findings

1. **CI lint steps fail at this commit, as they did before this release train.** `.github/workflows/windows.yml` runs `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets --locked -- -D warnings`, with `rustc 1.98.1` here.
   - **fmt:** 1609 diff hunks at ad80a87 (0.29.0) and 2240 now. The project has never been rustfmt-clean (no `rustfmt.toml`; for example `memb-curator` and `memb-embed` differ too).
   - **clippy:** `-D warnings` stops at `crates/memb-win` (5 errors in the library, 6 with tests: `unneeded return`, `repeat().take()`, `manual Range::contains`), a crate this train did not touch (last change 50e3b16). A run without `-D warnings` finishes with 47 warnings in `memb` (19), `memb-rag` (8), `memb-curator` (8), `memb-win` (6), `memb-store` (4) and `memb-embed` (2), most of them new lints of the newer rustc.
   - Nothing was changed. Whether to fix these before 1.0.0, or relax the CI step, is a decision for the release owner.
2. **`memb uninstall --also-env` cannot be probed safely with a release binary.** The fake user-environment seam (`MEMB_FAKE_USER_ENV`) exists only in debug builds, so a release `--also-env` run would remove the real `MEMB_SCROLL_CAPTURE` from the real user environment. The gate did not use it. It is covered by the debug-build tests in `crates/memb/tests/setup.rs` and by the P5 evidence.
3. **Stale wording, not changed:** `wiki/Hooks.md` line 65 says agy and Codex "list 10 tools" (those are the T013 live host checks, which ran on a ten-tool build), and `wiki/Install.md` line 48 opens with "v0.29.0 (tool list updated ...)". Both describe what was true when the host checks and that smoke change were made.

## Not verified

- Host checks on the final 0.30.0 packages (Claude Desktop and Cowork, Codex, Antigravity). The Hooks and T013 evidence is from earlier builds.
- The real daemon: PID 13348 runs 0.21.0; no restart onto 0.30.0 was done, and its 48 h gate (2026-12-03 14:44) was not part of this run.
- `memb graph check` on the real store (agents never open it); it ran only on the temp store of the edge rehearsal.
- Real Task Scheduler logon start of the final build; the first run registered and removed only a throwaway task.
- Builds 0.26.0 to 0.28.0 (0.29.0 stands in).
- The old programs are debug builds.
- `uninstall --also-env` on a release binary (finding 2).
- The `crates/memb` ignored tests that register scheduled tasks (not run).
