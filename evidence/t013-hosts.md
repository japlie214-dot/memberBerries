# T013: real-host hook smoke (in progress), 2026-11-26

## Antigravity (agy 1.5.15): VERIFIED live

Method: isolated home (`USERPROFILE`/`HOME` = `C:\tmp\t013\agy\home`, so the user's own Antigravity
config is untouched), `agy plugin install` of the unzipped `memb-agy.zip`, isolated data dir
(`MEMB_DATA_DIR`), `MEMB_SCROLL_CAPTURE=1`, synthetic prompt through `agy -p`.

Real findings (assumptions that failed on the first live run, both fixed in `crates/memb/src/main.rs`):

1. `Stop` hook ran (`command_hook_executor`: "memb: hook skipped; invalid input ..."): the hook found
   no transcript. agy 1.5.15 writes `.../brain/<id>/.system_generated/logs/transcript_full.jsonl`, not
   `transcript.jsonl`. Both names are now accepted (any other name is still refused; test added).
2. The user record is wrapped: `<USER_REQUEST>\n<text>\n</USER_REQUEST>\n<ADDITIONAL_METADATA>...`. memb now
   stores only the text between the tags.

Real `Stop` payload (keys): artifactDirectoryPath, continuationActive, conversationId, cwd, error,
executionNum, fullyIdle, hookEventName ("Stop"), lastUserInput, modelName, terminationReason
("NO_TOOL_CALL"), transcriptPath, workspacePaths. The hook ran with `server\memb.exe` resolved from the
plugin directory (R4 for agy: confirmed; `hooks.json` uses a relative path and no `${PLUGIN_ROOT}`).

After the fix (release build, repackaged, plugin reinstalled in the isolated home):

| Run | Result read back from the data dir |
|---|---|
| `MEMB_SCROLL_CAPTURE=1`, prompt "Reply with exactly the single word: KIWI" | scroll `agy_<conversationId>` with 2 messages: User "Reply with exactly the single word: KIWI", Assistant "KIWI" |
| same plus `MEMB_NO_MEMORY=1`, prompt "... PLUM" | no scroll (0 messages) |

Read back with `crates/memb/tests/hooks.rs::t013_read_scroll` (ignored helper test).

## Codex: not run yet

Codex's usage quota is used up until 2026-11-28 21:23 local (see T025 transcript). A prompt would still reach the
`UserPromptSubmit` hook, but the `Stop` hook needs a finished model reply. Also needs `/hooks` trust.

## Claude Desktop (Code tab, installed plugin 0.5.0): VERIFIED live

Method: the user installed `memb.plugin` (0.4.0 build with hooks, later reinstalled as 0.5.0) in Claude Desktop. This
project's local settings got a temporary `env` block (`MEMB_SCROLL_CAPTURE=1`, `MEMB_DATA_DIR=C:\tmp\t013\cc\data`;
the original file was backed up and restored afterwards, the temporary data directory was deleted). The hooks that ran
are the plugin's own `hooks/hooks.json` (`${CLAUDE_PLUGIN_ROOT}/server/memb.exe` with `args`), so the
plugin-root substitution and the direct (no shell) command are confirmed for Claude Desktop.

| Run | Result read back from the data dir (session `cc_<session id>`) |
|---|---|
| capture on | 2 messages: Assistant (the previous reply, from `Stop`) and User (the next prompt, from `UserPromptSubmit`), text exact |
| then `MEMB_NO_MEMORY=1` added to the same env block; one more reply and one more prompt | still 2 messages: nothing new stored |

## Codex: NOT run (own ticket)

Codex's usage quota is used up until 2026-11-28 21:23 local (see the T025 transcript), so a model-driven session is
impossible now; a live Codex check also needs the user to trust the hooks in `/hooks`. Moved to its own ticket (T027).

## Codex CLI 0.156.0 (T027, 2026-12-01): VERIFIED live, one wrong assumption fixed in 0.17.3

