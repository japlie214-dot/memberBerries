# Hooks: chat capture and retrieval

Hooks let memb record short rolling "scrolls" of your conversations and, on supported hosts, offer relevant nodes back to the model. **Capture is on by default** (changed in 0.21.0: that is what memb is for). The packages ship the hook files and `memb.exe hook` records your user and assistant messages in the data folder unless you turn it off: `scroll.capture = false` in config.toml (`memb config set scroll.capture false`), `MEMB_SCROLL_CAPTURE=0` in the environment of the host, `MEMB_NO_MEMORY=1` for one session, or an ignored directory. A disabled hook reads no input and creates no database.

On Linux the hooks run `sh ${CLAUDE_PLUGIN_ROOT}/server/memb.sh hook ...`, which starts the `memb` beside it, and only the Claude Code package exists; see [Linux](Install.md#linux).

## Switches

| Variable | Effect |
|---|---|
| `MEMB_SCROLL_CAPTURE=0` or `1` | Overrides `scroll.capture` from config.toml for that host: `0` captures nothing, `1` captures even when the file says false. Unset: the config decides (default: on). |
| `MEMB_NO_MEMORY=1` | Kill switch: the hook exits without reading input. |
| `MEMB_OFF=1` | The everything-off switch: the hook exits without reading input or opening a store, and so do the MCP tools and the daemon's routine (see [Configuration](Configuration.md#switches-in-the-environment)). |
| `MEMB_INTERNAL=1` | Set by `memb curate` in the environment of the model command it starts, so that command's own session is never captured (provided its host runs memb's hooks with that environment, which depends on the host and has not been verified). The hook exits without reading input when it is set, and `memb curate` refuses to run when it is set. |
| `scroll.ignore_dirs` (config.toml) | Patterns such as `*/tmp/*`: a working directory whose lower-cased path contains the pattern (without `*`) is never captured. See [Configuration](Configuration.md). |
| `MEMB_IGNORE_DIRS` | Absolute directories (OS path separator between them). Prompts from a working directory inside one are not captured. A relative or unresolvable entry disables capture, because the exclusion cannot be trusted. |

Messages over 16 KiB and empty messages are dropped, not truncated. Credentials are masked, see below. Session ids must be 1 to 128 characters of letters, digits, `-`, `_` or `.`; the host working directory must be an absolute, existing path. Whatever the payload, the hook exits 0; only a malformed command line (wrong arguments) exits 2. When it rejects an input as invalid, or cannot open the store, it prints a short notice to stderr (one line, or two when an invalid `config.toml` is the cause: the config message, then the skip notice). Skips that are intentional or that fail a gate (a kill switch, an excluded directory, a missing, relative or unresolvable working directory, an Antigravity event that is not fully idle, a repeated Stop for the same turn) print nothing, except that the config is loaded before most of these gates: with an invalid `config.toml` such a skip still prints the config message and the skip notice (only the switch checks, which exit before any input or config is read, stay silent).

## What is stored

Each session keeps a live scroll of messages. When a newly arrived message brings a scroll to 30 messages, or to 24 KB of text, those become a numbered chunk and the last 4 of them stay in the live scroll as overlap (0.69.0; before, 90 messages of any size and 10). Chunks are the raw evidence the curator reads (`scroll_chunk_read` returns bounded pages) and contain private conversation text, so treat the data directory accordingly. Recall shows a node once per session until the host compacts the conversation or starts it anew. As a safety net for a host that does not report this, it also starts over whenever the session's chunk count crosses a multiple of `scroll.dedup_reset_every_n_chunks` (default 40). Which nodes a message brought up is kept beside the scroll, by the time of the message: the Inspector and `memb inspect session` show it, the curator does not get it. It is kept for 6 months (183 days, since 0.58.0).

## Per host

