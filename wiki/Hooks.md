# Hooks: chat capture and retrieval

Hooks let memb record short rolling "scrolls" of your conversations and, on supported hosts, offer relevant notes back to the model. **Capture is on by default** (changed in 0.21.0: that is what memb is for). The packages ship the hook files and `memb.exe hook` records your user and assistant messages in the data folder unless you turn it off: `scroll.capture = false` in config.toml (`memb config set scroll.capture false`), `MEMB_SCROLL_CAPTURE=0` in the environment of the host, `MEMB_NO_MEMORY=1` for one session, or an ignored directory. A disabled hook reads no input and creates no database.

## Switches

| Variable | Effect |
|---|---|
| `MEMB_SCROLL_CAPTURE=0` or `1` | Overrides `scroll.capture` from config.toml for that host: `0` captures nothing, `1` captures even when the file says false. Unset: the config decides (default: on). |
| `MEMB_NO_MEMORY=1` | Kill switch: the hook exits without reading input. |
| `MEMB_INTERNAL=1` | Set by `memb curate` in the environment of the model command it starts, so that command's own session is never captured (provided its host runs memb's hooks with that environment, which depends on the host and has not been verified). The hook exits without reading input when it is set, and `memb curate` refuses to run when it is set. |
| `scroll.ignore_dirs` (config.toml) | Patterns such as `*/tmp/*`: a working directory whose lower-cased path contains the pattern (without `*`) is never captured. See [Configuration](Configuration.md). |
| `MEMB_IGNORE_DIRS` | Absolute directories (OS path separator between them). Prompts from a working directory inside one are not captured. A relative or unresolvable entry disables capture, because the exclusion cannot be trusted. |

Messages over 16 KiB, empty messages and anything matching a credential pattern are dropped, not truncated. Session ids must be 1 to 128 characters of letters, digits, `-`, `_` or `.`; the host working directory must be an absolute, existing path. Whatever the payload, the hook exits 0; only a malformed command line (wrong arguments) exits 2. When it rejects an input as invalid, or cannot open the store, it prints a short notice to stderr (one line, or two when an invalid `config.toml` is the cause: the config message, then the skip notice). Skips that are intentional or that fail a gate (a kill switch, an excluded directory, a missing, relative or unresolvable working directory, an Antigravity event that is not fully idle, a repeated Stop for the same turn) print nothing, except that the config is loaded before most of these gates: with an invalid `config.toml` such a skip still prints the config message and the skip notice (only the switch checks, which exit before any input or config is read, stay silent).

## What is stored

Each session keeps a live scroll of messages. When a newly arrived message brings a scroll to 90 messages, those 90 (including the new one) become a numbered chunk and the last 10 of them stay in the live scroll as overlap. Chunks are the raw evidence the curator reads (`scroll_chunk_read` returns bounded pages) and contain private conversation text, so treat the data directory accordingly. Retrieval deduplicates by session: a note is injected once per "epoch", where the epoch is the session's chunk count divided by `scroll.dedup_reset_every_n_chunks` (default 7, rounded down), so it can be injected again after as few as 1 new chunk (when the count crosses a multiple of that number) and at most that many.

## Per host

