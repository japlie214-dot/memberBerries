# T069: honest search replies (`partial`, `degraded[]`), version 0.27.0

## T1 checkpoint: where each flag is raised and the decisions

Every search reply (`search` tool, `memb search`) has `nodes`, `partial` and `degraded`, all always present. `partial` is true exactly when `degraded` is not empty. `degraded` holds fixed names in this order: `embed_offline`, `embed_pending`, `edges_capped`, `claims_capped`. The code is `memb_rag::Signals` (a thread-local replacing the T060 `FELL_BACK` cell), read by `memb_rag::search_report`; `memb::search_reply` builds the JSON.

| Flag | Raised in | Condition |
|---|---|---|
| `embed_offline` | `memb-rag` `lexical_fallback` | A chosen backend (Gemma dir, loopback port, service) gave no vector. Not raised when embeddings are switched off or no backend was chosen. The T060 `notice` sentence is added for this flag only. |
| `embed_pending` | `memb-rag` `search_with_index` | `hot_set_nowait_with` answered `Partial` with `embedded < total` (some nodes have no vector under the current text recipe). |
| `edges_capped` | `edges::select_report` (edge path), `Store::expand_one_hop_capped` (plain path) | A listed claim seed's parent fact, or (edge path) an edge neighbour of a candidate, did not get a slot in the listing. |
| `claims_capped` | same two functions | A fact seed has an active claim that is not listed (4 per fact, or the slots). |

Decisions:
- The per-hit `edges` list is never cut (a node declares at most 32, `MAX_EDGES`), so `edges_capped` means the listing, not that list.
- The review's `hot_index_partial` is folded into `embed_pending` (a partial vector set is a pending one).
- Only `embed_offline` keeps a human sentence. The others are explained in the `search` tool description, the server instructions and `wiki/Memory.md` ("What a search reply says about itself"); `wiki/Operations.md` points to it.
- `inspect` and the other tools carry no flags: they read one node and cut nothing.
- Reply-only change. No table, key or stored byte changed (`git diff` of `memb-store` adds `ExpandCaps` and `expand_one_hop_capped`, which only read). Older binaries are unaffected. `search`'s public `memb_rag::search`, `search_with_notice` and `Store::expand_one_hop` keep their signatures.
- Not touched: `evidence/t071-*` (T071's mockup file is untracked and untouched).

## Command to result

All runs: every `MEMB_*` variable cleared; tests use temp data folders (`MEMB_DATA_DIR`) and `MEMB_DAEMON_TASK_NAME=MemberBerriesDaemon-test-*`; the real daemon, task, `.memberBerries` and plugin binary were not touched. Test builds use `CARGO_TARGET_DIR=C:\tmp\t069\target`; the release build uses the real tree target.

| Command | Result |
|---|---|
| `cargo test -p memb-store -p memb-rag --lib --locked --offline` (first run) | memb-store 39 passed, 1 ignored (new `one_hop_expansion_reports_what_the_cut_left_out`) |
| `cargo test -p memb-rag --lib --locked --offline` (after the version bump) | 36 passed, 3 ignored (new `signal_tests`, 4 new `edges` tests) |
| `cargo test -p memb --test search_flags --locked --offline` | 6 passed: clean, `embed_offline`, `embed_pending` (CLI twice, then the MCP background build until it clears), `claims_capped` and `edges_capped` on the edge path and the edge-layers-off path (each with a fits-so-no-flag case), CLI envelope and tool description naming every flag |
| `cargo test --workspace --locked --offline --no-fail-fast -- --skip status_is_not_ready` | exit 0, every `test result` line `ok`, 0 failed (includes `errors` 13 passed: the T060 notice, no `note`, privacy scan tests; `search_flags` 6 passed; `hooks` 9; `node_rename` 2; `form_rename` 2) |
| `cargo test -p memb --bin memb --locked --offline -- status_is_not_ready` (alone, T072) | 1 passed in 15.4 s (did not stall here) |
| `cargo build --release --locked --offline` (real tree target) | exit 0, memb v0.27.0 |
| `python scripts/package.py` | exit 0: memb.plugin, memb-agy.zip, memb-codex.zip |
| `python scripts/smoke-packages.py` | exit 0, `PASS: all three packaged binaries shared memory from separate stdio processes`; hooks ok for all three; `agy plugin validate --strict: ok` |
| `python scripts/bump-version.py minor` | 0.26.0 to 0.27.0 (Cargo.toml, Cargo.lock, 4 host manifests, wiki/Install.md, wiki/Phase-Coverage.md header), CHANGELOG entry present |

Flaky T059/T063 tests: none failed in the runs above.

## Not verified
- The real EmbeddingGemma model and the shared embed service were not exercised for `embed_offline`/`embed_pending`; the stdio tests use the existing fake loopback server (as in T060) and a missing model folder.
- `embed_pending` after a backend-less first run of the MCP server (the build thread failing) is not tested separately.
- No search-compat rehearsal against a real 0.25.0/0.26.0 binary was run; "older binaries unaffected" rests on the diff touching no write path or table.

## Changed paths
CHANGELOG.md, Cargo.toml, Cargo.lock, packages/{agy/plugin.json, codex/.codex-plugin/plugin.json, cowork/.claude-plugin/plugin.json, desktop/manifest.json}, crates/memb-rag/src/{lib.rs, edges.rs}, crates/memb-store/src/lib.rs, crates/memb/src/main.rs, crates/memb/tests/search_flags.rs (new), wiki/{Memory.md, Operations.md, Install.md, Phase-Coverage.md}, evidence/t069-partial-degraded.md (new). Nothing committed or pushed.
