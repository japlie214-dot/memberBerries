# Changelog

One iteration is one version. Before a new package is built, the number goes up
(`python scripts/bump-version.py minor|patch`, which refuses to run until this file has an
entry for the new version). While the version is below 1.0.0: **minor** = an iteration that
adds or changes behaviour, **patch** = an iteration of fixes only. 1.0.0 is the release gate (T014). Commits that change only evidence or wiki text and ship in no package do not need their own number.

## 0.20.0 (2026-12-01)

- **Add (T055):** `memb doctor` has a `data dir location` warning (Windows). It appears when `MEMB_DATA_DIR` is not set, or when the folder in use is inside an app package (a path with `\Packages\...\LocalCache\`), and it prints the fix: one fixed folder outside AppData, set as a user environment variable, existing `memory.redb`, `config.toml` and models copied into it, then every host and the daemon restarted. Why: the Claude desktop app is a packaged app, and what it writes under `%LOCALAPPDATA%` is redirected into its package folder, so on one machine the app and the scheduled task, Codex or Antigravity can silently use two different stores (seen on 2026-12-01). The warning does not fail the check; it is a warning because the store itself works. `wiki/Install.md` has a new first section, "One data folder for every host".
- **Add (T055):** the `memb daemon` console prints a start line with the version, the data folder, curation and auto-apply on or off, the routine time and cooldown and the mirror folder, a one-line warning when the data folder may differ between hosts, and every later status line now starts with a UTC time. This makes a console left open usable as a log; it is not a heartbeat, so a quiet console between routines still prints nothing.
- **Version (T055):** minor, not patch: it adds a doctor check and daemon output, which the rule above counts as behaviour. The code only reads the environment and the path of the data folder; it never moves, copies or rewrites a store.
- **Not verified (T055):** the warning logic is tested on paths and on a doctor run with a made-up package folder, not inside the real Claude app; the daemon banner is tested as a function and by starting a daemon on a temporary data folder, not in the scheduled task; no host session has seen the new doctor output.

## 0.19.0 (2026-12-01)

- **Change (T054):** the middle note kind is now called `fact` instead of `knowledge` (topic, fact, claim). Compatibility rule: `fact` is the only name written (stored notes, tool results, mirror file names `fact-<id>.md` and their links, the viewer's counts, the curator prompt); the old name `knowledge` is still accepted when a stored note is read and when a tool is given `kind`, so a store written by an older build keeps opening, searching and curating without a rewrite (a note is stored as `fact` the next time it is written). Tested with a store whose fact was rewritten to the old name by hand; no real user store was opened. Old builds cannot read a note written with `fact`. A mirror folder made by an older build should be emptied before mirroring again, because the mirror refuses to overwrite files. Internal names that were not user-facing, such as the curator protocol action `KNOWLEDGE_UPSERT`, are unchanged.
- **Note (T054):** the counts in the list and snapshot tool output use the key `facts` instead of `knowledge`; a client that reads the old key must read the new one.
- **Fix (T054):** a rejected `remember`, `update` or `supersede` now says what is wrong for the validation cases that cannot echo what the caller sent: a missing or too-long title or desc, a fact or claim without 1 to 8 parents, parents of the wrong kind, a parent that does not exist or is not active, too many or duplicate parents, too-large properties, the note limit. Before, every one of these returned "local memory operation failed", which is what a Claude Code session saw when it saved a `knowledge` note without parents. Errors that can quote input (the properties JSON parser) and internal failures keep the generic message. The `remember` description and the `kind` schema now state the parent rules.
- **Not verified (T054):** no live host session has seen the new tool text yet, and the real data folder and the running daemon were not touched.

## 0.18.0 (2026-12-01)

- **Change (T053):** the `remember` tool description, the server instructions, the Cowork skill and `wiki/Memory.md` now say what not to save: raw dumps (logs, code, tables, traces), task progress and TODOs, things easy to search for, temporary paths and secrets; short durable facts and decisions only. `remember`, `supersede` and `update` add a `warnings` list to their result when a note body looks like a dump (six or more log, code, table or trace lines making up at least half the body), exceeds 1500 bytes, has three or more checklist or TODO lines, or mentions a temporary path. The warnings are heuristics from a first guess at the thresholds, not tuned on real notes, so they can be wrong in both directions. They never block: the note is stored exactly as given, and the credential check is unchanged. Idea source: a summary of how Hermes Agent steers what its memory tool saves, which was not checked against its source. Numbered 0.18.0 because the result of three tools gains a field, which the rule above counts as a behaviour change (the T053 brief said 0.17.6).
- **Test (T053):** unit tests in `memb-core` for the heuristics (normal notes, oversized, log, trace and table dumps, checklists, temporary paths), and a stdio test that checks the guidance in `tools/list`, no warnings on a normal note, a warning on a dump and on an oversized body with the body stored unchanged, a warning on an `update` with a dump body, and that a credential is still rejected.

## 0.17.5 (2026-12-01)

- **Fix (T035):** the `MemberBerriesDaemon` task failed at its first logon (2026-11-30 09:00, result 0x80070002, file not found) because it could not launch the `memb.exe` under `%LOCALAPPDATA%\memberBerries\bin` that it pointed at. Probes on 2026-12-01 show that file is invisible to Task Scheduler: the Claude desktop app is a packaged app and its writes under `%LOCALAPPDATA%` go to its package folder (a throwaway task running the same file from `C:\tmp` worked). `memb doctor` already warned about a missing program but nothing runs it at logon. New: `memb daemon install-exe` copies the running executable to `%USERPROFILE%\.memberBerries\bin\memb.exe` (`MEMB_BIN_DIR` overrides the folder; an older copy is moved aside first, so it also works while the daemon runs); `scripts/install-daemon-task.ps1` now defaults `-ExePath` to that copy and has `-Repoint`, which changes only the program of an existing task (trigger, settings and arguments are kept); the doctor warning now names both commands. A new opt-in test (`cargo test -p memb --test daemon_task -- --ignored`) registers a throwaway task, removes its program, re-points it and checks doctor each time; `MEMB_DAEMON_TASK_NAME` lets doctor look at a task other than the real one (test use). Not verified: a successful run at logon, and a long unattended run. Counted as a patch although it adds a command, because it repairs a shipped failure.

## 0.17.4 (2026-12-01)

- **Fix (T049):** the Codex package's MCP server did not start on Codex 0.156.0 on Windows: `codex app-server` reported `MCP startup failed: program not found` and the server's runtime status was `failed`, because the plugin's `.mcp.json` named a bare `memb.exe`. Codex does not substitute `${PLUGIN_ROOT}` in a plugin MCP entry (a probe saw the literal text in an argument and no plugin variable in the server's environment) and starts the server in the session's working directory, so a relative command failed too. Codex does resolve a relative `cwd` against the plugin root, so the entry is now `"command": "./server/memb.exe", "cwd": "."`. In the isolated test setup that form reached `connected` with 10 tools listed, and in a real model-driven session (gpt-6-luna) the model called the memb `search` tool and answered from its result; `${PLUGIN_ROOT}` forms, a bare name with `cwd` set, and `cmd /c` failed. The MCP server process does not inherit the app-server's environment, so a test needs `env` in the entry to use another data dir. Only the Codex package changes (the Cowork and Antigravity entries are not touched and were not tested here).
- **Note (T049):** the MCP server does not inherit `MEMB_DATA_DIR` from the Codex session; the live test set it through an `env` entry in the installed test copy only, which the shipped `.mcp.json` does not have. Without it the server uses the default data directory.
- **Test (T049):** `scripts/smoke-packages.py` now rejects a Codex hook command that starts with a quote (the T027 failure) and a Codex MCP entry that is not a `./server/memb.exe` relative command with `"cwd": "."`. Checked against the old forms: both fail it, the current package passes.

## 0.17.3 (2026-12-01)

- **Fix (T027):** the Codex package's hooks did not run on Codex 0.156.0 on Windows. Codex 0.156.0 runs a hook command in a way that breaks a command starting with a quoted path: the first live run (the first with a real Codex session) showed both hooks exiting with code 1 and nothing stored. The shipped command was `"${PLUGIN_ROOT}/server/memb.exe" hook ...`; it is now `${PLUGIN_ROOT}/server/memb.exe hook ...` without quotes. Verified live: one prompt and reply stores a scroll with both messages, the same run with `MEMB_NO_MEMORY=1` stores none. Known limit: an unquoted path cannot contain a space, so a CODEX_HOME under a folder with a space needs the PowerShell form in wiki/Hooks.md.

## 0.17.2 (2026-11-30)

- **Fix (T047):** two tests in `memb-rag` no longer fail now and then on a busy machine. The fake embedding server of `server_indexes_all_notes_and_invalidates_durable_cache` handled one connection at a time and panicked on any dropped or slow client (the real client gives up after 2 s), which would silently stop the vector build; it now serves each connection on its own thread and ignores a broken one. `a_search_never_waits_for_the_vector_index_and_the_background_build_completes_it` checked the build's in-progress flag an instant before the build thread cleared it (the finished set is saved first); it now waits for the build to end. No product code changed. The original failure was never reproduced (30 runs under 40 busy processes, 35 whole-suite runs under 16 busy processes, one failure in a neighbouring test), so the server-death cause is a hypothesis; the second test failed twice in 20 plain suite runs before the fix and 0 of 20 after. `evidence/t047-flaky-test.md`.

## 0.17.1 (2026-11-30)

- **Fix (T037):** the in-process embedding model no longer grows to about 700 MiB after a few long documents. ONNX Runtime's CPU memory arena grew to the largest input it had seen and never gave the memory back; it is now switched off (with the memory-pattern cache that only helps fixed shapes): 165 to 188 MiB after the same inputs, at the same speed within measurement noise (medians within 5% in an interleaved comparison). `MEMB_EMBED_CPU_ARENA=1` restores the old behaviour. Unloading the model returns nearly all of its memory (about 25 MiB remain); the earlier "692 MiB after trim" came from a benchmark whose own model instance was never unloaded by the trim, now fixed. `evidence/t037-embedding-memory.md`.
- **Proved (T040):** a prompt-submit hook never loads the model in its own process (the shared embedding service has done the work since 0.13.0): with the model installed a hook took 0.23 s with no service, 2.25 s while the service was loading (the 2 s deadline) and 0.37 to 0.39 s after, and always returned the lexical hit. New opt-in test `hook_latency.rs`. `evidence/t040-hook-latency.md`.

## 0.17.0 (2026-11-30)

- **Fix (T039):** hybrid search no longer ranks below vector search alone. Reciprocal rank fusion gave the top keyword hit as much weight as the top vector hit however weak it was, so on paraphrased questions hybrid fell far below vectors (measured on a 138-note graph corpus: recall@1 0.08 against 0.48; on the 30-note corpus 0.67 against 0.77). The two lists are now combined by score: a vector counts by how far its cosine is above the backend floor, a keyword hit by its score between 0 and 1 (times 0.6, and only from 0.5 up). Result with the local model: recall@1 0.80 (30 notes) and 0.48 (graph corpus), equal to or above vectors alone, and a question that quotes a note's rare words still finds it (recall@1 1.00 against 0.56 for vectors on the two-rare-words set).
- **Change (T039):** the lexical ranking scores how telling the shared words are instead of counting them: filler words ("what", "the", "how") are dropped, a word found in few notes counts for more than a common one, and the score is scaled by how much of the question the note contains (0 to 1, `Store::search_lexical_scored`). Search without an embedding backend uses it too: on the 30-note corpus recall@5 rose from 0.63 to 0.73 while recall@1 fell from 0.40 to 0.27.
- **Measured, off (T039):** passing a note's score to its graph neighbours (a claim's parent, a knowledge note's claims) lowered recall@1 (0.48 to 0.44 at the smallest weight) because it lifts the broad note above the claim that answers; `FusionParams.graph_weight` stays at 0.0. One-hop expansion still appends the neighbours after the top notes. `evidence/t039-hybrid-fusion.md`.
- **Fix:** the local retrieval bench (`embed_bench.rs`) never built the vector index after 0.14.0, so its "hybrid" row had been lexical-only; it now waits for the background build. New bench `fusion_bench.rs` with a second labelled corpus (`tests/data/retrieval_corpus_b.json`).

## 0.16.2 (2026-11-27)

- **Measured (T046):** the loopback llama-server now has a measured score floor instead of the unmeasured fallback. The sweep ran against a real llama-server with EmbeddingGemma 300M Q8_0: right notes score 0.21 to 0.66 (768 wide) and 0.31 to 0.69 (256 wide), the best off-topic match 0.17 and 0.30; the default stays 0.25, which keeps 29 and 30 of 30 right notes (hybrid recall@5 1.00 and 0.97). Only vectors of an unknown origin (library callers of `hybrid_search`) still use the unmeasured fallback. No change in behaviour. Tables: `evidence/t045-sweep-loopback.md`, `evidence/t045-sweep-loopback-256.md`, summary in `evidence/t045-score-floor-per-backend.md`.

## 0.16.1 (2026-11-27)

- **Fix (T045):** the vector score floor is now chosen per embedding backend. 0.15.0 and 0.16.0 applied the local model's floor of 0.60 to every backend, but Snowflake `AI_EMBED` scores much lower (measured: right notes 0.24 to 0.58, best off-topic match 0.26), so with Snowflake as the backend every vector hit was dropped and search silently fell back to lexical only (hybrid recall@5 0.63 against 1.00 at 0.25). Defaults now: 0.60 for the local EmbeddingGemma model (confirmed), 0.25 for Snowflake (measured), 0.25 for a backend that was not measured (the loopback llama-server). `retrieval.score_floor` is optional: unset, each search uses its backend's default; set (or `MEMB_RETRIEVAL_SCORE_FLOOR`), it applies to every backend as before. Library callers of `memb_rag::hybrid_search` who hand in their own vectors (backend unknown) move from 0.60 to the permissive 0.25. New bench `injection_floor_sweep_backend` runs the sweep for Snowflake or a loopback server; the existing sweep and the live Snowflake bench were adapted to the background index build. Evidence: `evidence/t045-score-floor-per-backend.md`.

## 0.16.0 (2026-11-27)

- **Change (T038):** `embeddings.threads` (1 to 64) sets the ONNX Runtime threads used for one embedding; `MEMB_EMBED_THREADS` still overrides it (the environment wins over the file). The default is half the physical cores, at least 2 and at most 8, replacing the fixed 2: 6 on a 12-core machine, 2 on a 4-core one. Measured short-query p50 on the 12-core test machine: 154 ms at 2 threads (quiet run), then 87, 97 and 94 ms at 6, 8 and 12 threads; those last three are within noise of each other, so the rule is a resource-based rule of thumb that the data supports, not a measured optimum. The 2- and 4-thread rows of the new sweep ran on a busy machine (see `evidence/t038-embedding-threads.md`).

## 0.15.1 (2026-11-27)

- **Fix (T029):** the knowledge-base version check on every search no longer opens the database (about 34-58 ms in a release build). A small `kb.version` file records the version together with the length and modified time of `memory.redb`; a reader trusts it only while those still match, otherwise it reads the database (about 24 ms) and rewrites the file, so a change made by another process, a writer that crashed before updating the file, or an older memb that never writes it is still seen on the next query. A check that hits takes about 1.5 ms. Residual: a non-publishing writer that commits at an identical file length inside the same file-timestamp tick as the last publish would go unnoticed (opening the database takes longer than a tick, see `evidence/t029-version-check.md`). Every database open now also rewrites the small file on close.

## 0.15.0 (2026-11-27)

- **Change (T032):** what a hook injects into a prompt is bounded: at most `retrieval.max_inject_tokens` (750 tokens, counted as 4 bytes each: 3000 bytes) of context, best match first; a note that does not fit is skipped and not marked as injected, so a later prompt can still bring it. Before, a hook could inject about 34 KB (8 notes of about 4 KB). New `[retrieval]` settings `max_inject_tokens`, `top_k` (5) and `score_floor`. **The vector score floor default is now 0.60 (was 0.25), chosen by measurement on the local EmbeddingGemma 2 q4 model only** (unrelated notes score about 0.6 there, so 0.25 filtered nothing; right notes scored 0.617 to 0.839). The floor applies to every embedding backend and Snowflake and loopback-server scores were not measured: if their right-note scores sit below 0.60 their vector hits are dropped and only lexical hits remain; set `retrieval.score_floor` to adjust. Evidence: `evidence/t032-injection-floor.md`.

## 0.14.0 (2026-11-27)

- **Change (T036):** a search never waits for the vector index. When the index is missing or out of date, a search answers at once from lexical search plus the vectors already saved (0.5 s for 100 notes with the real model, where building the index inside the search took 33 s), and the MCP server embeds the missing notes in a background thread, 16 at a time, saving each chunk so an interrupted build resumes without embedding finished notes again. Hooks and `memb search` never start a build. `memb doctor` has a new `vector index` line (up to date, unfinished with the number of saved vectors, or not built yet). Evidence: `evidence/t036-hot-set-background.md`.

## 0.13.3 (2026-11-27)

- **Test (T044):** the hook deadline is now proven against a real pipe service whose handler takes 3 s: a hook (kick mode) gives up at 2 s, the rest of that hook skips the service at once, and a search (wait mode) still gets the answer. The same build was timed live with the model unloaded after idle (kick-mode search 2.5 s, 2.5 s, then 0.7 s) and with `memb hook` against a freshly started service (2.5 s while the model loads, then 0.8 s). Corrects the T043 timings, which came from runs that never reached the service. No change in behaviour.

## 0.13.2 (2026-11-27)

- **Fix (T043):** a hook no longer waits for the embedding model to reload. When the shared service is running but has unloaded its model after 5 idle minutes, loading it takes longer than the 10 s hook timeout; hooks now give up after 2 s (and skip the service for the rest of that hook), answer lexically, and the model is warm for the next request. Searches from the MCP server and CLI still wait.

## 0.13.1 (2026-11-27)

- **Fix (T042):** the shared embedding service no longer keeps the caller waiting. It was started with the caller's inherited handles, so anything that captured memb's output (a host, a shell, a hook runner) saw no end-of-output until the service exited 15 minutes later. It is now started by `memb_win::spawn::spawn_detached`, which passes no handles at all.

## 0.13.0 (2026-11-26)

- **Shared embedding service (T042):** with a local model, every memb process (each host's MCP server, every hook) now asks one resident `memb embed-service` for vectors over a per-user named pipe (`\.\pipe\memb-embed-v1-<hash>`, current-user-only access list, remote clients refused, no TCP port). One model in memory instead of one per host; hooks no longer load it. The service starts on demand (hooks only start it for next time and answer lexically meanwhile), unloads the model after 5 idle minutes and exits after 15 (`MEMB_EMBED_SERVICE_IDLE_SECS`). `memb embed-service status|stop`; `MEMB_EMBED_SERVICE=0` keeps the model in-process.
- The host job object now allows breakaway so the service outlives the process that started it.

## 0.12.0 (2026-11-26)

- **Snowflake AI_EMBED backend:** `[embeddings.snowflake]` (account, user, warehouse, key file, optional role and model). memb signs in with an unencrypted PKCS#8 key (RS256 JWT, the key never leaves the file), calls the SQL API through Windows' curl.exe, embeds notes 16 per statement, handles partitioned results and tags vectors with the model and prompt policy. The default model `snowflake-arctic-embed-m-v1.5` gets the retrieval prefix on queries; `snowflake-arctic-embed-l-v2.0` gets none (measured). Used only when configured and when no local model is chosen or installed. `memb doctor` reports it and checks the key file without any request.
- `embed_note` gives every backend its own document format (used when linking chunks to notes).
- Live measurements on this project's synthetic corpus: `evidence/t031-snowflake-ai-embed.md`.
- Departure ledger: rows 18 (shared embedding service, T042, approved) and 19 (Snowflake) added.

## 0.11.0 (2026-11-26)

- `memb models disable` and `memb models enable`: stop or resume automatic use of an installed model without deleting it. `memb models install` re-enables; `remove` deletes. Status and doctor say when it is disabled.
- `memb doctor` now reports an installed model (it said lexical-only while one was installed, because it does not load the environment the way the server does).
- `MEMB_EMBED_THREADS` sets the ONNX Runtime threads per embedding (default 2).
- An opt-in benchmark (`crates/memb/tests/embed_bench.rs`) and the recorded 4-bit results on a 12-core, 16 GB, AVX2 machine (`evidence/t036-embeddinggemma-q4-benchmark.md`).

## 0.10.0 (2026-11-26)

- **Hardware-aware model build (Phase 2 tiers):** `memb models install` picks the EmbeddingGemma 2 build that fits the machine: 4-bit with 256-wide vectors on a weaker machine, 8-bit with 512-wide vectors with AVX2 or AVX-512, 8 physical cores and 16 GB. A machine below the floor (no AVX2 with FMA or AVX-512, or under 8 GB RAM) is told so; `--variant q4|int8` overrides. memb uses the installed build and its paired width automatically (a width you set in `embeddings.mrl_dim` wins). `memb models status` and `memb doctor` show the machine and the recommendation. The in-process loader accepts either build.
- **Curator prompt:** adds the Phase 3 rubric: defer what will not matter in two weeks, do not repeat numbers a claim already carries, prefer a claim over a longer description.

## 0.9.0 (2026-11-26)

- **EmbeddingGemma 2 install pipeline:** `memb models install | status [--verify] | remove`. One consent step, a pinned Hugging Face revision, size and SHA-256 verification, resume after interruption, files visible only once verified. When the model is installed and no other backend is chosen, memb uses it with no configuration. `embeddings.auto_download = true` lets the daily routine fetch it. `memb doctor` reports the model and points to the command.
- **Query budget is 512 tokens** (was 128) on the in-process path, and about 2,048 characters on the loopback path. The model contract changed, so vectors are re-embedded once.
- Departure ledger (T024) recorded in `wiki/Phase-Coverage.md`: all approved except the per-query version check, which becomes T029.

## 0.8.1 (2026-11-26)

- Retrieval: a note retracted after the hot set was built no longer takes one of the five search seeds (the vector candidates are checked against the live notes with point reads).
- Tests: the "no model identity" check now proves no connection is made to the embedding server, with a control that does connect.

## 0.8.0 (2026-11-26)

- **Retrieval caches:** the knowledge base has a version; the i8 hot working set is kept in memory and persisted with the version it was built at, so a search with an unchanged base reads and embeds nothing. Document vectors use a stable SHA-256 content key (model, truncation, title, description) instead of the note id plus a `DefaultHasher` fingerprint; unchanged notes are never embedded again and identical text shares a vector. Old cache tables are dropped.
- **One-hop expansion** uses an adjacency index and point reads (no load of all notes) and adds at most 4 claims per knowledge note.
- **Prompt formats:** the loopback server path now sends `task: search result | query: ...` and `title: ... | text: ...`; the in-process path puts the real title in the title slot. Vectors are re-embedded once after upgrading. Query truncation stays at 128 tokens (about 512 characters on the server path).
- The loopback server path without `MEMB_EMBED_MODEL_ID` is lexical only (it used to embed every note on every query).
- `search` no longer scans the notes just to validate the query.

## 0.7.1 (2026-11-26)

- Consolidation compares at most the newest 2000 knowledge and claim notes per run, so a large store cannot make the routine slow.

## 0.7.0 (2026-11-26)

- **Daily routine (Phase 4 maintenance):** thin scrolls (under 45 messages) idle for 14 days are pruned; near-duplicate knowledge or claim notes become reversible pending merge proposals (update the survivor, retract the duplicate; never applied by the daemon); `memory.redb` is compacted at the end of each run. `memb routine run-now` reports `pruned_scrolls`, `merges_proposed` and the database size before and after.
- **Mirror:** files now carry `source_chunks` in the frontmatter and `## Children` wiki-links next to `## Parents`.

## 0.6.0 (2026-11-26)

- **Diagnostics:** new `memb doctor`, `memb inspect session <id>`, `memb chunk read <chunk id>` (gated like the `scroll_chunk_read` tool), `memb routine run-now` (skips the schedule, not the lease) and `memb history` (the Phase 4 name for `memb revisions`, which still works). Output never contains note or chat text, except `chunk read`.

## 0.5.0 (2026-11-26)

- **Curation models:** the default headless model is Antigravity `agy` (gemini-4-hydrogen-medium, stream protocol, run with an empty home so none of your Antigravity plugins, MCP servers or rules load); Codex (gpt-6-luna, medium, isolated from your Codex plugins, skills, hooks, memories and AGENTS.md) is the fallback. New `curator.fallback_command`; `curator.cli_protocol` was removed again (an `agy` program is detected by name).
- **Quota handling:** a model whose usage quota is used up is not called again until the reset time it names (default wait 15 min, doubling to 6 h); the other model answers meanwhile. `memb curate --retry-now` forgets all waits.
- **Process control:** the model command starts suspended and joins a kill-on-close Job Object before it runs; the daemon and MCP server share a job-wide 2 GiB cap with kill-on-close; a memory governor drops the idle embedding model (300/600 s by hardware tier) and, from 1550 MiB, the model and the query cache; the daemon pauses background work at 1750 MiB.
- **Hooks:** slash commands never trigger retrieval; a note updated after it was injected is injected once more; Antigravity capture fixed for agy 1.5.15 (`transcript_full.jsonl`, wrapped user text) and verified in a live session; Claude Desktop capture verified live.
- **Auto-apply, curator links and packets, rollback** (opt-in) from 0.4.x work are unchanged in behaviour.
- Fixes: `explicit_signal: null` is read as "no"; the daemon starts even if the job limit cannot be applied.

## 0.4.0 (2026-11-25)

- Baseline of the package set (Cowork `.plugin`, Codex and Antigravity companions) with the MCP server, web inspector, opt-in capture hooks, daemon, `memb curate` and `memb proposals`.
