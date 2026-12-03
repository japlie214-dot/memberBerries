# T062 P3: the pocket and form tools, and nodes of a custom form

Ticket: `memberberries/release/T062`, plan node B3 (phase P3 of evidence/design-pockets-forms.md revision 3, sections 4, 5, 7, 9 and 10).
Base: 580087a (P2, on build/memb after ad80a87 = 0.29.0). No version bump and no CHANGELOG entry: the parent decides when to release. Not pushed. T062 stays open (P4 to P7 remain).

## What P3 adds

| Where | What |
|---|---|
| `memb-core` | `Form` gains `Custom(CustomForm)`. A custom name is checked (`is_form_name`: `[a-z][a-z0-9_-]{0,31}`, never `topic`, `fact`, `claim` or `knowledge`) and interned once, so `Form` stays `Copy` and the 270 uses of it did not change; the table holds at most 256 names per process. `Form::from_name`, `Form::is_builtin`, serde as the plain name string (`knowledge` still reads as `fact`). |
| `memb-store/src/custom.rs` (new) | `remember_custom`, `update_custom`, `supersede_custom`: the caller passes a closure that checks the node against its form; it runs under the store lock, after the pocket's own rules (on, read-write, form attached), with a lookup of the pocket's own nodes (so an edge target is read in the same critical section and can never be in another pocket). The Memory Pocket refuses every one (`that form is not attached to this pocket`). The store does not depend on `memb-forms`. |
| `memb-store/src/pocket.rs` | `Store::delete_pocket` (exclusive admin lock; recount; `pocket changed: node count is N` on a stale count; trash of 16; rename to `pockets/.trash/<id>-<UTC timestamp>/`), `trash_entries`, `Store::usage` (nodes by status and by form), `Store::update_pocket_checked` (a change that sees the usage, under the pocket's lock, id and schema immutable), `Store::form_use` (attached or used, every pocket and every trashed pocket), create and update accept any valid form name (that the form exists is the caller's check), 32 forms attached at most. |
| `memb-store/src/lib.rs` | `retract` of a node of a custom form: refused while other nodes have edges to it (`node N has M dependent node(s); pass force_cascade=true`), `force_cascade` removes those edges and keeps the other nodes; `migrate_to_topic_id` refused for them. Nodes of a custom form are stored without the derived `kind` and `parents` copies (see deviations). |
| `memb/src/pockets.rs` (new) | The eight tools and the node writes of a custom form; the template renderer of `describe_form`; the scrubbing of every message that is not a fixed sentence. |
| `memb/src/main.rs`, `config.rs`, `setup.rs` | 18 tools; `remember`'s `form` is a plain string (any form attached to the pocket); `remember`, `update` and `supersede` route to `pockets.rs` when the form or the node is custom; `[pockets] allow_agent_create` and `allow_agent_delete` (default true; `memb config get/set`); fixed sentences; the server instructions and tool descriptions. |
| Docs and text | `wiki/Memory.md` (Forms, Pocket and form tools, tool reference), `wiki/Operations.md` (pockets, forms and the trash; failure rows), `wiki/Configuration.md`, `config.example.toml`, `README.md`, the plugin skill `packages/cowork/skills/memb/SKILL.md`, `scripts/smoke-packages.py` (18 tools). |

## The tools

| Tool | Gate and rules |
|---|---|
| `create_pocket` | `confirmed`; `pockets.allow_agent_create`; id rules, 16 pockets; `attach` names must be existing, not retired forms; title 80 and description 160 bytes, no control characters, no credentials. |
| `list_pockets` | read-only; the Memory Pocket first (`built_in`), each custom pocket with state `on`, `off` (no counts), `busy` or `damaged`, mode, `nodes` (all statuses: the number `delete_pocket` echoes) and `active`, attached forms, and the trash count. With `id`: nodes per form, limits. |
| `update_pocket` | `confirmed`; title, description, `enabled`, `mode`, `attach`, `detach`; `detach` refused while the pocket holds a node of that form (all statuses), checked under the pocket's lock; refuses the Memory Pocket. |
| `delete_pocket` | `confirmed`; `pockets.allow_agent_delete`; `id`, `confirm_id` (equal), `node_count` (equal to the live count, all statuses); moves to the trash, never purges. |
| `define_form` | `confirmed`; `pockets.allow_agent_create`; version 1; closed JSON definition; refuses built-in names. |
| `describe_form` | read-only; every form, or one form with its definition, the pockets using it and the template. The instruction is fenced and labelled untrusted and appears nowhere else. |
| `update_form` | `confirmed`; a full new definition (additive only, 32 versions) and/or `retired`; the reply lists the changes and every pocket the form is attached to. |
| `delete_form` | `confirmed`; `pockets.allow_agent_delete`; refused while attached, used (all statuses, trash included) or named as an edge target by another form. |