Method: isolated `CODEX_HOME=C:\tmp\t027\home` (auth copied, never printed), local marketplace `membtest` holding the unzipped
`memb-codex.zip`, `codex plugin add memb@membtest`, isolated `MEMB_DATA_DIR`, `MEMB_SCROLL_CAPTURE=1`, model gpt-6-luna, synthetic
prompts. Hooks trusted the way `/hooks` does it: the app-server `hooks/list` call gives each hook's `currentHash`, written to
`hooks.state."<key>".trusted_hash` through `config/batchWrite`. Hook results read from `hook/completed` notifications of a
`turn/start` over `codex app-server`. Scrolls read back with `t013_read_scroll`.

| Step | Result |
|---|---|
| `hooks/list` | both hooks listed with the command `C:\tmp\t027\home\plugins\cache\membtest\memb\0.17.2/server/memb.exe hook ...`: `${PLUGIN_ROOT}` is substituted by Codex |
| shipped 0.17.2 command `"${PLUGIN_ROOT}/server/memb.exe" hook ...`, hooks trusted | both hooks `failed`: "hook exited with code 1"; nothing stored (wrong assumption) |
| same command run by hand through `cmd.exe /c` with the real payload | exit 0, so the program is fine and the way Codex starts it is the problem |
| a wrapper `cap.bat` as the command (unquoted) | runs; real payloads captured: `UserPromptSubmit` {session_id, turn_id, transcript_path, cwd, hook_event_name, model, permission_mode, prompt}, `Stop` {..., stop_hook_active, last_assistant_message} |
| quoted path, forward or back slashes; `cmd /c ""...""` wrap; quoted `cap.bat` | all fail (code 1; `cap.bat` never ran) |
| unquoted path (forward or back slashes) | both hooks `completed` |
| unquoted path containing a space | fails; `powershell -NoProfile -Command "& 'C:/.../sp ace/memb.exe' hook ..."` completed (stored data not checked) |

After the fix (0.17.3 package, `${PLUGIN_ROOT}/server/memb.exe hook ...`, plugin reinstalled, hooks re-trusted):

| Run | Result read back from the data dir |
|---|---|
| capture on, prompt "Reply with exactly the single word: KIWI" | scroll `codex_<thread id>` with 2 messages: User "Reply with exactly the single word: KIWI", Assistant "KIWI"; both hooks `completed` |
| same plus `MEMB_NO_MEMORY=1`, prompt "... PLUM" | both hooks `completed`; no scroll (0 messages) |

Also seen: the packaged Codex `.mcp.json` entry (`"command": "memb.exe"`) is not found by Codex ("program not found"), so MCP in Codex is not verified and likely needs its own ticket. Real Codex processes of the user were not touched.

## Codex CLI 0.156.0, MCP server (T049, 2026-12-01): fixed in 0.17.4

Method as in T027 (isolated `CODEX_HOME=C:\tmp\t027\home`, local marketplace, auth copied and never printed, synthetic prompts), plus
`codex app-server` calls `mcpServerStatus/list` and `mcpServer/tool/call` and a real `turn/start`.

| Step | Result |
|---|---|
| packaged 0.17.3 `.mcp.json` `"command": "memb.exe"` | `memb`: `MCP startup failed: program not found`, runtime status `failed`, 0 tools |
| `${PLUGIN_ROOT}/server/memb.exe`, `./server/memb.exe`, `server/memb.exe`, `server\memb.exe` (no `cwd`) | failed: "The system cannot find the path specified. (os error 3)" |
| `cmd /c ${PLUGIN_ROOT}/server/memb.exe mcp` | failed: handshake, connection closed |
| `memb.exe` with `cwd` `./server` or `${PLUGIN_ROOT}/server` | failed: program not found |
| absolute path to the installed `memb.exe` | `connected` (not usable in a package) |
| `./server/memb.exe` or `server/memb.exe` or `.\memb.exe` with a relative `cwd` | `connected` |
| probe: a PowerShell server writing its argument, environment and working directory | `${PLUGIN_ROOT}` is not substituted in `args` or `env`; no variable with PLUGIN, CODEX or MEMB in its name reaches the server; relative `cwd` `.` is the plugin root and `./server` is its `server` folder; with no `cwd` the folder is the session's |

Fix: `packages/codex/.mcp.json` is `{"command": "./server/memb.exe", "args": ["mcp"], "cwd": "."}`. Checked with the rebuilt 0.17.4 package, reinstalled with `codex plugin remove`/`add`:

