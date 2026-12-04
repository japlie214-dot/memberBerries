# T062 P5: uninstall, doctor, node-level inspect, and the config an older memb can read (with T070)

Tickets: `memberberries/release/T062` plan node B5 (phase P5 of evidence/design-pockets-forms.md revision 3, section 15) and `memberberries/release/T070` (pocket introspection and the index/store check).
Base: 3c6f800 (P4, on build/memb). No version bump, no CHANGELOG entry, not pushed. T062 stays open (P6 deferred, P7 remains).

## What P5 adds

| Where | What |
|---|---|
| `config.example.toml`, `crates/memb/src/setup.rs` | The `[pockets]` table is **commented out** in the shipped example and so in the generated first-run config (every key documented at its default). `setup::OLDER_MEMB_CONFIG` is the one fixed sentence an owner command prints when it leaves a `[pockets]` table in config.toml (`memb pocket disable`/`enable`/`read-only`/`read-write`, `memb config set|unset pockets.<key>`). `drop_empty_table` removes the table when its last key is unset, so undoing the last switch gives back the file an older memb reads. `edit_config_ids` writes no empty list (it unsets the key instead) and returns whether the table is still there. |
| `crates/memb/src/setup.rs` (uninstall) | `OWN_ENTRIES` gained `pockets` (custom pockets and `.trash`) and `forms`; `--data-dir-too` therefore removes them from a data folder outside memb's folders and nothing else. The plan prints `with the data folder: N custom pockets, N in the pocket trash, N custom forms` (counts from folder names and the form registry; no pocket is opened; no names, no node text). `ALSO_ENV` (`MEMB_SCROLL_CAPTURE`, `MEMB_NO_MEMORY`, `MEMB_OFF`, `MEMB_POCKETS`, `MEMB_POCKET_OFF`) is what `--also-env` removes and what the "found, not set by memb" line names. Removal still goes through `safe_remove` and `guard`: a link inside `pockets\` is removed as a link, never followed. |
| `crates/memb-rag/src/lib.rs` | `index_health(store)` reads the saved vector sets and the nodes and returns, per set: built version, `current`, entries, `orphans` (saved vectors of no active node), `missing` (active nodes with no vector in the set), `pending` (active nodes with no saved document vector under that set's text recipe). `IndexHealth::disagrees` is true only for a set built at the store's current version that has an orphan or a missing node: a set that is only older is "behind", which every write causes. Reads only, never embeds. |
| `crates/memb-embed/src/lib.rs` | `clear_hot_sets` drops the saved hot sets (derived data); the document vectors stay (content-keyed), so a rebuild embeds nothing already saved. |
| `crates/memb/src/diag.rs` | `memb doctor`: one `pocket <id>` line per custom pocket (state, mode and `(owner)`, active of total nodes, attached forms, KiB, index state); a pocket the owner switched off, or whose own `enabled` is false, is not opened; busy is a warning (3 s patience), an unopenable or unreadable one is `FAIL`. The index sentence is one of four fixed ones (not built yet, behind the store, in sync, disagree with the fix). The Memory Pocket's `vector index` line uses the same function; its fix text says it is built again at the next change (no command edits the Memory Pocket). `Check.name` became a `Cow` so a line can carry the pocket id. |
| `crates/memb/src/pocket_cli.rs` | `memb pocket reindex <id>` (the existing rebuild path did not exist for pockets, so this is the fix hint): drops that pocket's saved sets only; the Memory Pocket is refused like every owner command. |
| `crates/memb-store/src/shape.rs` (new), `pocket.rs` | `shape_of(nodes)`: labels in use, form-to-form arrows (direction aware, `both` is two arrows), property keys with value types, roots (arrows end, none out) and hubs (most arrows), lists capped at 20 and anchors at 5, active nodes and active peers only. `PocketUsage` gained `by_status`, `edges`, `last_write_ms`; `Store::shape()`. |
| `crates/memb/src/pockets.rs` | `list_pockets` rows: `by_status`, `by_form`, `edges`, `last_write_ms`, `size` (a class, never bytes or a path); the detail view adds `shape` and `vectors` for custom pockets and the Memory Pocket. A switched-off pocket still shows none of it. |
| `crates/memb/src/main.rs` | `memb inspect node <id> [--pocket <id>]` (the owner's twin of the `inspect` tool; readable even for a pocket the owner switched off; fixed sentences, no path); the `list_pockets` tool description. The `inspect` tool already took `pocket` (P2) and shows `form`, `form_version`, `pocket`, `edges`, `properties` for a custom node; a test now pins this and the unchanged Memory Pocket key set. |
| Docs and text | `README.md`, `wiki/Configuration.md` (the `[pockets]` table and older programs), `wiki/Operations.md` (per-pocket doctor lines, reindex, uninstall, config and older programs, `memb inspect node`), `wiki/Memory.md` (list_pockets sections), `wiki/Install.md` (uninstall), `wiki/Phase-Coverage.md` (row 35; row 34 no longer lists the P5 items as open), plugin skill `packages/cowork/skills/memb/SKILL.md`. |

## Decision recorded (user rule: new binaries write what old binaries can read)

0.29.0 and older refuse a config.toml with a `[pockets]` table (`deny_unknown_fields`). Therefore the generated first-run file and the example keep the table as comments, and the table is written only by an owner command that needs a value in it, which says so in one sentence. The Memory Pocket file and the embedding store are untouched.

## Command-to-result table

All runs: `CARGO_TARGET_DIR=C:\tmp\p5` (mutation runs in a copy of the tree with `C:\tmp\p5b`), real USERPROFILE and LOCALAPPDATA, every `MEMB_*` variable unset except where a test sets it, temporary profiles and data folders, throwaway task names (`MemberBerriesDaemon-test-*`). No real store, task or daemon was opened; `~/.memberBerries`, PID 13348 and the task `MemberBerriesDaemon` were not touched. The uninstall tests run with `MEMB_FAKE_USER_ENV` (a file stands in for the user environment) and `MEMB_NO_TASK_SETUP`/`MEMB_NO_TASK_START`.

| Command | Result |
|---|---|
| `cargo test -p memb-store --lib shape` | 6 passed (status and form counts, active-only edges, ranked labels, property types, roots and hubs, direction, list caps) |
| `cargo test -p memb-rag --lib index_health` | 1 passed (no sets; orphan 99 and missing node 4 and two pending; only behind is not a disagreement; the edge-recipe set is read with its own text; `clear_hot_sets` keeps the document vectors) |
| `cargo test -p memb --bin memb setup::` (44 with diag and config) | passed, including `the_generated_config_and_the_example_have_no_active_pockets_table` and `an_empty_table_is_dropped_and_one_with_a_setting_or_none_is_left_alone` (CRLF kept) |
| `cargo test -p memb --test pocket_health` | 8 passed, 1 ignored (the real older-binary one, below): config table written only when needed, the sentence, the table removed again and the file back to exactly what it was; the example documents all six keys commented out; doctor line per pocket, behind is info, disagreement is a warning with the fix, reindex clears it and keeps the nodes, Memory Pocket and unknown pocket refused; the Memory Pocket line; off pocket not opened, busy pocket warns; list_pockets rows and detail sections, no path or `.redb` in any reply; off pocket shows no counts, shape or vectors; inspect of a custom node (form, edges, properties) and the unchanged Memory Pocket key set, `memb inspect node` with fixed sentences and no path |
| `cargo test -p memb --test setup` (new cases) | 4 new passed: the first-run config has no active `[pockets]` table; the plan counts 1 pocket, 1 trash entry, 1 form (no names), the dry run changes nothing, a junction inside `pockets\` is removed as a link and its target (a victim folder) is byte-identical; a data folder outside memb's folders loses `pockets`, `forms`, `memory.redb` with `--data-dir-too` and keeps `other.txt` and `mine\keep.txt`; `--also-env` removes all five variables and not `UNRELATED` or `MEMB_OTHER`, and nothing without the flag. The two older uninstall tests still pass. |
| `MEMB_OLD_MEMB=C:\tmp\t0690\debug\memb.exe` (a real 0.29.0) `cargo test -p memb --test setup -- --ignored a_real_older` | 1 passed: 0.29.0 `memb config list` exit 0 on the config a fresh first run of this build wrote (`embeddings.auto_download = true`), and its `memb doctor` exit 0 |
| same binary, `cargo test -p memb --test pocket_health -- --ignored` | 1 passed: 0.29.0 reads the shipped example, **refuses** the config after `memb pocket disable lab` (the reason for the rule), reads it again after `memb pocket enable lab` |
| `cargo test --workspace --locked --offline --no-fail-fast` | 48 test programs, 488 passed, 1 failed, 33 ignored (see Flake) |

## Flake (reported, not silently retried)

`memb-embed` `service::tests::a_service_answers_pings_and_embeddings_errors_and_many_clients_at_once` failed once in the workspace run at `service.rs:228`: `left: Err(Failed("the embedding service did not answer in time"))`, `right: Err(NotRunning)`. The first `call` of the test expects "not running" within 1 s on a fresh pipe name; under the load of the parallel workspace run (the machine was also compiling) the pipe probe timed out instead. It is the same family as the timing tests that flaked once under load in P2. P5 changed nothing in that file (the only change in `memb-embed` is the new `clear_hot_sets` in `lib.rs`). Run alone 10 times it passed 10 of 10. I did not edit the test or re-run the workspace to make it green; the failing line and cause are recorded here.

## Mutate-then-fail controls

Run by `p5_mutate.py` in a copy of the tree (`C:\tmp\p5-mut`), never in the real one: each mutation breaks one protection, runs the tests that must notice, restores the file and checks the hash. A mutation counts as caught when a test fails (a compile error does not count).

| # | Mutation | Failing test |
|---|---|---|
| M1 | owner commands stop saying an older memb will refuse the table | `owner_commands_write_the_pockets_table_only_when_a_value_needs_it_say_so_and_take_it_out_again` |
| M2 | an empty list is written and the table stays | `owner_commands_write_the_pockets_table_only_when_a_value_needs_it_say_so_and_take_it_out_again` |
| M3 | the shipped example has an active [pockets] table | `the_shipped_example_has_no_pockets_table_and_documents_every_key_commented_out`, `the_first_run_config_keeps_the_pockets_table_commented_out_so_an_older_memb_still_reads_it`, `setup::tests::the_generated_config_and_the_example_have_no_active_pockets_table` |
| M4 | pockets is not one of memb's own entries (a custom data folder keeps its pockets) | `a_data_folder_outside_memb_folders_loses_its_pockets_and_forms_with_the_flag_and_keeps_other_files` |
| M5 | --also-env forgets the switch variables | `also_env_removes_the_switch_variables_memb_reads_and_the_plan_names_all_five` |
| M6 | the plan stops listing pockets, trash and forms | `uninstall_lists_the_pockets_forms_and_trash_that_go_with_the_data_folder_and_follows_no_link` |
| M7 | doctor never flags an index that disagrees with its store | `the_memory_pocket_index_line_warns_on_a_disagreement_and_says_how_it_is_built_again`, `doctor_has_one_line_per_pocket_and_warns_when_the_saved_index_and_the_store_disagree_and_reindex_clears_it` |
| M8 | orphan vectors counted the wrong way round | `tests::index_health_compares_the_saved_sets_with_the_nodes_and_never_embeds`, `doctor_has_one_line_per_pocket_and_warns_when_the_saved_index_and_the_store_disagree_and_reindex_clears_it` |
| M9 | an index only behind the store is called a disagreement | `tests::index_health_compares_the_saved_sets_with_the_nodes_and_never_embeds`, `doctor_has_one_line_per_pocket_and_warns_when_the_saved_index_and_the_store_disagree_and_reindex_clears_it` |
| M10 | the shape counts retracted and superseded nodes | `shape::tests::only_edges_between_active_nodes_count_and_labels_are_ranked_by_use`, `shape::tests::counts_by_status_and_form_and_the_latest_write`, `shape::tests::property_keys_carry_their_value_types_and_only_active_nodes_count`, `shape::tests::roots_are_where_arrows_end_and_hubs_have_the_most_arrows` |
| M11 | a switched-off pocket is read for its shape | `a_pocket_the_owner_switched_off_shows_no_counts_and_no_shape` |
| M12 | reindex drops nothing | `doctor_has_one_line_per_pocket_and_warns_when_the_saved_index_and_the_store_disagree_and_reindex_clears_it`, `tests::index_health_compares_the_saved_sets_with_the_nodes_and_never_embeds` |
| M13 | memb inspect node ignores --pocket | `inspect_shows_the_form_and_the_edges_of_a_custom_node_and_the_memory_reply_is_unchanged` |
| M14 | doctor opens a pocket the owner switched off | `a_pocket_the_owner_switched_off_is_not_opened_by_doctor_and_a_busy_one_is_a_warning` |
| M15 | the empty [pockets] table is never removed | `setup::tests::an_empty_table_is_dropped_and_one_with_a_setting_or_none_is_left_alone`, `setup::tests::the_generated_config_and_the_example_have_no_active_pockets_table`, `owner_commands_write_the_pockets_table_only_when_a_value_needs_it_say_so_and_take_it_out_again` |

All 15 caught; every file restored byte-identically (hash checked). They ran in a copy of the tree, never in the real one: `C:	mp\p5-mut`.

## Deviations from the directive and the design

1. **`memb pocket reindex <id>` is new.** The design had no reindex; the doctor fix hint needed a command that exists. It only drops derived data and refuses the Memory Pocket.
2. **No fix command for the Memory Pocket index.** Every owner command refuses the Memory Pocket by design; its doctor line says the index is built again at the next change.
3. **Index "disagrees" only for a set at the current version.** A set older than the store is reported as "behind" (information), because every write makes sets older until the next background build; calling that a fault would warn on every healthy store.
4. **Uninstall counts pockets, trash entries and forms, not nodes** (design example: "412 nodes"): counting nodes would open every pocket store during a dry run. Counts come from folder names and the registry.
5. **`memb inspect node` is the owner's node command**; `memb inspect session` is unchanged. The `inspect` tool needed no change.
6. **The generated config no longer carries an active `[pockets]` table** (the P4 finding, decided by the user rule), so `config.example.toml` no longer parses to documents with that table; `Config::default` is unchanged (the example parses to the defaults, as before).
7. **Edge-consistency doctor lines** (a record whose `edges` and `parents` disagree) and the "pocket folder outside the data folder" warning from design section 15 were not built: `parents` is derived from `edges` on every write, and `pockets\` and `forms\` are always inside the data folder.

## T070 acceptance

The overview and detail sections and the doctor check are built and tested as listed above; vocabulary is node/nodes in the replies. Not met in full: the original T070 text also names "edge-label transitions" in a stronger sense than counts (the arrows are counts per form pair and label; no sequence analysis), so the ticket is ticked item by item and moved to verify by the parent after the kb-qa pass at the end of T062.

## Not verified

- The real embedding model and service: the index tests use forged hot sets and cached vectors, with embeddings off. `index_health` was not run against an index a real model built.
- `memb pocket reindex` against a pocket held open by a running `memb mcp` (the next search rebuilds it; a running server's in-process copy is replaced at its next change, not observed here).
- `memb uninstall` against the real data, task or hosts: only temp profiles with a fake user environment and no scheduler (`MEMB_NO_TASK_SETUP`), so the Task Scheduler and Windows user-variable code paths for the new variables were exercised through the file stand-in only.
- The older-binary matrix 0.21.0 to 0.23.0 (P7): only 0.29.0 was used here.
- Host checks, package rebuild, `scripts/smoke-packages.py`.
- The 24 h and 48 h daemon runs and the real logon start (T014).
- No kb-qa audit: it is at the end of T062.

## Follow-up after kb-qa C088: anchor titles are bounded (2026-12-04)

kb-qa flagged the root and hub titles in the `list_pockets` detail view as node text. Decision (the owner): keep them, bounded.

| Change | Where |
|---|---|
| A root or hub title is cut to 60 characters on one line, `…` when cut (the cut of a peer title in a search outline, `search_view::excerpt`) | `crates/memb/src/pockets.rs` `anchor_json` |
| At most 5 roots and 5 hubs (`ANCHORS_MAX`, already 5 in the store) | `crates/memb-store/src/shape.rs` |
| A switched-off pocket shows no shape, no titles | unchanged, now asserted |
| Docs: Memory.md, Operations.md, the tool description, CHANGELOG 0.30.0 | wiki, `main.rs`, CHANGELOG |

| Command | Result |
|---|---|
| `cargo test -p memb --test pocket_health` | 9 passed, 1 ignored (needs `MEMB_OLD_MEMB`) |
| `cargo test -p memb-store --lib -- shape::` | 6 passed |
| `cargo test -p memb --test stdio --test pocket_tools --test pocket_health` | 12, 7, 9 passed |
| node_rename and form_rename scans | 2 and 3 passed |
| `cargo test --workspace --locked --offline --no-fail-fast` | exit 0, 491 passed, 0 failed, 33 ignored, no flaky test |

New test `root_and_hub_titles_are_cut_at_sixty_characters_and_at_most_five_of_each_are_listed` (eight 100-character root titles, two pointer nodes), and the switched-off test now asserts that no title or `roots`/`hubs` key is in either reply.

Negative controls (mutate a copy in place, see it fail, restore, hash checked):
1. `anchor_json` emits the whole title: the new test fails (assert at the 60-character check).
2. `ANCHORS_MAX` 5 to 50: the new test fails (assert on the number of roots).
