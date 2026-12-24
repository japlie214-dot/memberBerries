# memberBerries (`memb`)

A local memory graph shared across assistants, made for Windows first and also running on Linux. Save a node in one client and recall it from another running under the same account and data directory. On first run memb sets itself up (`%USERPROFILE%\.memberBerries\data`, a commented config, the daemon task) and turns on what it is for: chat capture through the host hooks and daily curation when `agy` or `codex` is found; the first run prints one notice saying what is on and how to turn each part off. Curation sends conversation text to that model and every proposal still waits for your approval. `memb config` changes settings, `memb setup` repairs or re-runs a step, `memb uninstall` removes everything. No network listener or API key is required.

## Get started

Use `memb.plugin` for Claude Cowork; no `.mcpb` is needed. Separate AGY and Codex archives remain available for those clients. Run `memb.exe web` for the local [Memory Inspector](wiki/Inspector.md); the MCP App panel was dropped. See [installation and smoke tests](wiki/Install.md) for manual stdio setup and the verification status of each host. Native import is not implied by a working MCP runtime.

**Claude Code (plugin marketplace).** This repository is a Claude Code plugin marketplace named `memberberries`; each release publishes the plugin as a GitHub release asset and points the marketplace at it, so Claude Code can install and update it:

```powershell
claude plugin marketplace add japlie214-dot/memberBerries
claude plugin install memb@memberberries
```

Update to the newest release with `claude plugin update memb@memberberries` (or `/plugin marketplace update memberberries` inside a session). To receive updates in the background, open `/plugin`, choose Marketplaces, select `memberberries` and turn on auto-update (that switch is the user's; a marketplace cannot set it). `claude plugin details memb` shows what was loaded and `claude mcp list` should show the `memb` server as Connected. A release is made by pushing a tag `vX.Y.Z`: the Release workflow builds the packages from that commit, fails unless the tag, `plugin.json` and `marketplace.json` agree on the version, uploads `memb.plugin`, `memb-X.Y.Z.zip` (the same bytes, which the marketplace entry downloads), the AGY and Codex archives, the Linux package `memb-X.Y.Z-linux-x64.zip` and `SHA256SUMS.txt`, and commits the new `.claude-plugin/marketplace.json`. `memb.plugin` stays the file for Claude Desktop. Checked with the published v0.40.0 release in a throwaway Claude Code profile: `marketplace add` from GitHub, `install` (the sha-pinned archive downloads) and the memb server shows Connected. Not yet checked: `claude plugin update` picking up a later release, which needs a second tag.

Start with a topic node, then add facts linked to a topic and claims linked to facts. Search, inspect, update, supersede or retract nodes in the one unified graph. Nodes live in pockets: the built-in Memory Pocket, and custom pockets an agent can create with forms of its own, each siloed with its own search. You stay in control: `MEMB_OFF=1` switches everything off, `MEMB_POCKETS=0` and `MEMB_POCKET_OFF=a,b` switch custom pockets off, and `memb pocket` and `memb form` manage pockets and forms from the command line (a deleted pocket goes to a trash that only you can empty); `memb doctor` checks every pocket and its vector index, and `memb uninstall` removes the pockets with everything else. The daemon makes a backup every week and keeps 24; `memb export` and `memb import` take a pocket to another machine and bring two copies together ([how](wiki/Operations.md#export-import-and-backups-0620)). See the [tool guide](wiki/Memory.md) for examples and privacy limits, and [Configuration](wiki/Configuration.md#switches-in-the-environment) for the switches.

**Linux (x86-64).** The same plugin is `memb-linux` in that marketplace, from the first release that carries it:

```bash
claude plugin marketplace add japlie214-dot/memberBerries
claude plugin install memb-linux@memberberries
```

Data is in `~/.memberBerries`, and the daemon is a systemd user service. See [Linux](wiki/Install.md#linux) for a build of your own and what differs.

## Build on Windows

```powershell
cargo test --workspace --locked
cargo build --release --locked
python -I scripts/package.py
```

Archives and checksums are written to `dist/`. Source and packaging cross-checks, design details, and troubleshooting are in the [wiki](wiki/Home.md). The [phase ledger](wiki/Phase-Coverage.md) records which original designs are shipped, replaced, or still open. The original phase folders are local inputs, not part of the release.