| Run | Result |
|---|---|
| `mcpServerStatus/list` | `memb` runtime status `connected`, 10 tools (`curator_apply`, `curator_evidence`, `curator_preview`, `inspect`, `remember`, `retract`, `scroll_chunk_read`, `search`, ...) |
| host-issued `mcpServer/tool/call` `search` | `{"notes":[]}`, `isError: false`; `remember` returned a note |
| model-driven turn: "Use the memb MCP search tool with the query 'orchard' and then reply with the title of the first note it returns" (entry given `env` `MEMB_DATA_DIR` for the test) | `mcpToolCall` `memb`/`search` `{"query":"orchard"}` completed with the seeded note; the model answered `Orchard T049` |
| `turn.py` hook run on the 0.17.4 package | both hooks `completed` (the hook files did not change) |

Side effect to know: the server does not inherit `MEMB_DATA_DIR`, so the first two host-issued calls (`search`, `remember` of "T049 probe") went to the default store
`%LOCALAPPDATA%\memberBerries`. That store held no other note (revision 1 was this probe); the note was then retracted (revision 2, reversible) and nothing else was written there.
`scripts/smoke-packages.py` now fails on a Codex hook command that starts with a quote and on a Codex MCP entry that is not `./server/memb.exe` with `"cwd": "."`; checked
against the old forms (quoted hooks; bare `memb.exe`; `${PLUGIN_ROOT}` command): all three are reported, the 0.17.4 package passes.

## Antigravity (agy 1.5.20), MCP server (T050, 2026-12-01): works as shipped, no change

