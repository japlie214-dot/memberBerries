# T068: the node_rename scan's allow-list matches names exactly

## Before (8403db6)

A line was excused when it contained any allowed string anywhere: `ALLOWED.iter().any(|a| line.contains(a))`. One compatibility name on a line therefore hid every other use of the old word on that line. For example, "`max_notes` is still accepted; each note is kept." passed because the line contains `max_notes`.

Some entries existed only to excuse whole lines: `node-compat`, `LegacyNode`, `projects_v1`, `TableDoesNotExist` (which `says_note` never flags anyway), `note-taking` and `note/notes`.

## After (crates/memb/tests/node_rename.rs only)

- `offends(line)`: each allowed name is blanked out of the line only where it stands alone. An occurrence glued to a letter, digit or underscore is a different name and stays, so `max_notes_limit` is not excused. The rest of the line is then scanned again.
- One whole-line excuse is left, the history marker `0.24.0`, for lines that are about the rename itself.
- The allow-list now holds only real compatibility names: `notes_v2`, `"note_id"`, `` `note_id` ``, the raw-string `\"notes\"`, `related_note_ids`, `max_notes`, `--note`, `"notes"`, `note:{}:{}`, and the store comment phrase "called these `notes`".
- `node-compat-rehearsal.py` joins the file-level skip list, beside `migration-rehearsal.py` and `form-compat-rehearsal.py`. It drives the 0.23.0 program and must name its reply keys (`OLD_WORD = ("note", "notes", …)`). Before, it passed only because those lines contained `"notes"`.
- New negative test `an_allowed_name_does_not_excuse_the_old_word_elsewhere_on_its_line` covers six near-misses next to an allowed name, all caught.

No doc or source wording had to change: the tightened scan passes on the current tree.

## Proof

| Command | Result |
|---|---|
| `cargo test -p memb --test node_rename` | 3 passed |
| plant "`max_notes` is still accepted; each note is kept." at the end of wiki/Memory.md, rerun | `docs_skills_config_scripts_and_sources_say_node_not_note` FAILED, naming `wiki\Memory.md:47`; the old check would have let it through (`max_notes` is on the line) |
| restore wiki/Memory.md (git status clean for wiki), rerun | 3 passed |
