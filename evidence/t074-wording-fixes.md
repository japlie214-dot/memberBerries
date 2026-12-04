# T074: wording fixes from the live plugin test (0.30.2)

Ticket: `memberberries/release/T074`. Source: the Claude Desktop plugin test of 0.30.1 on 2026-12-04 (session "Test memb 0.30.1 plugin in Claude Desktop"), which found four replies that did not meet the voice of the project. Only sentences and documentation change.

## Changes, old to new

| # | Where | Old | New |
|---|---|---|---|
| 1 | `define_form`, `update_form`, `memb form define` (any closed-JSON failure) | `the form definition is not valid: it must be a JSON object of the documented shape (describe_form shows the built-in forms as examples)` | `the form definition is not valid: <place>: <finding>. describe_form on topic, fact or claim shows complete definitions as examples` |
| 1a | place | none | `the definition`, `fields[2] "price"`, `edges[0] "basis" `label``, `the definition `title`` |
| 1b | finding: unknown key | none | `unknown key `colour`; allowed keys: schema, name, instruction, title, desc, fields, extra_properties, edges, hygiene, supersedable, retract` |
| 1c | finding: missing key | none | `missing key `name`` |
| 1d | finding: wrong type | none | `` `max_bytes` must be a non-negative whole number, found a string`` (also `true or false`, `a number`, `a string`, `a list of strings`, `an object`) |
| 1e | finding: value not allowed | none | `` `type` is `blob`; it must be one of: string, text, integer, number, boolean, enum, list`` |
| 1f | finding: not an object | none | `must be an object, found a list` |
| 1g | anything the walk cannot place (a number out of range for its type) | none | the parser's own words, every quoted value hidden unless it is a plain name or number |
| 2 | `define_form` with `retract: "builtin"` | `retract "builtin" is reserved for the built-in forms` | `retract "builtin" is reserved for the built-in forms: use "no_dependents" or leave retract out` |
| 2a | `define_form` tool description, `wiki/Memory.md`, Cowork skill | `retract` listed without its values | every key of the definition, `retract`: `no_dependents` (default, leave it out) or `builtin` (reserved) and what `no_dependents` does |
| 3 | empty title | `title must not be empty` | `title is empty: it must be 1 to 160 UTF-8 bytes on a single line` |
| 3a | title with a line break | `title must be a single line` | `title has a line break or control character: it must be a single line of 1 to 160 UTF-8 bytes` |
| 3b | long title | `title is too long; shorten it (160 UTF-8 bytes at most)` | `title is too long: 160 UTF-8 bytes at most; shorten it` |
| 3c | empty desc | `desc must not be empty` | `desc is empty: it must be 1 to 4096 UTF-8 bytes` |
| 3d | long desc | `desc is too long; shorten it or split the node (4096 UTF-8 bytes at most)` | `desc is too long: 4096 UTF-8 bytes at most; shorten it or split the node` |
| 3e | control characters in desc | `desc contains control characters` | `desc contains control characters: only line breaks and tabs are allowed` |
| 3f | large properties | `properties are too large` | `properties are too large: 4096 bytes of JSON at most` |
| 3g | empty query | `query must not be empty` | `query is empty: it must be 1 to 512 bytes` |
| 3h | long query | `query is too long (512 bytes at most)` | `query is too long: 512 bytes at most; shorten it` |
| 3i | custom form with its own lower title or desc limit (a defect found on the way) | the sentence always said 160 and 4096, whatever the form's limit | the form's own number, for example `title is too long: 120 UTF-8 bytes at most; shorten it` |
| 4 | `search` tool description | `no such line means complete. 0 matches says how many nodes the pocket holds.` | `no such line means complete, a reply that finds nothing included. 0 matches says how many nodes the pocket holds.` |
| 4a | `wiki/Memory.md`, Cowork skill | the first already said a search that finds nothing is complete | the skill says so too |

## Fix 4: why documentation and a test, not a new field or new words

