# memberBerries (`memb`)

A Windows-first, local memory graph shared across assistants. Save a reviewed node in one client and recall it from another running under the same Windows account and data directory. On first run memb sets itself up (`%USERPROFILE%\.memberBerries\data`, a commented config, the daemon task) and turns on what it is for: chat capture through the host hooks and daily curation when `agy` or `codex` is found; the first run prints one notice saying what is on and how to turn each part off. Curation sends conversation text to that model and every proposal still waits for your approval. `memb config` changes settings, `memb setup` repairs or re-runs a step, `memb uninstall` removes everything. No network listener or API key is required.

## Get started

Use `memb.plugin` for Claude Cowork; no `.mcpb` is needed. Separate AGY and Codex archives remain available for those clients. Run `memb.exe web` for the local read-only [Memory Inspector](wiki/Inspector.md); the MCP App panel was dropped. See [installation and smoke tests](wiki/Install.md) for manual stdio setup and the verification status of each host. Native import is not implied by a working MCP runtime.

Start with a user-approved topic node, then add facts linked to a topic and claims linked to facts. Search, inspect, update, supersede or retract nodes in the one unified graph. Nodes live in pockets: the built-in Memory Pocket, and custom pockets an agent can create with forms of its own, each siloed with its own search. You stay in control: `MEMB_OFF=1` switches everything off, `MEMB_POCKETS=0` and `MEMB_POCKET_OFF=a,b` switch custom pockets off, and `memb pocket` and `memb form` manage pockets and forms from the command line (a deleted pocket goes to a trash that only you can empty); `memb doctor` checks every pocket and its vector index, and `memb uninstall` removes the pockets with everything else. See the [tool guide](wiki/Memory.md) for examples and privacy limits, and [Configuration](wiki/Configuration.md#switches-in-the-environment) for the switches.

## Build on Windows

```powershell
cargo test --workspace --locked
cargo build --release --locked
python -I scripts/package.py
```

Archives and checksums are written to `dist/`. Source and packaging cross-checks, design details, and troubleshooting are in the [wiki](wiki/Home.md). The [phase ledger](wiki/Phase-Coverage.md) records which original designs are shipped, replaced, or still open. The original phase folders are local inputs, not part of the release.