Nothing can change the Memory Pocket or a built-in form: every tool that names them answers `the Memory Pocket is built in and cannot be changed` or `built-in forms cannot be changed`.

## Command-to-result table

All runs: `CARGO_TARGET_DIR=C:\tmp\p3`, the real USERPROFILE and LOCALAPPDATA, every `MEMB_*` variable unset (except `MEMB_OLD_MEMB` where stated), temporary data folders, throwaway task name `MemberBerriesDaemon-test-*`. No real store, task or daemon was opened.

| Command | Result |
|---|---|
| `cargo test -p memb-core` | lib 21 passed; `form_names` 3 passed; `form_names_bound` 1 passed (the table of names stops at 256, a name already in it still resolves). |
| `cargo test -p memb-store --lib` | 58 passed, 1 ignored, including 8 new `admin_tests` (utc stamps; delete checks the count and moves the whole folder; a full trash; links where the pocket, the trash or `pockets/` should be, with nothing written through them; a held lock is busy and nothing is deleted; custom nodes through the caller's check, no `kind` or `parents` copy, retract rules, supersede refused through the built-in path, read-only; `form_use` over attached, used and trashed; the checked update). |
| `cargo test -p memb --test pocket_tools` | 7 passed on the real binary: the worked example of the design (define, create, describe, refused write naming the slot, additive update to version 2, writes with the default and a free label, 11 characters refused, bad enum, siloed search, update, refused delete_form and detach, retract with dependents refused and then forced, stale count, mismatched confirmation, move to the trash, the trash keeps the form in use, the id reusable); built-ins immutable by every tool; the owner's gates; `update_pocket` (attach, detach, retired, off, read-only, limits, shape); privacy; supersede on a custom form; the 18-tool list and annotations. |
| `MEMB_OLD_MEMB=C:\tmp\t0690\debug\memb.exe cargo test -p memb --test custom_form_compat --test pocket_compat -- --ignored` | 1 passed and 1 passed. A real 0.29.0 program read the Memory Pocket byte for byte after the new build had defined a form, created two pockets, written a node of the custom form and deleted a pocket; it searched and wrote a claim; pointed at the custom pocket's folder it refused the node as an error (the process kept answering, no node text in the reply); the new build then read the custom node and the older program's claim. |
| Negative controls (script in the session scratchpad, sources restored byte-identical afterwards, checked by hash) | M1 the Memory Pocket refusal removed from `update_pocket` and `delete_pocket`: `the_memory_pocket_and_the_built_in_forms_cannot_be_changed_by_any_tool` fails. M2 `confirm_id` no longer compared: `the_worked_example_of_the_design` fails. M3 the stale count no longer compared: `delete_checks_the_count_then_moves_the_whole_folder_to_the_trash` fails. M4 a link where the trash should be no longer refused: `delete_refuses_a_link_where_a_folder_should_be_and_writes_nothing_through_it` fails. M5 delete instead of move: `delete_checks_the_count_then_moves_the_whole_folder_to_the_trash` and `form_use_sees_attached_forms_nodes_and_the_trash` fail. M6 `delete_form` no longer asks whether the form is in use: `the_worked_example_of_the_design` and `replies_are_fixed_and_never_carry_a_path_node_text_or_a_query` fail. All six mutations were restored and the suites passed again. |
| `cargo test --workspace --offline --locked --no-fail-fast` (first run, before the test fixes) | 4 targets failed: `node_rename` (a reply key of mine was named with the old word; renamed before the second run), `stdio` (the expected tool list and the `form` enum, both changed on purpose), `memb-core --lib` (`fakt` is now a valid custom form name; the test asserts the new rule), `memb-rag --lib` (see "Load-sensitive tests"). |
| `cargo test --workspace --offline --locked --no-fail-fast` (second run) | 1 target failed: `form_rename`, because my documentation line named the old field in backticks (reworded; the two scans pass). |
| `cargo test --workspace --offline --locked --no-fail-fast` (third run, final tree before two clippy edits) | exit 0: 45 test programs ok, 438 passed, 0 failed, 31 ignored (the T072 models test did not stall). |
| `cargo test -p memb --test pocket_tools` after the two clippy edits | 7 passed. |
| `cargo clippy -p memb-core -p memb-store -p memb --all-targets` | exit 0; the two hints in the new `pockets.rs` (a `contains`, two identical `if` arms) were fixed afterwards; the other warnings are in code this ticket did not touch. |

## Deviations from the directive and the design

1. **A custom form has no derived `kind`.** The directive asked for a "safe derived `kind`" so an older binary could read a node of a custom form. It cannot: an older program reads the stored `form` first and refuses a value it does not know, so any value of `form` that names a custom form is unreadable to it whatever `kind` says. The design (section 4.2) already says a custom pocket is never opened by an older binary. So: a node of a custom form is stored without `kind` and without `parents`; the Memory Pocket takes built-in forms only (every custom-form write to it is refused), so its file stays readable; the rehearsal above shows a real 0.29.0 refusing a custom pocket as an error and leaving everything else intact.
2. **`FormName` is `CustomForm` inside `Form`**, interned and `Copy`, not a `String` newtype on `Node.form`. It changes no existing call site and no stored byte for the built-in forms. The cost is a process-wide table of at most 256 names (a damaged store cannot grow memory without bound).
3. **The write path of the built-in forms in custom pockets still uses the compiled validators**, as in P2 (their error sentences are pinned by tests); only custom forms go through `memb-forms`' check.
4. **`supersede` was built for custom forms** (the design says `supersedable` per form; the store had it for claims only): the form must say `supersedable: true`, the new node is of the same form, the old one becomes `superseded`.
5. **`retract` of a custom node has `force_cascade` only** (no migration): without it a node with dependents is refused; with it the dependents lose their edges to the node and stay.
6. **`detach` and `delete_form` count nodes of every status**, retracted ones included, so a pocket that ever held a node of a form can never detach or delete it until the pocket is deleted and the trash entry removed. This is the conservative reading of "holds a node of that form" and of "used (all statuses)".
7. **`delete_form` and `update_form` do not hold the pockets' locks together with the registry's for the whole call**: `delete_form` runs the scan inside the registry's write (registry lock, then admin lock, then one pocket lock at a time, as the design says); a node written between the scan and the removal in a pocket the scan has already passed is a window the design accepts (a pocket cannot gain a node of a form that is neither attached nor in the registry; attaching needs the registry lock).
8. **No `memb pocket` or `memb form` command yet** (P4): the trash is restored by hand until then (documented in Operations).
9. **A message that is not a fixed sentence is scrubbed**: quoted parts that are not a plain name become `?`, anything not printable ASCII becomes `?`, 300 characters at most. The names shown are form, field, slot and pocket names, which are charset-limited.
10. **`list_pockets` shows `nodes` for all statuses** (the number `delete_pocket` needs) next to `active`.

## Load-sensitive tests

`memb-rag --lib a_search_never_waits_for_the_vector_index_and_the_background_build_completes_it` failed once in the first full run (a 5.14 s first search against a 5 s bound) while the machine was compiling and testing other work; it is a wall-clock bound and P3 does not touch `memb-rag`. Alone it passed (11 s), and it passed in the second and third full runs.

## Not verified

- The real embedding model and service: the tests run with embeddings off (the embed-at-write path is P2's and is unchanged).
- Host checks (Claude desktop, Codex, Antigravity) and package rebuilds: the plugin skill text and the manifests were edited and `scripts/smoke-packages.py` expects 18 tools, but `scripts/package.py` and the smoke were not run.
- The older-binary matrix 0.21.0, 0.22.0 and 0.23.0 (P7): only a 0.29.0 build was rehearsed.
- The reply text an older program gives for a custom pocket was asserted to be an error without the node text; the exact sentence was not recorded.
- `pockets.allow_agent_*` read from `config.toml` at server start only (a change needs a new `memb mcp`); the kill-switch environment variables are P4.
- The racing cases (a writer racing a delete on Windows under the admin lock; a crash between the rename and the reply) are covered by design, not by a test of a real race: the held-lock test shows a busy pocket is not deleted.
- A trashed pocket is opened by `form_use` through `Store::open`, which may rewrite the trashed pocket's `kb.version`; its nodes are not changed.

## Final workspace run

The third full run (`cargo test --workspace --offline --locked --no-fail-fast`) was clean: exit 0, 45 test programs ok, 438 passed, 0 failed, 31 ignored. Two lint edits to `crates/memb/src/pockets.rs` followed (a `contains`, one merged `if`); `pocket_tools` was rerun after them (7 passed), the workspace was not run a fourth time.
