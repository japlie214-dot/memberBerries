---
name: curator-chain
description: How to choose and set the models that curate memb's memories (the curator's chain, its fallbacks, curator.cli_command). Use before setting or changing the curator model, when curation does nothing or fails, or when memb doctor says that a model does not curate.
---

memb's curator is an **agent that memb starts itself**: a coding program that is installed and signed in on this machine. memb gives it the conversations and its curator tools, switches off the program's own tools and the user's plugins, hooks, skills and MCP servers as far as it can, and goes by what the agent did with memb's tools. Nothing is read from its answer. You only name the program and the model.

**The rule.** The command begins with the program itself: `claude`, `opencode`, `agy` or `codex`. No script around it, no `cmd /C`, `npx` or `python`, no call to a web API, no API key. memb goes by that first word: behind a wrapper it cannot give the program its tools, and it does not curate.

**Set it up**
1. `memb config list` shows the chain now (`curator.cli_command`, then `curator.fallback_command`, `_2` and `_3`). It belongs to this machine. Change only what the user asked for.
2. See what is installed (`claude --version`, `opencode --version`). If a program needs a sign-in, the user does that.
3. Set each place. The value is one argument, in quotes:

   | Program | Command |
   |---|---|
   | Claude Code | `claude -p --model claude-haiku-5-5 --effort medium` |
   | opencode 1 | `opencode run --pure --print-logs --format json --variant high -m <provider/model>` |
   | opencode 2 | `opencode run --standalone --print-logs --format json -m <provider/model>#high` |
   | Antigravity | `agy --model gemini-4-hydrogen-medium` |
   | Codex | the full command is in `config.example.toml` |

   ```
   memb config set curator.cli_command "claude -p --model claude-haiku-5-5 --effort medium"
   ```

   The answer lists the chain and says of each model whether it curates. A line with `CHECK` says what to change.
4. `memb curate --test` lets every model of the chain curate a made-up chat. "worked as an agent" is what you want to see. agy and Codex work as agents since 0.70.0 and were built from their documentation: try them before you rely on them. The test uses a little of their quota, and sends or changes none of the user's memories. It can take a few minutes, so run it in the background.

**Good to know**
- memb adds what it needs to the command: its tools, the limits and the way the answer comes back (no `--input-format`, `--output-format` or the like). Of a `claude` command it keeps only `--model`, `--effort` and `--fallback-model`, of an `agy` command `--model` and `--effort`. Do not start `memb mcp --curator` yourself.
- opencode's own free models (`opencode/...-free`) work when the command names one with `-m`. The curator reads the user's chats, and some of these models collect what they are sent: look the model up at https://opencode.ai/docs/zen/ and tell the user before you set it.
- The next model gets what the one before it left: when it failed, its quota was used up, or it ended too early.
- `curator.protocol` has no effect any more; `memb config unset curator.protocol` removes it.
- The daemon reads the setting at its next run. If `memb` is not on the search path, it is in `~/.memberBerries/bin`.
