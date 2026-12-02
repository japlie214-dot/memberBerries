# T061: a note's `kind` is now its `form` (0.23.0)

Date: 2026-12-02. Branch build/memb, on top of a3752c6 (T060, 0.22.0). Nothing here is committed.

## T1 checkpoint

The claim: everything a user or an agent reads says `form`; input and stored data that use `kind` still work; a store written by 0.22.0 opens and reads; a program from before 0.23.0 can still read a store 0.23.0 wrote; every note carries `pocket` and `form_version`. Behaviour is otherwise unchanged. Built-in forms stay `topic`, `fact` (old name `knowledge`) and `claim`.

Checked, and where:

| Claim | Proof |
|---|---|
| `Form` replaces `Kind`; `Draft.form` takes `kind` as an input alias; both names together are refused | `memb-core` unit test `form_is_written_as_fact_and_the_old_names_are_still_read`; stdio test `form_is_the_only_name_advertised_and_written_and_the_old_kind_name_is_still_accepted` (both names together is refused with the tool's rule, which names `"form"`) |
| A stored note reads from `form`, from `kind`, from both (agreeing), and fails on a clash or on neither | same `memb-core` test |
| New records carry `pocket` = `memory` and `form_version` = 1, and old records load with those defaults | `memb-core` test, stdio test (`remember` reply), `memb-store` test `a_store_written_before_form_existed_reads_and_updates` |
| Old store (field `kind` only, value `knowledge` or `fact`, no pocket or form version) opens, searches, updates, rolls back | `memb-store` tests `a_store_written_before_form_existed_reads_and_updates` and the pre-0.19.0 test `a_store_written_with_the_old_kind_name_still_opens_searches_and_rewrites_as_fact` (now rewrites a record to `kind: knowledge` with `form`, `pocket` and `form_version` removed, and checks the rewrite carries `form`, the `kind` copy, `pocket` and `form_version`) |
| A program that requires `kind` still reads a store the new one wrote (note and revision records) | `memb-store` test `stored_notes_carry_form_pocket_and_a_kind_copy_for_older_programs` (a struct that requires `kind` parses the raw bytes); and a REAL 0.22.0 binary, below |
| The `kind` copy is only on the note's own fields, never inside its properties | same test: properties `{"form": "custom", "desc": "..."}` come back untouched and without `kind` |
| `tools/list` has no `kind` anywhere (key, `required`, description word) | stdio test, walks every key and word of the whole `tools/list` result |
| Replies (`remember`, `supersede`, `inspect`, `search`) say `form`, never `kind` | same stdio test |
| Mirror front matter is `form: topic`; file names unchanged | `mirror_is_create_only` now asserts `\nform: topic\n` and no `\nkind:` |
| Docs, packages, example config and scripts do not advertise `kind` | `crates/memb/tests/form_rename.rs` (scans README, wiki, packages, scripts, config.example.toml; the two rehearsal scripts that drive old binaries are excluded; a line may name the old field only when it also says 0.23.0) |
| T060's sentences and argument rules say `form` | `errors.rs` and `stdio.rs` updated; `argument_rule` and the `validation_hint` patterns changed (`"form" (topic, fact or claim)`, `must have form`) |

## Before and after

| Surface | Before (0.22.0) | After (0.23.0) |
|---|---|---|
| `remember` and `supersede` input field | `kind` | `form` (enum `topic`, `fact`, `claim`, `knowledge`); `kind` still accepted |
| `required` list of `remember` and `supersede` | `title, desc, kind, confirmed` | `title, desc, form, confirmed` |
| Note in every reply (`remember`, `update`, `supersede`, `inspect`, `search`) | `"kind": "fact"` | `"form": "fact"`, plus `"pocket": "memory"`, `"form_version": 1` |
| Graph view (viewer, web) | `kind` | `form` (the viewer also falls back to `kind` for an old graph feed) |
| Curator evidence and prompt notes | `kind` | `form` |
| `remember` and `supersede` argument rule (T060) | `"kind" (topic, fact or claim)` | `"form" (topic, fact or claim)` |
| Store message for a wrong parent | `... must have kind ...` | `... must have form ...` (classifier and hint patterns updated; the store source scan test still passes) |
| Mirror front matter | `kind: fact` | `form: fact` |
| Mirror file names | `fact-<id>.md` | unchanged |
| Stored record (redb) | `kind` | `form` and a copy under `kind` (transition), `pocket`, `form_version` |
| v1 migration input (a file format of the past) | `kind` | unchanged (`LegacyNote` renames the field to `kind`) |

## Why the store writes both names

The data folder is shared. The daemon of the T014 long run is 0.21.0 and the plugin servers in the hosts are whatever the user installed last. A 0.23.0 program that wrote `form` only would leave notes that an older program cannot read (it requires `kind`). Writing both costs a few bytes per note and keeps every combination of old and new programs working in both directions. The copy is added in `memb-store` (`stored_note`, `stored_rev`) at the top level of each note and of each revision's `before` and `after`, never recursively, so a property that happens to be called `form` or `desc` is not touched. A tool reply never carries it. It is documented as transitional (`wiki/Memory.md`, CHANGELOG) and is meant to be dropped in a later release.

## Old binary against new, both directions (real binaries)

`scripts/form-compat-rehearsal.py <0.22.0 exe> <0.23.0 exe> <empty dir>`: temp folders only, every `MEMB_*` variable cleared, first run switched off.

OLD = the 0.22.0 build of this repository (`target\release\memb.exe` at a3752c6, copied to `C:\tmp\t061\memb-0.22.0.exe`, `memb 0.22.0`). NEW = the 0.23.0 release build.

1. OLD wrote a topic (with properties named `form` and `kind`), a fact, a claim and an update.
2. NEW opened a COPY: search and inspect return every note with `form`, `pocket` = `memory`, `form_version` = 1 and no `kind`; the user's properties were intact. NEW then wrote a fact with `form`, a fact with the old input name `kind`, an update and a supersede.
3. OLD opened a COPY of what NEW wrote: it found every note, including the NEW ones (`kind` in its replies, as before), read the updated text and the superseding claim, and then wrote a new topic into that copy, which NEW read again.

Result: `PASS: the form rename is compatible in both directions on a real old binary`.

## A1 (mandatory acceptance)

All run with `CARGO_TARGET_DIR=C:\tmp\t061\target` (the release build in the repo `target`), every `MEMB_*` variable cleared.

- `cargo test --workspace --locked --offline --no-fail-fast`: exit 0, every suite `ok`, no failure. This run included 9 `memb-core` tests, 28 `memb-store` tests (1 ignored, the cost probe), 13 `errors.rs` tests, 10 `stdio.rs` tests, 2 `form_rename.rs` tests. The known flaky T059 test `four_parallel_first_runs_give_one_bootstrap_and_one_notice` (T063) passed in this run; it was not changed or fixed.
- `cargo build --release --locked --offline -p memb`: `memb 0.23.0`.
- `python scripts/package.py`: `memb.plugin`, `memb-agy.zip`, `memb-codex.zip` written from that binary.
- `python scripts/smoke-packages.py`: hooks ok for all three, `agy plugin validate --strict: ok`, `PASS: all three packaged binaries shared memory from separate stdio processes`.
- `python scripts/form-compat-rehearsal.py`: PASS (above), with a real 0.22.0 binary.
- Version files consistent at 0.23.0 (`scripts/bump-version.py minor`: Cargo.toml, Cargo.lock, four host manifests, `wiki/Install.md`, `wiki/Phase-Coverage.md`); CHANGELOG has the 0.23.0 entry.

Not in this run: the stray-`kind` grep covers docs, packages, example config and scripts only; the `crates/` sources still use `kind` as a local name where it means something else (the failure kind in `errlog` and `kind.rs`, `std::io::ErrorKind`, the config error kind), which is intended.

## Not verified

- No real host (Claude Code desktop, Cowork, Codex, Antigravity) called the renamed tools. The plugin skills under `packages/` contain no mention of the field, so the hosts' prompts need no change; a host that caches a `tools/list` schema from an earlier session will advertise `kind` until it refreshes, and the server still accepts it.
- The long-lived daemon (0.21.0, PID 13348), the real task, the real data folder and `bin\memb.exe` were not touched. Whether the 0.21.0 daemon reads a 0.23.0 store was shown with the real 0.22.0 binary and with a struct that requires `kind`, not with the 0.21.0 binary itself (`memb-core`, where the note record lives, has no change between the 0.21.0 and 0.22.0 commits).
- A `kind` copy that disagrees with `form` cannot be written by this program; a store edited by hand to disagree is refused by the reader ("they disagree", `memb-core` test); how that error is worded to a tool caller was not checked.
- Mirror folders written by earlier versions contain `kind:` front matter; the mirror is create-only, so such a folder must be emptied first, as before.
- The old name stays accepted in tool input with no deadline; dropping the stored `kind` copy and the input alias is a later decision.
- Pockets and custom forms are not implemented (T062): `pocket` and `form_version` are written and read, but nothing branches on them.

## Changed paths

Sources: `crates/memb-core/src/lib.rs`, `crates/memb-store/src/{lib,kind}.rs`, `crates/memb-rag/src/lib.rs`, `crates/memb-ops/src/lib.rs`, `crates/memb-curator/src/{backend,consolidate,lib,packets}.rs`, `crates/memb/src/{main,curate,viewer,viewer.html}`. Tests: `crates/memb/tests/{stdio,errors,config,curate,diag,embed_bench,fusion_bench,hooks,hook_latency}.rs`, new `crates/memb/tests/form_rename.rs`. Scripts: `scripts/smoke-packages.py`, `scripts/search-backends-smoke.py`, `scripts/migration-rehearsal.py`, new `scripts/form-compat-rehearsal.py`. Docs: `CHANGELOG.md`, `wiki/{Memory,Operations,Phase-Coverage,Install}.md`. Version files from `scripts/bump-version.py`: `Cargo.toml`, `Cargo.lock`, `packages/*/plugin.json`, `packages/desktop/manifest.json`.
