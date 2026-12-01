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