Method as in T013 (isolated `USERPROFILE`/`HOME` = `C:\tmp\t050\home` copied from the T013 home, `LOCALAPPDATA` and `APPDATA` also pointed into `C:\tmp\t050` so
no fallback path can reach the user's store, `MEMB_DATA_DIR` = `C:\tmp\t050\data`, the 0.17.4 `memb-agy.zip` unzipped and installed with `agy plugin install`).
The old 0.4.0 test plugin in the copied home was uninstalled first. The installed `mcp_config.json` is the shipped one (`"command": "./server/memb.exe"`, `"cwd": "${PLUGIN_ROOT}"`).
The note was seeded through the packaged server's `remember` tool in the isolated data dir ("Orchard T050", id 1).

| Step | Result |
|---|---|
| `agy mcp list` after install | `No MCP servers configured.` It lists only user-added servers, not plugin servers, so it is not a check for this entry |
| delete `.gemini/antigravity-cli/mcp/memb_memb`, run `agy -p ping` | the folder is recreated at once with 11 files (10 tool schemas incl. `search`, `remember`, `scroll_chunk_read`, `curator_*`, plus `instructions.md`): agy started the packaged server and listed its tools |
| negative: `agy plugin uninstall memb`, delete the folder, run `agy -p ping` | the folder is not recreated |
| `agy -p "Use the memb MCP search tool with the query 'orchard' ..."` with no permission setting | `jetski: no output produced - a tool required the "mcp" permission that headless mode cannot prompt for, so it was auto-denied`; the model had chosen `call_mcp_tool` `memb_memb`/`search` `{"query":"orchard"}` |
| same, `--settings '{"permissions":{"allow":["mcp(memb_memb)"]}}'` (session only, not saved) | still auto-denied |
| same, `--model gemini-4-hydrogen-low --settings '{"permissions":{"allow":["mcp(memb_memb/search)"]}}'` | `SUCCESS`: `call_mcp_tool` `memb_memb`/`search` returned the seeded note (id 1, "Orchard T050"); the model answered "The title of the first note returned is **Orchard T050**." |

Notes:
- `--dangerously-skip-permissions` was not used (the auto-mode classifier refused the first attempt that included it); the narrow `mcp(memb_memb/search)` allow rule, given with `--settings` for one run, is what let the call through. Which of the other rule spellings would also work was not established: they were tried only on runs that ended in a model quota error ("Individual quota reached", reset about 52 h) before any tool call, so those runs say nothing. The quota error was intermittent and depended on the model: `gemini-4-hydrogen-low` answered.
- Here the server did use the isolated `MEMB_DATA_DIR` (agy passes its environment on); `memory.redb` in `C:\tmp\t050\data` changed, and the default store `%LOCALAPPDATA%\memberBerries\memory.redb` kept its 09:23 modification time (the T049 side effect), so nothing was written outside the isolated directories by this run.
- Only the `search` call through a real model turn was run; no other tool was called and the `-p` mode of agy was the only entry point (not the interactive UI).
- `${PLUGIN_ROOT}` in `cwd` is fine for agy as shipped (the server started from it), unlike Codex, where it is not substituted. No code or version change.

## T057: 0.21.0 package pass (2026-12-01): Codex 0.156.0 and Antigravity 1.5.20, isolated

### T1 checkpoint

Claim: the committed 0.21.0 packages (commit 37ee85e) install in an isolated Codex home and an isolated Antigravity home, start their memb MCP server against ONE shared temporary
data folder, and show save in one host and recall in the other (both directions), recall from fresh processes, a retract in one host that removes the note from search in the other,
and a package uninstall that leaves no memb package files in the host home (two host-side leftovers are listed below). Claude Code desktop and Cowork were NOT run (only the user can).

Versions and hashes (`dist\SHA256SUMS.txt`, recomputed with `Get-FileHash`: identical):

| Package | SHA-256 | memb.exe --version inside |
|---|---|---|
| memb-codex.zip | 439ce10a45acee3e42a73c0e8cdae2cfbafdaf597153f7969c5a46326fe8b8df | memb 0.21.0 |
| memb-agy.zip | 0c268d51378a76eb6a3540e8f7da9f044b2d4d2ade28dbf2bdf030bdb2cdbaec | memb 0.21.0 |
| memb.plugin | 45989b284e93ee5858c5e11c480803b0686043c8701dcd655a319b4ab417c28d | memb 0.21.0 |

Hosts: `codex-cli 0.156.0` (model gpt-6-luna), `agy 1.5.20` (model gemini-4-hydrogen-low).

Isolation: every run started from a shell that first cleared every `MEMB_*` variable (the shell had inherited the real `MEMB_DATA_DIR` and `MEMB_SCROLL_CAPTURE`) and set
`USERPROFILE`/`HOME`/`LOCALAPPDATA`/`APPDATA` under `C:\tmp\t057\home`, `MEMB_DATA_DIR=C:\tmp\t057\data` (shared by both hosts),
`MEMB_DAEMON_TASK_NAME=MemberBerriesDaemon-test-t057`, `MEMB_NO_FIRST_RUN=1`, `MEMB_NO_TASK_SETUP=1`, `MEMB_NO_TASK_START=1`, `MEMB_SCROLL_CAPTURE=0`. Codex does not pass its environment to a
plugin's MCP server (T049), so the installed test copy of Codex's `.mcp.json` got an `env` block with the same variables (installed copy only; the shipped file is unchanged). Without it the
server would have resolved the per-user default folder and run the first-run bootstrap with the real task name, which is why it was never started without it. agy passes its environment on (T050).
Hooks were not trusted in Codex and capture was off, so no hook or scroll was exercised in this pass. `CODEX_HOME=C:\tmp\t057\codexhome` (auth copied from the real Codex home, never printed),
local marketplace `membtest` holding the unzipped package. agy home: `.gemini` copied from the T050 home without sessions, logs or the old MCP cache, then `agy plugin install` of the unzipped
`memb-agy.zip` (it replaced an old memb plugin that came with the copy; installed `memb.exe` 0.21.0, shipped `mcp_config.json` unchanged: `./server/memb.exe`, `cwd` `${PLUGIN_ROOT}`).

### Results

| Step | Result |
|---|---|
| Codex install | `codex plugin add memb@membtest`: installed under `plugins\cache\membtest\memb\0.21.0` |
| Codex MCP start | `mcpServerStatus/list`: `memb` runtime status `connected`, 10 tools, no error |
| V2 Codex remembers (model-driven turn) | prompt: "Use the memb MCP remember tool exactly once with title 'T057 Codex note', desc '... tangerine', kind 'topic' and confirmed true ...": `mcpToolCall` `memb`/`remember` completed, note id 1 (topic) stored in `C:\tmp\t057\data`; the model replied `DONE` |
| V2 host-issued `remember` kind `fact`, parents [1] | note id 2, kind `fact`, parents [1] |
| V2 negative: `fact` with no parents (T054) | `isError: true`, "a fact note needs 1 to 8 parent ids, all of them active topic notes" (the real message, not the generic one) |
| V3 agy install | `agy plugin install`: 1 MCP server and 1 hook installed; `agy plugin list`: `memb (enabled, 0.21.0)` |
| V3 agy recalls Codex's note (cross-host recall) | `agy -p "Use the memb MCP search tool with the query 'tangerine' ..." --model gemini-4-hydrogen-low --settings {"permissions":{"allow":["mcp(memb_memb/search)"]}}` answered `T057 Codex note` |
| V3 agy remembers | same with allow `mcp(memb_memb/remember)` and `mcp(memb_memb/search)`: note id 3 ("T057 agy note", topic), reply `DONE` |
| V3 Codex recalls agy's note (other direction) | host-issued `search` "sphere" in a fresh Codex process returned note 3 (written by agy) |
| V4 fresh processes | a fresh Codex process: `search` "T057 note" returned ids 1, 3, 2; a fresh `agy -p` process returned "T057 Codex note; T057 agy note; T057 orchard fact" |
| V4 forget | Codex `retract` id 3 returned `{"affected_notes":[3],"retracted_root":3}`; afterwards a fresh agy search "sphere" returned 0 notes and a fresh Codex search returned `{"notes":[]}`; `memb revisions` on the isolated store shows revisions 1 to 3 (remember) and 4 (retract of note 3, "rollback not supported") |
| V5 uninstall Codex | `codex plugin remove memb@membtest`: files with "memb" in their path under `C:\tmp\t057\codexhome` went from 10 to 1, the remaining one an empty folder `plugins\cache\membtest` (my test marketplace's name; no memb file); `config.toml` still has my `[marketplaces.membtest]` entry; `mcpServerStatus/list` then lists no memb server |
| V5 uninstall agy | `agy plugin uninstall memb`: `agy plugin list` says "No plugins installed"; the plugin folder is gone, but 13 files remain under `.gemini\antigravity-cli\mcp\memb_memb\` (agy's own cache of the 10 tool schemas plus `instructions.md`, written when agy started the server). agy does not remove them on uninstall and `memb uninstall` does not either (it removes only memb's own folders). Not harmful, but "no memb files remain" is false for agy |

Not a defect: the first search "tangerine" returned only the topic note (id 1), not the fact "orchard grows tangerines": the temporary store has no embedding model, so search is lexical and does not stem "tangerines".

### Real machine, before and after

Snapshots taken before the first isolated run and after the last (`Get-ScheduledTask`, process list, folder listings, user variables): `MemberBerriesDaemon` exists and is Running before and after, the daemon is the same process (PID 13348, started 2026-12-01 14:44:24) and was never stopped, the task action is unchanged (`C:\Users\10102721\.memberBerries\bin\memb.exe daemon`), `bin\memb.exe` is unchanged, `config.toml` and the models are unchanged, `MEMB_DATA_DIR` and `MEMB_SCROLL_CAPTURE` (user scope) are unchanged, the Claude host's `memb mcp` processes were not touched, no throwaway task and no process mentioning `t057` was left. The only difference is the modification time of `kb.version` and `memory.redb` in the real data folder (size unchanged at 2850816): it moved from 14:44:55 to 14:49:58 and to 14:50:58 while nothing of this pass was running (its last memb call was minutes earlier), so something that belongs to the real install, most likely the daemon, touches those two files about once a minute. All runs wrote only to `C:\tmp\t057\data`.

### Finding for the owner (not fixed here, no code changed)

The real data folder `C:\Users\10102721\.memberBerries\data` has no `.first-run-done` marker. memb runs the first-run bootstrap whenever it resolves its per-user folder (no `MEMB_DATA_DIR` in its environment) and finds no marker. Claude and agy pass the user's `MEMB_DATA_DIR`, so they skip it, but Codex does not pass it to the MCP server (T049, above), so the first real Codex MCP start would run the bootstrap against the real folder: copy that package's `memb.exe` into `%USERPROFILE%\.memberBerries\bin` (moving the running daemon's file aside), re-point the real `MemberBerriesDaemon` task to it and start it (the running instance makes the start a no-op). It is probably harmless, once, but unexpected. Suggested fix: treat a folder that already holds `memory.redb` or `config.toml` as already set up (write the marker), or pass `MEMB_DATA_DIR` through the Codex `.mcp.json` `env`.

### Steps for the user: Claude Code desktop and Cowork (only you can run these)

1. Quit the Claude desktop app completely so it sees `MEMB_DATA_DIR` (`C:\Users\10102721\.memberBerries\data`): close the window and quit it from the tray, then start it again.
2. Install `C:\Projects\memberBerries\dist\memb.plugin` (version 0.21.0, SHA-256 `45989b284e93ee5858c5e11c480803b0686043c8701dcd655a319b4ab417c28d`) through the plugin manager, the same way you installed 0.18.0, and confirm it now shows 0.21.0. Do not remove the existing plugin; if the manager offers only a remove, stop and ask me.
3. Claude Code tab, new session, three prompts, one at a time:
   - `Use the memb tool to remember a topic note titled "T057 desktop check" with the text "Claude desktop wrote this on 2026-12-01", and confirm it.`
   - `Search memb for "desktop check" and tell me the title and id of each note you get.`
   - `Retract that note with the memb tool, then search for "desktop check" again and tell me how many notes come back.`
4. Cowork: open a new Cowork task and paste the same three prompts. Tell me whether the memb tools are offered at all in Cowork.
5. Afterwards tell me the results (or the session titles); I read the data folder from a copy of `memory.redb` (never the live file) and check that revision 1 is the remember, the search found it and the retract is the last revision.
6. Cross-host: the note you save in the Claude desktop is in the same folder that Codex and Antigravity use when they run with `MEMB_DATA_DIR` set to it, so they can recall it.

### Not verified

- Claude Code desktop and Cowork with 0.21.0 (steps above).
- Hooks and capture on 0.21.0 in Codex and Antigravity (capture was off; hooks were not trusted in Codex). Their last live proof is T027 (0.17.3) and T013/T050.
- Only one model per host and one run of each model-driven step; the retract and the `fact` write were host-issued in Codex, and the agy `retract` tool was not called by agy.
- Interactive UIs of both hosts (only `codex app-server` and `agy -p` were used).
- The first-run bootstrap through a host (avoided on purpose, see the finding).
- Whether the once-a-minute modification of the real store files is the daemon (inferred from timing).
- `memb.plugin` was unzipped and its `memb.exe --version` read, but the plugin was not installed anywhere.

### T057 follow-up: Claude Code desktop with the 0.21.1 plugin (run by the user, read back 2026-12-01)

The user installed the 0.21.1 `memb.plugin` in the Claude desktop app (the plugin folder's `memb.exe` reports 0.21.1; the host moved the 0.18.0 copy aside) and ran the three prompts in a new Claude Code session ("T057 desktop check note"). Read back from a COPY of `memory.redb` (never the live file), with all MEMB_* variables cleared and `MEMB_NO_FIRST_RUN=1`:

| Prompt | Result |
|---|---|
| 1 remember a topic note "T057 desktop check" | revision 2, `op: remember`, note 2 (topic) |
| 2 search "desktop check" | the session reports two notes, id 2 and the older id 1 ("Cowork check 2026-12-01: test colour", written earlier from a 0.18.0 Claude Code session); the first search call failed with a generic "local memory" error before the tool's schema was loaded, and worked on the retry after ToolSearch |
| 3 retract the note, search again | revision 3, `op: retract`, note 2; the search then returned 1 note (id 1) |

Revision order in the store: 1 remember (the earlier tangerine note), 2 remember, 3 retract. The data folder was the fixed `C:\Users\10102721\.memberBerries\data`, so the Claude Code desktop plugin uses `MEMB_DATA_DIR` as set. Note id 1 is still active in the real store (a test note from the earlier check).

Not established here: why the very first search call failed. It happened before the tool schema was loaded; whether memb's generic error text masked an argument-shape error is a guess. Cowork was not run.
