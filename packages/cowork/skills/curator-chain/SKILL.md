---
name: curator-chain
description: How to choose and set the models that curate memb's memories (the curator's chain, its fallbacks, curator.cli_command). Use before setting or changing the curator model, when curation does nothing or fails, or when memb doctor says that a model gets one prompt like an API.
---

memb's curator is an **agent that memb starts itself**: a coding program that is installed and signed in on this machine. memb gives it the conversations, its curator tools and nothing else, and waits. You only name the program and the model.

**The rule.** The command begins with the program itself, `claude` or `opencode`. No script around it, no `cmd /C`, `npx` or `python`, no call to a web API, no API key. memb goes by that first word: behind a wrapper the model still answers, but it gets one prompt like an API, cannot search the memories, and has none of memb's limits.

**Set it up**
1. `memb config list` shows the chain now (`curator.cli_command`, then `curator.fallback_command`, `_2` and `_3`). It belongs to this machine. Change only what the user asked for.
2. See what is installed (`claude --version`, `opencode --version`). If a program needs a sign-in, the user does that.
3. Set each place. The value is one argument, in quotes:

   | Program | Command | Runs as |
   |---|---|---|
   | Claude Code | `claude -p --model claude-haiku-5-5 --effort medium` | agent |
   | opencode 1 | `opencode run --pure --print-logs --format json --variant high -m <provider/model>` | agent |
   | opencode 2 | `opencode run --standalone --print-logs --format json -m <provider/model>#high` | agent |
   | Codex, Antigravity (`agy`) | the full commands are in `config.example.toml` and the wiki page Configuration | one prompt; memb cannot run them as agents yet |

   ```
   memb config set curator.cli_command "claude -p --model claude-haiku-5-5 --effort medium"
   ```

   The answer lists the chain and says for each model whether it runs as an agent. A line with `CHECK` says what to change.
4. `memb curate --test` lets every model of the chain curate a made-up chat. "worked as an agent" is what you want to see. It uses a little of their quota, and sends or changes none of the user's memories. It can take a few minutes, so run it in the background.

**Good to know**
- memb adds what it needs to the command: its tools, the limits and the way the answer comes back (no `--input-format`, `--output-format` or the like). Of a `claude` command it keeps only `--model`, `--effort` and `--fallback-model`. Do not start `memb mcp --curator` yourself.
- opencode's own free models (`opencode/...-free`) do not work: opencode serves them only while its built-in tools are on, and memb switches those off to keep the user's chats safe. Choose another model; do not loosen memb's limits for it.
- The next model is tried only when one fails or its quota is used up.
- Leave `curator.protocol` at `agentic`; `text` makes every model answer one prompt.
- The daemon reads the setting at its next run. If `memb` is not on the search path, it is in `~/.memberBerries/bin`.
