# T062 P4: the switches, the config keys and the owner's commands

Ticket: `memberberries/release/T062`, plan node B4 (phase P4 of evidence/design-pockets-forms.md revision 3, sections 9, 11 and 15).
Base: 19134d6 (P3, on build/memb after ad80a87 = 0.29.0). No version bump and no CHANGELOG entry: the parent decides when to release. Not pushed. T062 stays open (P5 to P7 remain).

## What P4 adds

| Where | What |
|---|---|
| `crates/memb/src/switches.rs` (new) | The owner's layer: `MEMB_OFF`, `MEMB_POCKETS`, `MEMB_POCKET_OFF` (environment) and `[pockets]` `enabled`, `off`, `read_only`, `allow_agent_create`, `allow_agent_delete` (config.toml). One fixed sentence per refusal, each naming the layer that caused it. `Switches::refresh` reads the environment and config.toml again on every call; a config that cannot be read or is not valid keeps the last values, so a broken edit never drops a switch. The Memory Pocket is never touched by a pocket switch. |
| `crates/memb/src/main.rs` | `Server::call` refreshes the switches, answers every tool with `memb is switched off by the environment (MEMB_OFF=1)` under `MEMB_OFF` (the server still starts and speaks the protocol; `tools/list` still answers), refuses the pocket and form tools under `MEMB_POCKETS=0` / `pockets.enabled = false` except `list_pockets` and `describe_form`, refuses `update_pocket` and `delete_pocket` for a pocket the owner switched off, and gates every node tool that names a pocket (built-in forms and custom forms alike) with the owner's off and read-only layers before the pocket's own record. `memb search`, `memb curate` and `memb routine run-now` refuse under `MEMB_OFF`; a running `memb daemon` checks it on each pass and does nothing, saying so once in its log. New commands `memb pocket` and `memb form`. |
| `crates/memb-scroll/src/lib.rs` | `is_memory_disabled` also answers true under `MEMB_OFF=1`, so the hook neither reads input nor opens a store, and `scroll_chunk_read` / `memb chunk read` refuse, exactly as with `MEMB_NO_MEMORY`. |
| `crates/memb/src/pocket_cli.rs` (new) | `memb pocket list`, `show`, `create`, `update`, `enable`, `disable`, `read-only`, `read-write`, `delete`, `trash`, `restore`, `purge`, `purge --expired`; `memb form list`, `show`, `define`, `update`, `retire`, `unretire`, `delete`. They run `pockets::call`, the same code as the tools, so the protections are the tools' (the Memory Pocket and the built-in forms cannot be touched, a delete echoes the id and the live node count, a form in use cannot be deleted). The owner is not limited by `allow_agent_*` and not by the switches (`Switches::owner`): these commands are how pockets are turned back on. `delete` and `form delete` need `--yes` or the typed id or name; `purge` needs the typed entry name (`expired` for `--expired`); no answer, or a wrong one, changes nothing. |
| `crates/memb/src/config.rs`, `setup.rs` | `pockets.enabled`, `pockets.off`, `pockets.read_only`, `pockets.trash_days` (1 to 3650, default 30); the lists take at most 16 valid custom pocket ids (the Memory Pocket, reserved names and anything that is not an id are refused with the key named and the value never repeated); all four are in `memb config list|get|set|unset`. `setup::edit_config_ids` is the one writer of the two lists (comments kept, whole file re-validated, nothing written when it is not valid). |
| `crates/memb-store/src/pocket.rs`, `kind.rs` | `Store::restore_pocket` (under the exclusive admin lock; refused for a name that is not an entry, a taken id, the 16-pocket limit, a damaged record), `Store::purge_trash_entry` (only a plain folder that `trash_entries` lists, under the admin lock; `remove_dir_all` does not follow a link out of the entry), `TrashEntry::deleted_ms` (from the stamp in the name), `Store::form_use_skipping` (a switched-off pocket is not read: its attached list still counts, and a pocket without the form attached makes the form count as in use), the new messages classified. |
| `crates/memb/src/pockets.rs` | `list_pockets` shows an owner-switched-off pocket as `off` with `off_reason` and no count (its record is read, its nodes are not), an owner-read-only pocket with `mode_reason`, and `custom_pockets_off` when custom pockets are off as a whole; `delete_form` skips switched-off pockets as above. |
| `crates/memb/src/diag.rs` | `memb doctor` lines `switches` (every switch and what sets it; a warning when everything or all custom pockets are off), `pockets` (counts of custom pockets and forms against their limits) and `pocket trash` (entries, size, how many are past `trash_days`, and the commands). Counts come from folder names and the registry: no pocket is opened. |
| Docs and text | `config.example.toml`, `wiki/Configuration.md` (four keys, a new "Switches in the environment" section), `wiki/Operations.md` (switches, `memb pocket`, `memb form`, the trash commands, the new refusal sentences), `wiki/Memory.md`, `wiki/Hooks.md`, `README.md`, the plugin skill `packages/cowork/skills/memb/SKILL.md`, the tool description of `list_pockets` and the server instructions, `wiki/Phase-Coverage.md` (row 33 corrected, row 34 added). |