The report said a zero-match reply "carries neither field". The code already does the contract: `View::text` writes the `PARTIAL ·` lines before the empty sentence, and `View::json` has `partial` and `degraded` whatever the number of matches. What a caller could not know was that the absence of a `PARTIAL ·` line means complete when nothing matched. The outline's convention is that a complete reply never says so (a clean reply with matches does not either), so adding "complete" to the empty sentence only would make the convention inconsistent and would change a sentence agents already match on. The smallest change that makes completeness readable is to say it in the tool description (what agents read) and in the skill, and to pin the existing behaviour with a test (`an_empty_result_still_carries_the_completeness_contract`: clean zero is `partial: false, degraded: []` and has no `PARTIAL` line; a flagged zero opens with the `PARTIAL ·` line and has `partial: true`, the flag and its notice).

## Privacy of the new definition sentences

The place and the finding are built from the structure of the definition, never from its values: a key or value that is not a plain name (`a-z`, `0-9`, `_`, `-`, `.`, at most 32 characters) is shown as `?`; `scrub` (already used for form errors) is a second guard. Tests: `a_refusal_of_the_shape_never_echoes_free_text` (a key, a type, a retract value and a label key carrying `SECRET ... sk-ant-... /home/user` and a line break show `?` and none of the text) and, on the real binary, `refusals_name_the_key_the_allowed_values_and_the_limit` (an unknown key `SECRET-NODE-TEXT zzz-query-marker` shows as `unknown key `?``; `assert_private` over every reply).

## Command to result

Logs are in `C:\tmp\w302-logs\` (scratch, not committed).

| Command | Result |
|---|---|
| `cargo fmt --all -- --check` | exit 0 |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | exit 0 (`clippy.log`) |
| `cargo test --workspace --locked --offline --no-fail-fast` (`workspace-test.log`, `workspace-test.exit`) | exit 0, 48 programs, 496 passed, 0 failed, 33 ignored (0.30.1: 491; the five new tests: two in `memb-forms`, `limit_sentence_tests`, the empty-result test, `refusals_name_the_key_the_allowed_values_and_the_limit`); no flaky test |
| `cargo test -p memb-forms --lib` | 16 passed |
| `cargo test -p memb --test pocket_tools` | 8 passed |
| `cargo build --release --locked --offline -p memb` | exit 0, `memb 0.30.2` (`release-build.log`) |
| `python scripts/pocket-compat-rehearsal.py <0.30.2 release> <empty dir> <0.21.0> <0.23.0> <0.29.0>` (`pocket-rehearsal.log`) | PASS: each older program reads and writes the Memory Pocket, refuses `[pockets]`, reads the generated config, refuses a custom-form node without echo |
| `python scripts/package.py` (version guard checks `memb --version`) | exit 0 (`package.log`) |
| `python scripts/smoke-packages.py` | exit 0, PASS (`smoke.log`) |
| `python scripts/t074-negative-controls.py` (`neg-controls.log`) | ALL CAUGHT, six controls, each restored by hash |

## Negative controls (on a copy of the sources; the repository is never modified)

| Control | Test that failed |
|---|---|
| the parse walk returns nothing (no place, no key) | `a_definition_that_breaks_the_shape_is_refused_with_the_place_and_the_key` |
| `shown()` echoes any quoted text | `a_refusal_of_the_shape_never_echoes_free_text` |
| the retract refusal loses its allowed values | `refusals_name_the_key_the_allowed_values_and_the_limit` |
| the empty-title sentence is the old one | `a_limit_error_names_the_field_and_gives_the_number` |
| a custom form's own limit is ignored (the global number shows) | `refusals_name_the_key_the_allowed_values_and_the_limit` |
| an empty search drops its `PARTIAL ·` lines | `an_empty_result_still_carries_the_completeness_contract` |

The first run of the script reported four controls "not caught": the copy lacked `config.example.toml` and `scripts/install-daemon-task.ps1`, which `crates/memb` includes at compile time, so those four runs were build errors, not controls. The script now copies both and reports a build error as `BUILD ERROR, NOT A CONTROL`.

## Not changed, not verified

- Not changed: the store, persisted keys and table names, the tool list (18), what is accepted or refused (every check that refused before refuses now; only the text differs), search and ranking, the Memory Pocket. Older programs read what this build writes (rehearsal above).
- Not re-run: the node, form, edge, search and migration rehearsals (no format, reply shape or tool changed; the rehearsal that exercises the old programs ran), the host checks, and the daemon. The installed daemon (0.30.1) is not touched by this change.
- The live plugin in Claude Desktop shows the old sentences until the plugin is reinstalled from the 0.30.2 package.
- Case C-numbers of the kb-qa audit of this ticket follow.
