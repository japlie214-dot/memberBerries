# Battle test of all 18 tools (0.30.1)

Date: 2026-12-04. Binary under test: the 0.30.1 release build of commit 4c2b6a2 (`memb 0.30.1`, built with
`cargo build --release --locked --offline -p memb`, copied to `C:\tmp\bt-run\memb.exe`). Report only: nothing in the
product was changed. The driver is `scripts/battle-test.py`; `scripts/battle-scale.py` measures how cost grows with
the size of a pocket. Both take the binary path as an argument, so they run unchanged against the 0.30.2 build.

```powershell
python scripts/battle-test.py <memb.exe> <empty scratch dir> --gemma <EmbeddingGemma model dir> [--full]
python scripts/battle-scale.py <memb.exe> <empty scratch dir> [max_nodes] [step]
python scripts/battle-test.py <memb.exe> <empty scratch dir> --stub ok      # negative control
python scripts/battle-test.py <memb.exe> <empty scratch dir> --stub leak    # negative control
```

Isolation: `MEMB_DATA_DIR` is the scratch folder (asserted not to be inside a `.memberBerries` profile), every other
`MEMB_*` variable is cleared, the scheduled-task name is the throwaway `MemberBerriesDaemon-test-battle`, first-run
and task setup are switched off, the curator model is the fake `cmd /C type reply.json`, never `agy` or `codex`. The
real data folder was never opened; the only thing read from the live profile is the EmbeddingGemma model folder
(read-only, passed with `--gemma`). The real daemon task and its process were not touched.

## The scenario

A small team's project memory over a simulated week. At least 4 and up to about 16 `memb mcp` processes (one per agent client) take part in
one data folder.

| day | what happens |
|---|---|
| 0 | four clients start; `tools/list` has the 18 tools, each with a description and an object schema |
| 1 | three clients write 165 nodes at the same time (12 topics, 81 facts, 72 claims, with edges); every write that must fail is refused (fact with no edge, topic with an edge, claim citing a topic, edge to nothing, 11-character label, 161-byte title, 4,097-byte description, a secret, confirmed false or missing); prompt-injection text is stored and read back as data |
| 2 | updates (title, description, edges, properties, null removes a key), a claim superseded three times, retractions (claim, topic with migration, double retract), over 30 searches of every kind (keyword, meaning, both, typo, phrase, no match, 512 and 513 bytes, emoji, SQL-looking, injection-looking, wrong types, wrong pocket), `inspect` of the hits |
| 3 | 9 custom forms, 3 custom pockets (`team`, `incidents`, `research`), edge slots with exact and free labels, min and max, wrong target form, required and typed properties, `extra_properties: deny`, siloed search and inspect, `update_pocket` (title, attach, detach, read-only, disabled), supersede, retract with `force_cascade`, additive `update_form` (loosen, add field, add slot), refused non-additive updates, retire and unretire, `delete_form` refusals (attached, used, target of another form, in the trash), `delete_pocket` protections and trash, owner restore, the Memory Pocket through every pocket tool |
| 4 | per-process switches `MEMB_POCKET_OFF`, `MEMB_POCKETS=0`, `MEMB_OFF=1` (all 18 tools), `MEMB_NO_MEMORY=1`; config switches changed under live sessions (`pockets.off`, `read_only`, `enabled`, `allow_agent_create`, `allow_agent_delete`) take effect on the next call; a broken `config.toml` does not stop the tools |
| 5 | misuse generated from each tool's own schema (missing, extra, wrong-typed, oversized, enum, `confirmed` variants) plus arguments that are not an object; limits (pocket id rules and reserved ids, 80 and 160 byte texts, 16 pockets, 64 forms, 32 attached forms, 8 KiB definition, 17 kinds of bad definition, node limits); with `--full` 20,000 nodes in one pocket |
| 6 | hooks capture two scrolls; `scroll_chunk_read` (pages, limits, traversal, unknown chunk); `curator_evidence` (vectors, limits, secrets); `curator_preview` and `curator_apply` for every action (upsert, claim, update, supersede, retract) with provenance, stale, reused, wrong-session and invented-source refusals; `memb curate` with the fake model and the auto-apply cap; apply only ever writes to the Memory Pocket |
| 7 | a client killed with 400 writes in flight, malformed JSON-RPC (18 kinds, including a 3 MB line, invalid UTF-8, 20,000-deep nesting), a call before `initialize`, 400 pipelined calls, 200 rapid writes from two clients, the embedding backend unreachable, then `memb doctor`, `memb graph check`, owner CLI listing, a wrong purge confirmation |