| | Claude Code / Cowork | Codex | Antigravity (`agy`) |
|---|---|---|---|
| Package file | `hooks/hooks.json` in `memb.plugin` | `hooks/hooks.json` in `memb-codex.zip`, referenced by the `hooks` key of `.codex-plugin/plugin.json` | `hooks.json` at the root of `memb-agy.zip` |
| Events used | `UserPromptSubmit`, `Stop` | `UserPromptSubmit`, `Stop` | `Stop` only (no prompt event exists) |
| Command | `${CLAUDE_PLUGIN_ROOT}/server/memb.exe` with `args` (Claude Code's hooks documentation says a command with `args` is run directly, without a shell) | `${PLUGIN_ROOT}/server/memb.exe hook ...` with no quotes: Codex 0.156.0 substitutes `${PLUGIN_ROOT}` and runs it through `cmd.exe`, and a command that starts with a quoted path exits with code 1 (found live in T027, fixed in 0.17.3). Limit: the path cannot contain a space; for a CODEX_HOME under a folder with a space use `powershell -NoProfile -Command "& 'C:/path with space/server/memb.exe' hook prompt-submit --cli codex"` (a hook that completed in the live test; not timed) | `server\memb.exe hook assistant-stop --cli agy`; a relative path, so it needs the host to run it from the plugin root (Antigravity's documentation says it does; not observed, see Verification status) |
| Captures | `prompt` and `last_assistant_message` | `prompt` and `last_assistant_message` | The last finished turn, read from the transcript |
| Retrieval | Yes: prompts of 100+ characters get untrusted context as `hookSpecificOutput.additionalContext` | Yes: the same context as plain stdout, which Codex adds as developer context | No |
| Extra step | None. Hooks load in Cowork and the Code tab, not in claude.ai chat. | Codex only runs hooks you have reviewed: open `/hooks` and trust them. A changed hook must be re-trusted. | None documented. |

Capturing a message prints nothing on stdout. The only stdout is the retrieval context that `prompt-submit` prints for Claude Code and Codex when it injects notes (never on `Stop`, never for Antigravity). That matters: Claude Code and Codex add `UserPromptSubmit` stdout to the model context, and Codex requires any `Stop` output to be JSON, so a `Stop` hook must stay silent.

### Antigravity details

Antigravity's `Stop` payload (`conversationId`, `workspacePaths`, `transcriptPath`, `fullyIdle`, ...) carries no message text, so memb reads the end of its own transcript instead. It acts only when `fullyIdle` is true, accepts only a transcript at `.../.gemini/antigravity-cli/brain/<conversationId>/.system_generated/logs/transcript.jsonl` (any other path from the payload is refused), reads at most the last 2 MiB, and ignores truncated records. A turn is the last model answer without tool calls plus the user input before it; a repeat of the same final answer is not stored twice. The record layout (`source`, `type`, `status`, `content`) was observed in real transcripts and is not in Antigravity's documentation, so a future Antigravity change can silently stop capture; the hook then does nothing rather than guessing.

## Retrieval rules

- Only the latest user message is used, cut at 512 bytes, and only when it is at least `scroll.min_prompt_chars` (100) characters.
- A **slash command** (the message starts with `/` followed directly by a letter, digit, `_` or `-`, such as `/help` or `/review ...`) never triggers retrieval, however long. It is still recorded in the scroll.
- Notes are not repeated: a note injected into a session is not injected again in the same epoch (see `scroll.dedup_reset_every_n_chunks`), **unless it was updated after it was injected**: then it comes once more, with its new text, and not again until it changes again.
- **Injection budget:** one hook injects at most `retrieval.max_inject_tokens` tokens (default 750, counted as 4 bytes a token, so 3000 bytes for the whole context). Notes go in best match first; a note that would not fit is skipped without being marked as injected. Before this cap a hook could inject up to 8 notes of up to 4 KB each (about 34 KB). A vector match must also score above `retrieval.score_floor` (unset: 0.60 for the local EmbeddingGemma model, 0.25 for Snowflake and 0.25 for a loopback llama-server, all measured; `evidence/t032-injection-floor.md`, `evidence/t045-score-floor-per-backend.md`), and a search starts from `retrieval.top_k` (5) notes. See [Configuration](Configuration.md).
- Query cache: the 256-entry query LRU lives in the long-running MCP server only. A hook is a new process each time, so it would never hit, and a disk cache would add writes to every prompt for nothing measurable.

## Hook latency (T019, 2026-11-26)

Release build, this machine (Windows 11), 500 notes, 30 runs each, wall time including process start:

| Run | median | p90 |
|---|---|---|
| `memb --version` (process start only) | 80 ms | 101 ms |
| hook with capture off (exits at once) | 74 ms | 93 ms |
| hook with capture on, short prompt (no retrieval) | 76 ms | 93 ms |
| hook with capture on, slash command | 73 ms | 92 ms |
| hook with capture on, 100+ character prompt (search plus dedup) | 74 ms | 95 ms |