| | Claude Code / Cowork | Codex | Antigravity (`agy`) |
|---|---|---|---|
| Package file | `hooks/hooks.json` in `memb.plugin` | `hooks/hooks.json` in `memb-codex.zip`, referenced by the `hooks` key of `.codex-plugin/plugin.json` | `hooks.json` at the root of `memb-agy.zip` |
| Events used | `SessionStart`, `UserPromptSubmit`, `Stop`, `PostCompact` | `SessionStart`, `UserPromptSubmit`, `Stop` | `Stop` only (no prompt event exists) |
| Command | `${CLAUDE_PLUGIN_ROOT}/server/memb.exe` with `args` (Claude Code's hooks documentation says a command with `args` is run directly, without a shell) | `${PLUGIN_ROOT}/server/memb.exe hook ...` with no quotes: Codex 0.156.0 substitutes `${PLUGIN_ROOT}` and runs it through `cmd.exe`, and a command that starts with a quoted path exits with code 1 (found live in T027, fixed in 0.17.3). Limit: the path cannot contain a space; for a CODEX_HOME under a folder with a space use `powershell -NoProfile -Command "& 'C:/path with space/server/memb.exe' hook prompt-submit --cli codex"` (a hook that completed in the live test; not timed) | `server\memb.exe hook assistant-stop --cli agy`; a relative path, so it needs the host to run it from the plugin root (Antigravity's documentation says it does; not observed, see Verification status) |
| Captures | `prompt` and `last_assistant_message` | `prompt` and `last_assistant_message` | The last finished turn, read from the transcript |
| Retrieval | Yes: prompts of 20+ characters that some memory is really about get untrusted context as `hookSpecificOutput.additionalContext` | Yes: the same context as plain stdout, which Codex adds as developer context | No |
| Extra step | None. Hooks load in Cowork and the Code tab, not in claude.ai chat. | Codex only runs hooks you have reviewed: open `/hooks` and trust them. A changed hook must be re-trusted. | None documented. |

A hook only writes the message to a small file in `pending` beside the store (0.54.0). The daemon looks there every few seconds, masks credentials, stores the message in its scroll with the time it was said, and removes the file. While the daemon is off the messages wait; `memb routine run-now` stores them too. A file that cannot be stored or read stays in `pending` and is tried again every hour; the daemon log says so, and newer messages do not wait for it. It stays until you remove it, and holds its message unmasked. Until then a message lies in its file as it was said, like in the host's own transcript.

