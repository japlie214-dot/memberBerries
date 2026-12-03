# T062 P1: forms as data and the global form registry

Ticket: `memberberries/release/T062`, plan node B1 (phase P1 of evidence/design-pockets-forms.md revision 3, sections 4, 5 and 10).
Base: 8403db6 (0.26.0). No version bump or CHANGELOG entry here: the parent bumps when it merges this branch.

## What P1 adds

A new crate, `crates/memb-forms`, and one line in the workspace `Cargo.toml` (`members`). No other crate changed, so the Memory Pocket's write path, replies and store file are byte-for-byte what 0.26.0 produces.

| Module | Contents |
|---|---|
| `def.rs` | `FormDef`: the closed JSON shape of section 4.1 (`deny_unknown_fields` everywhere, `schema: 1`), canonical bytes (every attribute written, declaration order), and its checks: name rules, reserved names, instruction and description limits and secret scan, title 1..=160, desc 1..=4096, at most 24 typed fields (string, text, integer, number, boolean, enum, list) with per-type attributes only, at most 8 edge slots (label exact or free, direction, targets, min, max 1..=16, `multi_label`), reserved slot name `supersedes`, the slot-overlap refusal (one edge can never match two slots), `retract: builtin` reserved for built-ins, 8 KiB canonical size. |
| `builtin.rs` | `topic`, `fact`, `claim` compiled in as JSON with section 4.4's values (fact slot `topics`: free label, default `about`, out, targets topic, 1..8; claim slot `facts`: default `cites`, out, targets fact, 1..8; `supersedable` true for claim only; `retract: builtin`). Reserved names `topic`, `fact`, `claim`, `knowledge`; `knowledge` resolves to `fact`. They never pass the custom-form door (`check` refuses them). |
| `node.rs` | `validate_node(form, input, target_lookup)`: title and desc by the form's limits (optional desc may be empty), field type checks, defaults filled, required fields, `extra_properties: deny`, the global properties ceiling and secret scan, then edges: target exists and is active, the missing label filled from the one slot the edge can belong to (several slots: the caller must give the label), `canonicalize_edges` (duplicates refused, `out` plus `in` merged to `both`), every edge matched to a slot by direction, target form and label, one edge per target per slot unless `multi_label`, min and max per slot. Hygiene warnings use the form's `warn_desc_bytes` and `dump_heuristics`. |
| `evolve.rs` | `additive_changes(old, new)`: lists the changes or refuses the first that is not additive, by the allowed and refused tables of section 10. |
| `registry.rs` | `Registry` over `<data>/forms/forms.redb` with tables `forms_v1` (`name@00001` to canonical bytes, immutable), `form_state_v1` (`{latest, retired, created_ms, updated_ms}`), `meta_v1` (`schema`); lock `<data>/forms/store.lock` with the 3-second wait. `list`, `get`, `get_version`, `define`, `update` (additive only, next version), `set_retired`, `delete` (refused for built-ins and for a form another form targets; a caller-supplied `in_use` check is the hook for P3's pocket scan). Limits: 64 custom forms, 32 versions, 8 KiB, lowerable through `Limits`, clamped to the ceilings. |

## Behaviour worth knowing

- **Reads never create anything.** With no `forms/` folder, `list` returns the three built-ins and the folder stays absent. `define` creates `forms/` only inside an existing data folder ("memb data folder does not exist" otherwise).
- **Built-ins are untouchable through the registry:** `define`, `update`, `set_retired` and `delete` with `topic`, `fact`, `claim` or `knowledge` all answer "built-in forms cannot be changed", and nothing about them is ever written.
- **Tamper evidence:** every stored version is re-parsed, re-checked and compared with its canonical bytes on read; a hand edit (even one with the same meaning) answers "form registry is damaged". A registry whose schema is newer answers "form registry was written by a newer memb".
- **Plain-folder check:** a junction, symlink or file at `forms/` answers "the forms folder is not a plain folder"; nothing is written through it (tested with a real junction on Windows).
- **Fixed, private sentences:** every registry refusal names forms, fields or slots, never a path, a definition body or a node's text; I/O errors map to "form registry could not be opened" or "is damaged" without the OS message.

## Command-to-result table

All commands run in the worktree with `CARGO_TARGET_DIR=C:\tmp\p1`, the real USERPROFILE and LOCALAPPDATA, and every `MEMB_*` variable unset. No real store, no daemon.

| Command | Result |
|---|---|
| `cargo test -p memb-forms` (unit) | 14 passed: definition shape and refusals, the 8 KiB limit, slot ambiguity, built-ins equal to the compiled rules, node checks for every field type and edge rule, every allowed and every refused change of section 10. |
| `cargo test -p memb-forms --test registry` | 9 passed: reads create nothing; define, update, retire, versions; built-ins untouchable; target existence and delete refusals; limits and ceilings; the 64-form cap; hand-edited, newer and garbage registry; held lock gives "busy" after 3 s; missing data folder not created; junction and file at `forms/` refused. |
| `cargo test -p memb-forms --test differential -- --nocapture` | 2 passed. `differential: 3193 cases, 458 accepted by both, 2735 refused by both`: no case where the generic check on the built-in definitions and the real `Store::remember` disagree, and on every accept the stored edges, title, desc and properties are equal. Hygiene warnings equal `memb_core::hygiene_warnings` for the built-ins. About 55 s. |
| `cargo clippy -p memb-forms --all-targets` | No warning in `memb-forms` (three pre-existing warnings in `memb-store` are unchanged). |
| `cargo test --workspace --no-fail-fast -- --skip status_is_not_ready_when_verification_finds_a_corrupt_file` | First run: 374 passed, 1 failed, 29 ignored. The failure was `node_rename::docs_skills_config_scripts_and_sources_say_node_not_note`, caught by a test field in the new crate named `note2`. I renamed it (`extra2`), and the rerun of `cargo test -p memb --test node_rename` gave 2 passed. The `memb-forms` unit and registry tests passed again. The T072 models test was skipped as known. |

The differential corpus: every built-in form with no edge and with every single edge over a pool of active, retracted and superseded topics, facts and claims plus a missing id, eight labels (none, `about`, `cites`, `refutes`, padded, 11 characters, empty, a control character) and three directions; 2,500 seeded random drafts with 0 to 10 and 33 edges, repeats, mixed targets, labels and directions; and text and property cases (padding, empty, line breaks, tabs, control characters, 160 and 161 byte titles, 4096 and 4097 byte descs, credentials in desc and properties, oversized properties). The oracle is the real store write path, not a copy.

## Deviations from the design, and open points for P2 and P3

1. **The Memory Pocket still writes through its compiled path.** P1 proves equivalence by the differential test instead of switching `Store::remember`, `update`, `supersede` and rollback to `validate_node`. That keeps P1 out of `memb-store` and `memb` (another stream edits them now) and keeps replies byte-identical by construction. P2 switches the write paths when it adds pockets; the differential test stays as the guard, and the old validators stay as its oracle.
2. **`FormName` newtype deferred to P2.** `Node.form` and `Draft.form` stay the `Form` enum: no custom-form node can exist before pockets do, and the change touches every crate.
3. **Error sentences are not yet in `memb_store::classify`.** P3 wires the registry to tools and must add these sentences to the classifier and the privacy test.
4. **Slot `max`:** the design says "0..=16; max 0 means none"; P1 requires `1 <= max <= 16` and `min <= max` (a slot that allows no edge is pointless). Raise it if "none" was meant as "no upper bound".
5. **Version limit:** the 33rd version is refused ("reached its version limit (32)") rather than dropping the oldest, because nodes record `form_version` and versions are immutable.
6. **Tamper evidence** uses the canonical-bytes comparison, not a stored hash: equivalent for hand edits, with no extra table.
7. **Node-check errors never echo an edge label** ("allows no out edge with that label to a node of form …"), in line with the privacy rule; section 4.2's example sentence quoted the label.
8. **A slot may not name `knowledge` as a target** (it must say `fact`), so target matching stays exact.
9. **`delete` scans form-to-form references over each form's latest version**, which is complete because versions only add targets.

## Not verified

- No release binary, tool, CLI or package changed, so no host, package or old-binary rehearsal was run; the store file is untouched by construction.
- The pocket-usage part of a form delete (nodes and attachments in pockets, including the trash) is only a hook here; P3 implements and tests it.
- The racing-writer and crash-window tests of section 18 belong to P2 and P3, where cross-file operations appear.
- The known stalls and flakes (T072 models test, skipped above; T063 first-run tests) were not investigated.