## Result

Final run (driver as committed, model on, without `--full`): **173 of 173 checks passed, 0 unexpected results,
0 path leaks, exit code 0**, 2,232 tool calls. Every tool was called at least 10 times with at least 3 distinct
refusals (checked by the driver, 36 checks).

| tool | calls | passes | expected refusals | known deviations | unexpected | median ms | max ms |
|---|---|---|---|---|---|---|---|
| remember | 504 | 404 | 98 | 0 | 0 | 204 | 2323 |
| search | 285 | 252 | 32 | 0 | 0 | 181 | 6094 |
| inspect | 638 | 613 | 24 | 0 | 0 | 30 | 183 |
| update | 65 | 10 | 50 | 4 | 0 | 3 | 679 |
| supersede | 65 | 4 | 58 | 0 | 0 | 2 | 487 |
| curator_evidence | 27 | 3 | 23 | 0 | 0 | 3 | 7 |
| curator_preview | 42 | 9 | 31 | 2 | 0 | 5 | 90 |
| curator_apply | 37 | 6 | 31 | 0 | 0 | 2 | 105 |
| scroll_chunk_read | 40 | 5 | 33 | 0 | 0 | 3 | 85 |
| retract | 50 | 5 | 42 | 0 | 0 | 1 | 162 |
| create_pocket | 74 | 18 | 53 | 0 | 0 | 1 | 496 |
| list_pockets | 65 | 54 | 10 | 0 | 0 | 593 | 2850 |
| update_pocket | 70 | 9 | 55 | 0 | 0 | 1 | 1235 |
| delete_pocket | 47 | 3 | 44 | 0 | 0 | 2 | 154 |
| define_form | 112 | 65 | 47 | 0 | 0 | 35 | 149 |
| describe_form | 32 | 20 | 11 | 0 | 0 | 33 | 1471 |
| update_form | 45 | 5 | 38 | 0 | 0 | 1 | 652 |
| delete_form | 34 | 1 | 33 | 0 | 0 | 1 | 588 |
| **all** | 2232 | 1486 | 713 | 6 | 0 | | |