Starting a 26 MB executable takes about 75 ms here (most of it Windows process creation and scanning), more than the whole hook, so the plan's "under 8 ms" cannot be shown for the process and is not claimed. What can be said: the hook's own work (capture, search of 500 notes, deduplication) is below the measurement noise of a few milliseconds, because every row is within about 6 ms of the others.

## Verification status

Verified here: the hook binary against synthetic payloads in each host's documented shape (`crates/memb/tests/hooks.rs`: capture, silence on stdout, every kill switch, secret and size rejection, exclusion directories, per-host retrieval output, deduplication, Antigravity transcript rules); the packaged files parse and name the packaged executable; `agy plugin validate --strict` accepts the Antigravity package; `claude plugin validate` (Claude Code 2.1.330) lists both hooks of the Cowork package and accepts its manifest with one warning about missing author details (it also prints marketplace-submission findings, which do not affect a local install).

Verified live (T013, see evidence/t013-hosts.md): Claude Desktop (Code tab) fires `UserPromptSubmit` and `Stop` from the installed plugin and memb stores both messages, and `MEMB_NO_MEMORY=1` stores nothing; Antigravity 1.5.15 fires `Stop` and memb stores the turn (the live run found and fixed two wrong assumptions: the transcript file name and the wrapped user text). Codex CLI 0.156.0 (T027, 2026-12-01): in a real model-driven session the packaged hooks fire after they are trusted; the first run found a wrong assumption (the quoted command path exits with code 1, fixed in 0.17.3), and with the fix one prompt and reply stores a scroll with both messages while the same run with `MEMB_NO_MEMORY=1` stores none (evidence/t013-hosts.md). Antigravity 1.5.20 (T050, 2026-12-01): the packaged MCP entry (`"command": "./server/memb.exe"`, `"cwd": "${PLUGIN_ROOT}"`) works as shipped: agy starts the server and lists its 10 tools after install, and a real model-driven `agy -p` turn called `search` and answered from the seeded note; in headless mode the call needs an allow rule (`--settings '{"permissions":{"allow":["mcp(memb_memb/search)"]}}'`), otherwise agy auto-denies it (evidence/t013-hosts.md). Not verified: Cowork as distinct from the Code tab. The Codex MCP entry was `"command": "memb.exe"` until 0.17.3, which Codex 0.156.0 on Windows could not start ("program not found"); T049 (0.17.4) found that Codex does not substitute `${PLUGIN_ROOT}` in a plugin MCP entry and starts the server in the session's working directory, but resolves a relative `cwd` against the plugin root, so the entry is now `"command": "./server/memb.exe", "cwd": "."`. With it the server connects with 10 tools and a real model-driven Codex turn called `search` and answered from the result (evidence/t013-hosts.md); the MCP server process does not inherit the environment of Codex, so a test that needs `MEMB_DATA_DIR` must put it in the entry's `env` (otherwise the server uses the default data directory). `scripts/smoke-packages.py` rejects a Codex hook command that starts with a quote and a Codex MCP entry in another form. For Antigravity, that the host runs the hook with the plugin root as its working directory (the Antigravity documentation says so and `hooks.json` sets no `cwd`; nobody has observed it, and the relative `server\memb.exe` path depends on it). Also for Antigravity, the MCP entry uses `"cwd": "${PLUGIN_ROOT}"` with a relative `command`; the plugin validator accepts it, but nobody has observed the host expanding that variable in `cwd` at run time (the Antigravity docs and its validator disagree about where `${PLUGIN_ROOT}` expands). Codex's plugin-root substitution was observed in the live run (T027), not only read from its open-source code. The original assembly kit's Codex TOML (`prompt_submit = [...]`) and Antigravity JSON (`UserPromptSubmit` strings) do not match either host's documented format and were not used.

## Manual route

To enable hooks without the plugin files, copy the entries from the package's hook file into the host's own configuration (`~/.codex/hooks.json`, `.agents/hooks.json` or `~/.gemini/config/hooks.json`, or Claude Code settings) and replace the plugin-root variable with the absolute path of `memb.exe`.