**Masking** is done by [Kingfisher](https://github.com/mongodb/kingfisher), MongoDB's open-source secret scanner, with its own built-in rules and nothing added: everything it finds becomes `[REDACTED]` in the scroll, also the parts it would not list by themselves, such as the secret half of an AWS key pair. It runs on this machine and asks no provider. No scanner finds everything; its rules are for keys and tokens with a known shape, not for a password in plain words. What was stored before 0.54.0 went through the older, smaller check and is not scanned again; the curator can read it. Messages the host writes itself (a finished background task, a reminder, another agent) are kept but never search memory.

Capturing a message prints nothing on stdout. The only stdout is the context that `session-start` and `prompt-submit` print for Claude Code and Codex when they have something to show (never on `Stop`, never for Antigravity). That matters: Claude Code and Codex add `UserPromptSubmit` stdout to the model context, and Codex requires any `Stop` output to be JSON, so a `Stop` hook must stay silent.

### Antigravity details

Antigravity's `Stop` payload (`conversationId`, `workspacePaths`, `transcriptPath`, `fullyIdle`, ...) carries no message text, so memb reads the end of its own transcript instead. It acts only when `fullyIdle` is true, accepts only a transcript at `.../.gemini/antigravity-cli/brain/<conversationId>/.system_generated/logs/transcript.jsonl` (any other path from the payload is refused), reads at most the last 2 MiB, and ignores truncated records. A turn is the last model answer without tool calls plus the user input before it; a repeat of the same final answer is not stored twice. The record layout (`source`, `type`, `status`, `content`) was observed in real transcripts and is not in Antigravity's documentation, so a future Antigravity change can silently stop capture; the hook then does nothing rather than guessing.

## Lessons (0.58.0)

A lesson ([Memory](Memory.md)) says how the person wants work done. Claude Code and Codex get them in two moments:

- **At the start of a session**, and after a compaction: the lessons marked `start: true`, at most 7, those of the folder's project first and then the general ones. Where no start was reported, the first message brings them.
- **With a message:** up to 2 more. First those with one of their `triggers` in the message, also in a very short one and without the search model; then those that fit it by the same strict rule as every other memory.

Each is one line: `#12 When: ... Do: ... Aim: ... Not when: ...`. One with `details` ends with a hint to `inspect` it (0.69.0). They are the one thing memb asks an agent to follow; the text says that what the person says now goes first. A lesson is shown once in a conversation and again after a compaction. A lesson that names other projects is not shown. The lines have a limit of their own (5,000 bytes), apart from `retrieval.max_inject_tokens`. `lessons=` in `hooks.log` counts them. Being shown changes nothing on a lesson: the curator looks at what the person had to correct, not at how often a lesson was seen.

## Lessons of the Handbook (0.65.0)

The [Handbook](Memory.md) holds lessons that come with memb. They are given in the same two moments, with their `details` (0.69.0), under a heading of their own after the person's lessons: at the start those marked for it, at most 7 beside the 7 of the Memory Pocket, and with a message up to 2 with a trigger in it, beside the person's own. One line at the start says how many more there are to look up. The lessons of [the watch over a long chat](Operations.md) are given in Claude Code only, at the start and after a compaction (with the first message where no start was reported), never twice in between, and only while `attention.enabled` is on. The one about commits is also given without the watch and in other assistants, when a message speaks of a commit.

## All of it arrives (0.69.0)

Claude Code puts a hook's answer of more than 10,000 characters into a file and shows the agent only its beginning. So memb adds at most 9,500 bytes at a time, whatever `retrieval.max_inject_tokens` allows: lessons go first, then the lines about the project, then memories, and what has no room is left out as if the setting were lower.

## The memories of a project (0.55.0)

`session-start` gives the agent one line per memory about the project it works in: `#125 <title>`, facts first, then claims, newest first, at most `retrieval.max_inject_tokens`; the last line counts what did not fit. What was left out does not come with later prompts; `search` finds it. Unlike recall this searches nothing and needs no model.

- **Which project:** the name of the folder that holds `.git` above the working directory (for a worktree, of the main repository), otherwise of the working directory itself. Names such as `src`, `repo` or `temp` count as no name.
- **Which memories:** those that name the project in `projects`, an optional list (0.56.0). A memory that has the property is judged by it alone: an empty list, or another project, keeps it out. One without it counts when it hangs under a topic of the project: a topic that names it in `projects`, whose title begins with that name, whose older `project` property is that name (or a list with it), or whose whole title is a part of it (`acmeLighthouse` and the topic "Lighthouse"), and every fact with the name in its title (names of five letters or more: a shorter one is an ordinary word in the titles of others). Writing does not matter: `parcel-relay` is "Parcel Relay".
- **When:** at the start of a session, after `/clear`, and after the host compacted the conversation (that also makes recall show its memories again). Not when a session is resumed. `prompt-submit` adds only lines that are new or have changed since, however short the prompt is; on a host that has not run `session-start`, that is all of them. When the store was busy at a compaction, an empty `.forget` file in `pending` makes the next prompt bring the list.
- **How binding:** the heading asks the agent to use the way a line names unless the user says otherwise. So a title in the Memory Pocket carries weight in that project; the Inspector shows and changes them.

## Summaries of a compaction (0.56.0)

When Claude Code compacts a conversation it hands the agent's summary to the `PostCompact` hook, and memb keeps it in the scroll as a message of the agent that begins with `[The agent's summary of the conversation so far`. It is masked like every message and may have 64 KB; a longer one loses its end. Codex runs the same event without the summary, so memb does not use it there.

## What the log says

`hooks.log` has one line per hook, without any text of yours. `why=` gives the reason when nothing was searched or found: `short`, `slash-command`, `host-notice`, `nothing-close`, or `model-not-ready` (only words were compared). `ids=` has the numbers of the memories shown whole, `lines=` how many lines about the project. `outcome=slow` is written after 9 seconds, just before the host ends a hook at 10: a line like that without another outcome after it means that the host did.

## Retrieval rules

- Only the latest user message is used, cut at 512 bytes, and only when it is at least `scroll.min_prompt_chars` (20) characters. Nobody asked for this answer, so a memory is added only when it stands out from the rest of the graph or matches the prompt's own words well; small talk adds nothing.
- A **slash command** (the message starts with `/` followed directly by a letter, digit, `_` or `-`, such as `/help` or `/review ...`) never triggers retrieval, however long. It is still recorded in the scroll.
- Nodes are not repeated: what recall showed in this session is left out before the ranking, so the next relevant node takes its place, at the same bar for relevance. `already=` in `hooks.log` counts how many were left out that way. **A node that was updated after it was shown** comes once more, with its new text. The list of titles a session starts with does not count, and neither does what the agent looked up itself.
- **Injection budget:** one hook injects at most `retrieval.max_inject_tokens` tokens (default 750, counted as 4 bytes a token, so 3000 bytes for the whole context). Nodes go in best match first; a node that would not fit is skipped without being marked as injected. Before this cap a hook could inject up to 8 nodes of up to 4 KB each (about 34 KB). A vector match must also score above `retrieval.score_floor` (unset: 0.60 for the local EmbeddingGemma model, 0.25 for Snowflake and 0.25 for a loopback llama-server, all measured; `evidence/t032-injection-floor.md`, `evidence/t045-score-floor-per-backend.md`), and a search starts from `retrieval.top_k` (5) nodes. See [Configuration](Configuration.md).
- Query cache: the 256-entry query LRU lives in the long-running MCP server only. A hook is a new process each time, so it would never hit, and a disk cache would add writes to every prompt for nothing measurable.

## Hook latency (T019, 2026-11-26)

Release build, this machine (Windows 11), 500 nodes, 30 runs each, wall time including process start:

| Run | median | p90 |
|---|---|---|
| `memb --version` (process start only) | 80 ms | 101 ms |
| hook with capture off (exits at once) | 74 ms | 93 ms |
| hook with capture on, short prompt (no retrieval) | 76 ms | 93 ms |
| hook with capture on, slash command | 73 ms | 92 ms |
| hook with capture on, 100+ character prompt (search plus dedup) | 74 ms | 95 ms |

Starting a 26 MB executable takes about 75 ms here (most of it Windows process creation and scanning), more than the whole hook, so the plan's "under 8 ms" cannot be shown for the process and is not claimed. What can be said: the hook's own work (capture, search of 500 nodes, deduplication) is below the measurement noise of a few milliseconds, because every row is within about 6 ms of the others.

## Verification status

`SessionStart` (0.55.0): run live by Claude Code (`claude -p`, six sessions, each got the list and named the project's deploy tool). For Codex the event, its `source` values and plain stdout as developer context come from its documentation; nobody has observed it live yet. Verified here: the hook binary against synthetic payloads in each host's documented shape (`crates/memb/tests/hooks.rs`: capture, silence on stdout, every kill switch, secret and size rejection, exclusion directories, per-host retrieval output, deduplication, Antigravity transcript rules); the packaged files parse and name the packaged executable; `agy plugin validate --strict` accepts the Antigravity package; `claude plugin validate` (Claude Code 2.1.330) lists both hooks of the Cowork package and accepts its manifest with one warning about missing author details (it also prints marketplace-submission findings, which do not affect a local install).

Verified live (T013, see evidence/t013-hosts.md): Claude Desktop (Code tab) fires `UserPromptSubmit` and `Stop` from the installed plugin and memb stores both messages, and `MEMB_NO_MEMORY=1` stores nothing; Antigravity 1.5.15 fires `Stop` and memb stores the turn (the live run found and fixed two wrong assumptions: the transcript file name and the wrapped user text). Codex CLI 0.156.0 (T027, 2026-12-01): in a real model-driven session the packaged hooks fire after they are trusted; the first run found a wrong assumption (the quoted command path exits with code 1, fixed in 0.17.3), and with the fix one prompt and reply stores a scroll with both messages while the same run with `MEMB_NO_MEMORY=1` stores none (evidence/t013-hosts.md). Antigravity 1.5.20 (T050, 2026-12-01): the packaged MCP entry (`"command": "./server/memb.exe"`, `"cwd": "${PLUGIN_ROOT}"`) works as shipped: agy starts the server and lists its 10 tools after install (the host checks ran on a ten-tool build; the tool list is 18 now), and a real model-driven `agy -p` turn called `search` and answered from the seeded node; in headless mode the call needs an allow rule (`--settings '{"permissions":{"allow":["mcp(memb_memb/search)"]}}'`), otherwise agy auto-denies it (evidence/t013-hosts.md). Not verified: Cowork as distinct from the Code tab. The Codex MCP entry was `"command": "memb.exe"` until 0.17.3, which Codex 0.156.0 on Windows could not start ("program not found"); T049 (0.17.4) found that Codex does not substitute `${PLUGIN_ROOT}` in a plugin MCP entry and starts the server in the session's working directory, but resolves a relative `cwd` against the plugin root, so the entry is now `"command": "./server/memb.exe", "cwd": "."`. With it the server connects with 10 tools (a ten-tool build, as above) and a real model-driven Codex turn called `search` and answered from the result (evidence/t013-hosts.md); the MCP server process does not inherit the environment of Codex, so a test that needs `MEMB_DATA_DIR` must put it in the entry's `env` (otherwise the server uses the default data directory). `scripts/smoke-packages.py` rejects a Codex hook command that starts with a quote and a Codex MCP entry in another form. For Antigravity, that the host runs the hook with the plugin root as its working directory (the Antigravity documentation says so and `hooks.json` sets no `cwd`; nobody has observed it, and the relative `server\memb.exe` path depends on it). Also for Antigravity, the MCP entry uses `"cwd": "${PLUGIN_ROOT}"` with a relative `command`; the plugin validator accepts it, but nobody has observed the host expanding that variable in `cwd` at run time (the Antigravity docs and its validator disagree about where `${PLUGIN_ROOT}` expands). Codex's plugin-root substitution was observed in the live run (T027), not only read from its open-source code. 0.21.0 package pass (T057, 2026-12-01, evidence/t013-hosts.md): Codex 0.156.0 and Antigravity 1.5.20 each installed the packaged 0.21.0 plugin in an isolated home and ran its MCP server against one shared temporary data folder: a node saved by Codex was recalled by agy and the reverse, fresh processes in both hosts recalled both nodes, a retract in Codex removed the node from agy's search, and uninstalling each package removed its plugin files. Two host leftovers remain after uninstall: Codex keeps the test marketplace entry in its `config.toml`, and agy keeps its cached tool-schema files under `.gemini\antigravity-cli\mcp\memb_memb`. Hooks and capture were not exercised in that pass, and Claude Code desktop and Cowork have not been run on 0.21.0. The original assembly kit's Codex TOML (`prompt_submit = [...]`) and Antigravity JSON (`UserPromptSubmit` strings) do not match either host's documented format and were not used.

## Manual route

To enable hooks without the plugin files, copy the entries from the package's hook file into the host's own configuration (`~/.codex/hooks.json`, `.agents/hooks.json` or `~/.gemini/config/hooks.json`, or Claude Code settings) and replace the plugin-root variable with the absolute path of `memb.exe`.

## The memories pane in Claude Code

`/memb-nodes` (0.61.0) opens a pane beside the chat with the memories this chat used, grouped by type. It is a mod: a hooks module in the memb plugin (`hooks/memories.tsx`), drawn by Claude Code itself. It reads `memb inspect memories` when you send a message and when an agent uses a memb tool, and only once you have opened it. It writes nothing to memb. What an agent looked up by itself is noted by Claude Code for the session and not by memb, so it may be gone after a restart. A Claude Code that does not load mods ignores the file.
