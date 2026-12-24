# memberBerries Wiki

The pages are written for Windows; [Linux](Install.md#linux) lists what differs there.

- [Configuration](Configuration.md): the optional `config.toml`, every setting, ranges and defaults.
- [Operations](Operations.md): the daemon, Obsidian mirror, revision history and rollback.
- [Hooks](Hooks.md): chat capture and retrieval (on by default) for Claude Code, Codex and Antigravity.
- [Read-only inspector](Inspector.md): the local read-only web viewer (`memb.exe web`).
- [Install and verify](Install.md): choose the package for your client and test cross-client recall.
- [Using memory](Memory.md): the unified graph, tool arguments and repeatable examples.
- [Internals](Architecture.md): process and transaction model, ranking, privacy and failure handling.
- [Phase coverage](Phase-Coverage.md): the record of what survived from the original designs, what was replaced, and what remains open.

A package can pass archive and protocol tests without passing native import. Consult the [verification matrix](Install.md#verification-matrix) before treating an integration as supported.