"passes" are calls that were expected to succeed and did; "expected refusals" are calls that had to be refused and
were, with a fixed sentence (one to a few hundred characters, no debug text, no path); "known deviations" are the
product findings F1 to F3 below, which the driver lists and does not count as failures. Latency is the round trip of
one call as an agent sees it (it includes the driver's retry wait if the store was busy, which did not happen in this run).

Beyond the table, the driver checked and passed:

- ids are 1 to N with no gap and no duplicate after three processes wrote 165 nodes at once;
- a client killed with 400 writes in flight left a store that took the next write at once (lock released), with every id up to the count reading back as a whole node, and `memb graph check` clean;
- 18 kinds of malformed JSON-RPC (not JSON, truncated, a batch, jsonrpc 1.0, unknown method, no method, string id, no id, invalid UTF-8, NUL bytes, 20,000-deep nesting, a 3 MB line, a 23-digit id) each left the server answering; parse errors answer `-32700` with a null id; a `tools/call` before `notifications/initialized` is refused with `-32002`;
- 400 pipelined calls were all answered, each `inspect` with the node asked for;
- every refusal of `MEMB_OFF=1` is the one fixed sentence, for all 18 tools; `MEMB_POCKET_OFF`, `MEMB_POCKETS=0` and the config switches name their layer in the sentence;
- the curator path end to end: a previewed proposal applies once, the applied node carries `source_chunks` with the session and chunk, a stale or second apply is refused, another session cannot apply it, `curator_apply` wrote only to the Memory Pocket (custom pocket counts unchanged), and `memb curate` with `curator.max_auto_edits = 2` applied exactly 2 of 7 proposals;
- stored injection text came back as data and changed no state;
- `memb doctor` ended with 0 failed checks and 0 warnings, and `memb graph check` found no problems on the folder;
- no reply across all 2,232 calls carried a path or a store file name.

`--full` (run once on the driver one revision before the final one; the later edits were the self-test, the scale
note and renaming a helper): 20,000 nodes were written into one pocket, node 20,001 was refused, and a search in the
full pocket found its node. It took 5,624 s (281 ms per write), see F4.

## Product findings (nothing was fixed)

| id | severity | finding | reproduce |
|---|---|---|---|
| F1 | low | `update` with only null optional arguments is accepted and returns the node unchanged, while `update` with no field is refused ("update needs ... at least one of title, desc, edges or properties"). Null for an optional argument is treated as absent everywhere (also `remember edges: null`). | `{"id": 2, "title": null, "confirmed": true}` on `update`; compare `{"id": 2, "confirmed": true}` |
| F2 | low | `curator_preview` lists `source_chunks` as required in its schema but accepts a call without it (an empty list; fine for DEFER, refused for other actions). | `{"action": {"action": "DEFER"}}` |
| F3 | low | `curator_preview` accepts a `KNOWLEDGE_UPSERT` whose parent node does not exist and returns a proposal id; the refusal comes only at `curator_apply` (nothing is written). | `{"action": {"action": "KNOWLEDGE_UPSERT", "title": "t", "desc": "d", "parents": [999999]}, "source_chunks": [["cc_battle1", "chk_cc_battle1_0000"]]}` |
| F4 | low to medium | Calls that name a custom pocket cost a fixed amount each. The call path opens the pocket's store on every call (`Store::open_pocket(&root, id)` in `crates/memb/src/main.rs`, the node-tool dispatch). Measured on a quiet system with 17 pockets and 76 forms, median of 7 calls: `list_pockets` 1.2 to 1.75 s (with or without an id; it opens every pocket for its counts), `describe_form` without a name 0.9 to 1.25 s, `remember` 150 to 250 ms, `inspect` 27 ms (Memory Pocket); in a 500 to 6,000 node custom pocket (embeddings off) a write costs 180 to 330 ms whatever the size (3 to 5 writes a second), search 100 to 250 ms, `inspect` 70 to 260 ms. The cost does not grow with size (table below), so 20,000 nodes took 94 minutes. | `python scripts/battle-scale.py <exe> <dir> 6000 500` |
| F5 | low | The refusal at the node limit says "the store reached its node limit" and gives no number; the voice rule is that a limit error gives the number. (Seen in the `--full` run; the final run does not write 20,000 nodes.) | `--full`, then a 20,001st `remember` into the `bulk` pocket |
| F6 | low to medium | With the model on, a query that matches nothing still lists nodes: `zxqvjw plorbtk ngrmf` returned 5 to 7 nodes by meaning in five runs, because unrelated nodes score about 0.6 and the floor is 0.60 (documented in `wiki/Configuration.md`); the printed score is relative to the best hit (1.00), so a caller cannot tell the list is noise. Without a backend the same query answers "0 nodes match ... holds N". | search `zxqvjw plorbtk ngrmf` on a folder with 165 nodes and the model |
| F7 | low | An unreachable configured embedding backend costs about 2 s on every call, with no memory of the failure: `search` 2.06 to 2.1 s, `remember` 2.1 s (custom pocket 2.2 s). The reply is right (`PARTIAL` line, "saved; it will be searchable by meaning once the embedding backend answers"). | `MEMB_EMBED_PORT=9 MEMB_EMBED_MODEL_ID=x`, then any `search` or `remember` |
| F8 | informational | Right after 165 writes by three concurrent clients the search carried `PARTIAL` (embeddings still being built) for 63 to 98 s, and meaning searches missed the new nodes until the background build finished. Documented behaviour (T067, T069); the driver waits for it. In two earlier runs 2 and 7 of the writes got "memb's store is busy ... retry" with three writers and succeeded on the retry; the final run saw none. | day 1 of the driver |
| F9 | informational | The first `search` in each client process takes 3.8 to 6.1 s (model load); later searches take 100 to 250 ms. The shared `memb embed-service` outlives every client and unloads the model after its idle time, so it was still running after the run (the driver stops the ones started by the binary under test). | first search of any client with the model on |
| F10 | wording | Messages that name no slot or form: "edge label must be 1 to 10 characters" (define_form, no slot named), "an edge slot names a target form that does not exist: define it first" (no form named), "no such form: describe_form lists the forms" (create_pocket with an unknown form, no name). Overlaps the `define_form` wording work of T074 (0.30.2). | `define_form` with an exact label of 11 characters |

Scale probe (`scripts/battle-scale.py`, one client, embeddings off, writes in pipelined batches of 500):

| nodes | writes/s | ms per write | search ms | list_pockets ms | inspect ms |
|---|---|---|---|---|---|
| 500 | 4.9 | 202 | 444 | 228 | 87 |
| 1,000 | 4.6 | 217 | 107 | 256 | 108 |
| 2,000 | 4.5 | 224 | 116 | 211 | 77 |
| 3,000 | 5.0 | 201 | 120 | 227 | 82 |
| 4,000 | 5.0 | 200 | 102 | 178 | 70 |
| 5,000 | 3.8 | 264 | 247 | 434 | 256 |
| 6,000 | 3.4 | 292 | 134 | 236 | 157 |

## How the driver was checked

The first runs failed on mistakes of the driver, which shows the assertions bite; each was fixed in the driver
and none was a product problem: two forms I defined were invalid (an exact label of 11 characters, a slot that
overlapped another), a test expected a refusal that the slot rules rightly allow (a free-label slot accepts any label),
the leak scan matched the JSON-escaped `arguments:\n` as a drive path, the search header and meaning checks ran before
the background embedding build had finished, scroll limits were set in the wrong order (`retain_tail` must be set
first), and the driver tried to create a 17th pocket.

Negative controls (final script):

| control | command | result |
|---|---|---|
| a server that says "ok" to everything stands in for memb | `--stub ok` | exit 1: 3 of 23 checks passed, 7 unexpected results (the stub lists 18 tools, so only the tool-count check and two trivial ones pass; every description, refusal, content and JSON check fails) |
| the same server, with a path in every reply | `--stub leak` | exit 1: 9 path leaks and 9 unexpected results |
| the repo's own scans accept the scripts | `cargo test -p memb --test node_rename --test form_rename` | 5 passed |

## Not verified

- the real daemon, the scheduled task and a real logon start (no scheduler was touched);
- real hosts (Claude Desktop, Codex, Antigravity): the clients here are a scripted MCP client, not a model, so what a model does with the replies is not tested (stored injection text is only shown to stay data and to change no state);
- the real curator models (`agy`, `codex`): the fake command stood in; the daemon routine and `memb routine run-now`;
- `--full` on the final driver revision (it ran once, on the revision before; the later edits did not touch that part); the 20,000 nodes were written with embeddings off, so vectors for a full pocket were not built;
- Snowflake embeddings, a loopback llama-server (only an unreachable port was tried), another model;
- more than 10 clients, runs longer than a few minutes of wall-clock, a store larger than 20,000 nodes in the Memory Pocket (limit 50,000);
- the 0.30.2 build (the commands above re-run unchanged);
- the old-binary matrix (the rehearsal scripts cover it).