## The switch model as built

| Switch | Layer | Effect |
|---|---|---|
| `MEMB_OFF=1` (exactly `1`) | environment of the process | every MCP tool answers one sentence; hooks, `memb search`, `memb curate`, `memb routine run-now` do nothing; a daemon started with it does nothing; the owner's commands (`config`, `pocket`, `form`, `doctor`, `uninstall`) still run |
| `MEMB_NO_MEMORY=1` | environment | unchanged: Memory Pocket capture, hook recall and scroll reads only; no tool is blocked and no pocket is touched (test: `memb_no_memory_keeps_its_narrow_meaning`) |
| `MEMB_POCKETS=0` / `pockets.enabled = false` | environment / config | custom pockets off: calls that name one, and `create_pocket`, `update_pocket`, `delete_pocket`, `define_form`, `update_form`, `delete_form`, are refused; `list_pockets` and `describe_form` answer and say so; the Memory Pocket works |
| `MEMB_POCKET_OFF=a,b` / `pockets.off = [..]` | environment / config | the named pockets are off: nothing in them is read, written or counted; an agent cannot update or delete one; `delete_form` treats a form as possibly in use while one is off |
| `pockets.read_only = [..]` | config | reads work, `remember`, `update`, `supersede`, `retract` refused naming the key |
| `allow_agent_create`, `allow_agent_delete` | config | now read again on every call (they were read at server start in P3); the owner's commands are not limited by them |
| a pocket's own `enabled` and `mode` (`update_pocket`) | the pocket's record | the second layer: refuses with its own sentence, and can never undo the owner's layer |

Refusal sentences (one per reason, fixed): `memb is switched off by the environment (MEMB_OFF=1)`, `custom pockets are switched off by the environment (MEMB_POCKETS=0)`, `custom pockets are switched off by the owner (config pockets.enabled)`, `that pocket is switched off by the environment (MEMB_POCKET_OFF)`, `that pocket is switched off by the owner (config pockets.off)`, `that pocket is read-only by the owner (config pockets.read_only)`.

## Command-to-result table

All runs: `CARGO_TARGET_DIR=C:\tmp\p4` (mutation runs in a copy of the tree with `C:\tmp\p4b`), the real USERPROFILE and LOCALAPPDATA, every `MEMB_*` variable unset except where a test sets it, temporary data folders, throwaway task name `MemberBerriesDaemon-test-*`. No real store, task or daemon was opened; `~/.memberBerries` was not read or written.

