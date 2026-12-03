# T071: the v1 search reply (0.28.0)

Spec: `evidence/t071-search-reply-mockups.md` (Design C text outline; Design B as JSON). The user approved all four recommendations on 2026-12-02: outline as the body, edges (incoming included) on every direct hit, relative score on direct hits only, outright renames and no boilerplate.

## What was built

- `memb-rag`: `search_explained` returns the listing exactly as `search` does, plus a trace per candidate that matched on its own text (`keyword`, `meaning`, ranking score; with the edge boost the score includes what arrows passed on). Ranking and listing are untouched.
- `crates/memb/src/search_view.rs`: one data model (`View`) written two ways. `text()` is the outline; `json()` is grouped JSON with keys in a fixed order (`summary`, `pocket`, `partial`, `degraded`, `notices`, `hits`, `related`). Edges per direct hit: own edges in declared order, then edges into the node newest first, at most 4 and `(+N more)` / `edges_more`; peer title 60 characters; description excerpt 140 characters cut at a word boundary with `…`; score relative to the best direct hit, two decimals; `via` on related nodes; `PARTIAL ·` line per T069 flag with one fixed sentence each; empty result states the active count (or that `remember` writes the first node).
- `memb mcp`: the `search` tool returns the outline as the text block. `memb search <query>` prints the same text; `memb search --json <query>` (flag first or last) prints B.
- Renamed outright: `nodes` -> `hits` / `related`, `notice` -> `notices`. Search replies drop `created_at_ms`, `updated_at_ms`, `form_version`, `status`, empty `properties`, `supersedes`; `pocket` once. `inspect` is unchanged.
- Docs: `wiki/Memory.md` ("The search reply"), `wiki/Operations.md`, Phase-Coverage row 31, CHANGELOG 0.28.0, tool description and server instructions.
- Scripts that read `nodes` now read the outline or `--json` (`reply_body()` accepts both old JSON and the outline). All script subprocess calls now decode as UTF-8: the outline's arrows and `·` broke the Windows cp1252 default (found by `smoke-packages.py`).

## Real binary (release 0.28.0, throwaway data folder, embeddings off)

```text
2 nodes in pocket memory: 1 direct, 1 related.

DIRECT
#2 fact · Quokkas live on islands · keyword 1.00
   found on Rottnest
   → about #1 Marsupials

RELATED
#1 topic · Marsupials · ← about #2
```

`memb search --json rottnest` printed the same nodes as `hits` and `related` with `via`; `memb search zzqq` printed `0 nodes match in pocket memory. The pocket holds 2 active nodes.`

## Command to result

| Command | Result |
|---|---|
| `cargo test -p memb --bin memb search_view` (CARGO_TARGET_DIR=C:\tmp\t071, MEMB_* cleared) | 5 passed |
| `cargo test -p memb-rag --lib` | 36 passed, 3 ignored; `signal_tests` 3 passed (includes the trace test: same listing as `search`, no entry for a node reached only by an edge, stale trace not leaked) |
| `cargo test -p memb --test search_flags` | 8 passed (clean, `embed_offline`, `embed_pending` via `--json`, claims/edges caps on both paths, outline shape with arrows both ways and via, CLI/tool/`--json` agreement, empty pocket) |
| `cargo test -p memb --test errors --test stdio --test config --test background_build` | 13 + 12 + 7 + 2 passed (errors: 2 ignored, as before) |
| `cargo test --workspace --locked --offline --no-fail-fast -- --skip status_is_not_ready` | exit 0, 0 failed (log C:\tmp\t071\full.log) |
| `cargo test -p memb --bin memb status_is_not_ready` (alone) | 1 passed in 17 s |
| `cargo build --release --locked --offline` (real tree target) | exit 0, `memb --version` 0.28.0 |
| `python scripts/package.py` | exit 0 (memb.plugin, memb-agy.zip, memb-codex.zip) |
| `python scripts/smoke-packages.py` | PASS (after the UTF-8 fix); includes `agy plugin validate --strict: ok` |
| release binary: outline, `--json`, empty result (above) | as specified |

## Negative checks (in the tests above)

- No search reply contains `created_at_ms`, `updated_at_ms`, `form_version`, `status`, `properties`, `supersedes`, `"nodes"` or `"notice"` (unit test on the JSON; `search_flags` on the outline and `--json`).
- `PARTIAL ·` lines come only first, only with the four fixed sentences, in flag order; an unknown sentence or flag fails the helper.
- No reply carries the data folder path or `AppData` (`flags_of`, `degraded_of`).
- `embed_offline`: every direct hit is `keyword` (no `meaning` or `both`).

## Not verified

- `structuredContent`: no host session was available to see what Claude Code, Codex or Antigravity place in the model's context when a tool returns both a text block and structured content. Per the approved fallback the MCP reply carries the outline text only; B is available through `memb search --json`. Recorded in the wiki, CHANGELOG and Phase-Coverage row 31.
- `scripts/search-compat-rehearsal.py` (and the node/form/edge/migration rehearsals) were updated and parse, but were NOT re-run against a real 0.27.0 binary here: they need the repo embedding runtime and an older build. They are a pre-release gate to run once. Their search checks no longer compare list order between old and new programs (the reply groups direct hits by score); that order is covered by the unit tests and `memb-rag`'s listing-equals-`search` test.
- Real EmbeddingGemma `meaning`/`both` labels were not observed in a stdio test: the fake loopback embedder returns no vector hits above the floor, so `meaning`/`both` are covered by the unit tests on the trace and the view, not on the real model.
- Token counts in the mockup evidence remain estimates.
- The outline carries node text (titles, descriptions) by design; titles and descriptions containing lines that start with `#` or `→` could be misread by a naive parser: the doc says to use `--json` for programs.
- Not committed or pushed.