| Command | Result |
|---|---|
| `cargo test -p memb-store --lib pocket` and `kind` | restore (3 cases), purge (junction inside an entry; the target's file survives; other entries untouched), stamp parse round trip, `form_use_skipping`; the completeness scan `every_error_literal_in_the_store_source_has_a_kind` first failed on the new literal `no such trash entry` and passed after it was classified (NotFound) |
| `cargo test -p memb --bin memb config::` | 17 passed, including `the_pockets_switches_default_to_everything_on_and_are_checked` |
| `cargo test -p memb --test switches` | 11 passed (31 s; the daemon test waits out the daemon's 30 s start-up pause): `MEMB_OFF` answers all 13 probed tools with the one sentence and `tools/list` still lists 18; the same data without the switch is untouched; `MEMB_OFF` set to `0`, `true` or empty changes nothing; `MEMB_POCKETS=0`; `MEMB_POCKET_OFF`; the config layer read again on every call (off, read-only, `enabled = false`, `allow_agent_create`, a broken file keeps the last switches); a pocket's own switch; custom-form writes obey the same switches; `MEMB_NO_MEMORY` narrow; hook silent and no store opened; CLI readers and curator commands refuse; daemon says it is off once and does no routine or curation; privacy: no refusal carries a path, node text, a query, a credential or the user name (6 environment and config states, 9 probes each) |
| `cargo test -p memb --test pocket_cli` | 9 passed: create, list, show, update; the Memory Pocket refused by every owner command and `config.toml` untouched; disable, enable, read-only, read-write written to config with comments kept; delete echoes the count and needs the typed id, then moves to the trash; restore round trip with its nodes, a taken id refused, an ambiguous id refused, path tricks refused; purge needs the typed entry name; `purge --expired` removes only the back-dated entry; forms defined, shown, updated additively, retired, deleted (built-ins refused, in-use refused, typed name); the owner not held back by `allow_agent_*`, `MEMB_POCKETS`, `MEMB_POCKET_OFF`, `MEMB_OFF`; doctor lines |
| `cargo test -p memb --test node_rename` | first failed on a local variable of mine named with the old word (`note` in `pocket_cli.rs`); renamed; 3 passed |
| `cargo test --workspace --locked --offline --no-fail-fast` (first run) | 46 targets ok, 1 failed (that rename scan, above) |
| `cargo test --workspace --locked --offline --no-fail-fast` (final tree) | exit 0: 47 test programs ok, 468 passed, 0 failed, 31 ignored (`switches` 11, `pocket_cli` 9, `pocket_tools` 7, `pockets` 7, `setup` 30, `errors` 13, `hooks` 9, `memb-store` lib 63 + 1 ignored). The three timing tests that flaked once under load in P2 (`background_build`, the `stdio` store-busy test, a curator backend test) passed in both runs; the T072 models test did not stall. |
| `cargo clippy -p memb -p memb-store -p memb-scroll --all-targets` | exit 0; no warning in `switches.rs`, `pocket_cli.rs`, `pockets.rs` or the new store code (the warnings that remain are in code this ticket did not touch, for example `diag.rs:413`) |

## Mutate-then-fail controls

Run by `p4_mutate.py` in a copy of the tree (`C:\tmp\p4-mut`), never in the real one: each mutation breaks one protection, runs the test that must notice, and restores the file byte-identically (checked by hash). All 21 were caught.

| # | Mutation | Failing test |
|---|---|---|
| M1 | `MEMB_OFF` no longer refuses MCP tools | `memb_off_answers_every_tool_with_one_sentence_and_the_server_keeps_speaking` |
| M2 | `MEMB_OFF` no longer silences the hook | `memb_off_silences_the_hook_and_opens_no_store` |
| M3, M3b, M3c | `MEMB_OFF` no longer stops `memb search`, `memb curate`, `memb routine run-now` (one mutation each) | `memb_off_stops_the_cli_readers_and_the_curator_commands` |
| M4 | `MEMB_OFF` no longer stops the daemon | `memb_off_makes_the_daemon_do_nothing_and_say_so_once` |
| M5 | `MEMB_POCKETS=0` no longer turns custom pockets off | `memb_pockets_zero_turns_off_every_custom_pocket_and_only_those` |
| M6 | `MEMB_POCKET_OFF` no longer names pockets | `memb_pocket_off_names_the_pockets_and_the_rest_keep_working` |
| M7 | the owner layer is not read again per call | `the_owners_config_layer_is_read_again_on_every_call` |
| M8 | node tools (built-in forms) skip the owner switch | `the_owners_config_layer_is_read_again_on_every_call` |
| M9 | custom-form writes skip the owner switch | `a_write_of_a_custom_form_obeys_the_same_switches` |
| M10 | `update_pocket` and `delete_pocket` ignore a pocket the owner switched off | `memb_pocket_off_names_the_pockets_and_the_rest_keep_working` |
| M11 | `delete_form` reads switched-off pockets as usual | `memb_pocket_off_names_the_pockets_and_the_rest_keep_working` |
| M12 | delete and purge need no typed answer | `delete_echoes_the_count_needs_the_typed_id_and_moves_to_the_trash` |
| M13 | the Memory Pocket is not refused by the owner commands | `the_memory_pocket_cannot_be_changed_by_any_command` |
| M14 | restore ignores a taken id | `restore_brings_the_pocket_and_its_nodes_back_and_purge_needs_the_typed_name` |
| M15 | purge removes the whole trash | `restore_brings_the_pocket_and_its_nodes_back_and_purge_needs_the_typed_name` |
| M16 | `purge --expired` purges everything | `purge_expired_removes_only_entries_past_the_retention` |
| M17 | doctor lists no switches or pockets | `doctor_lists_the_switches_the_counts_and_the_trash` |
| M18 | the owner commands honour the agent limits | `the_owner_is_not_held_back_by_the_switches_that_limit_agents` |
| M19 | a broken config drops the switches | `the_owners_config_layer_is_read_again_on_every_call` |

## Deviations from the directive and the design

1. **Per-pocket config is two lists, not `[pockets.<id>]` tables.** The design (section 11) names `[pockets.<id>] enabled` and `mode`; the directive names `pockets.off`. `memb config set` splits a key at the last dot, so a dotted table per pocket would need a new parser and test; the lists `pockets.off` and `pockets.read_only` are plain keys of `[pockets]` and `memb pocket disable`, `enable`, `read-only`, `read-write` edit them. A pocket's own `enabled` and `mode` stay in its record (`update_pocket`), as the second layer.
2. **`update_pocket` on a pocket the owner switched off is refused**, where the design allowed changes to the pocket's own layer: the checked update counts the pocket's nodes under its lock, and "nothing in an off pocket is read or counted" came first. An agent cannot switch such a pocket on anyway.
3. **`delete_form` is refused while any pocket is switched off and does not have the form attached** (`form ... may be in use: pocket ... is switched off`), the conservative reading of "treat the form as in use, never its nodes". The owner switches the pocket on to look.
4. **The owner's commands ignore the agent limits and the switches** (the design is silent). `memb pocket`, `memb form`, `memb config`, `memb doctor` and `memb uninstall` run under `MEMB_OFF`; otherwise nothing could turn a pocket back on.
5. **The commands go beyond the design's list**: `create`, `update`, `show`, `delete` for pockets and `define`, `update`, `retire`, `unretire` for forms were added because the directive asked for full create, read, update and delete from the CLI; each is a thin call of the tool code.
6. **Read-only has no embedding backfill to refuse** (the design mentions it): custom pockets have no background build, so there is nothing to gate.
7. **The trash is never purged by memb**, as the design says; the "30-day expiry sweep" is the `memb doctor` line and `memb pocket purge --expired`.
8. **`memb search` honours `MEMB_OFF`; other CLI readers** (`memb web`, `memb mirror`, `memb revisions`, `memb rollback`, `memb proposals`, `memb inspect session`) **do not.** They are the owner's local tools and need an explicit command; `memb chunk read` stops (it shares `is_memory_disabled`).
9. **`MEMB_OFF` in a daemon is the daemon's own environment**: a daemon started before the variable was set keeps running; `curator.daemon_enabled = false` is the persistent switch.

## Finding for P7: an older program cannot read a config.toml that has a `[pockets]` table

Checked in the source of 0.29.0 (`git show ad80a87:crates/memb/src/config.rs`): `Config` has `deny_unknown_fields` and no `pockets` field, so 0.29.0, and every older program, refuses a config.toml that contains `[pockets]` (the MCP server stops, a hook skips, `memb config` fails). This began with P3 (the shipped `config.example.toml`, and so the file the first run generates, carries a `[pockets]` table) and P4 widens it: `memb pocket disable`, `enable`, `read-only`, `read-write` and `memb config set pockets.*` write the table into an existing file. It does not touch the Memory Pocket file, and nothing here reads or rewrites a running daemon's config (the 0.21.0 daemon, PID 13348, reads config.toml only at start). It is the one place where "a new program writes what an older one reads" does not hold. Options for P7, for the user to decide: keep `[pockets]` out of the generated first-run file and write the table only when an owner command or `memb config set pockets.*` needs it (the downgrade then fails only for someone who used pockets); or accept it and say in `memb setup` / the uninstall plan that a downgrade needs the `[pockets]` table removed. No change was made here.

## Not verified

- The real embedding model and service (the tests run with embeddings off; `MEMB_OFF` and the pocket switches do not touch embedding code).
- Host checks (Claude desktop, Codex, Antigravity): a host's process environment was not changed to set `MEMB_OFF`; the MCP server was driven over stdio with the variable set. Package rebuild, `scripts/package.py` and `scripts/smoke-packages.py` were not run.
- The older-binary matrix 0.21.0 to 0.23.0 (P7) was not run for P4.
- `memb pocket` and `memb form` were run against temporary profiles only, never an interactive terminal (stdin was always a pipe); the typed-confirmation prompt text goes to stderr.
- The owner commands open the Memory Pocket's store before running (a busy store makes `memb pocket enable` report busy although it does not need the store).
- `memb uninstall --also-env` and the "found, not set by memb" list do not yet name `MEMB_OFF`, `MEMB_POCKETS` or `MEMB_POCKET_OFF` (P5, with the uninstall plan).
- The 24 h and 48 h daemon runs and the real logon start (T014) are untouched: the daemon on this machine (PID 13348) and its task were not touched.
- No kb-qa audit: it is at the end of T062.
