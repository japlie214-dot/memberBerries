# T053: what-not-to-save guidance and non-blocking hygiene warnings (2026-12-01)

## T1 checkpoint

Claim: the `remember` tool description, the server instructions, the Cowork skill and `wiki/Memory.md` tell the model what not to
save, and `remember`, `supersede` and `update` return a `warnings` list when a note body looks like a dump, is large, looks like a
TODO list or names a temporary path. Warnings never block: the note is stored exactly as given, and the credential rejection is
unchanged. The thresholds are first guesses and were not tuned on real notes.

| Check | Result |
|---|---|
| `cargo test -p memb-core --locked --offline` | 8 passed, 0 failed (5 are new: normal notes, oversized, dumps, progress and temp paths, secret check) |
| `cargo test -p memb --test stdio --locked --offline` | 8 passed, 0 failed; new test `hygiene_warnings_never_block_or_change_what_is_stored` |
| `cargo test --workspace --locked --offline` | exit 0, no failed suite |
| `python scripts/smoke-packages.py` | PASS, but see "Not verified" |

The new stdio test runs the real `memb mcp` process with a temporary `MEMB_DATA_DIR` and checks: the guidance is in `tools/list`;
a normal note is saved with no `warnings` key; a 12-line log dump is saved byte-for-byte (read back with `inspect`) and carries a
"looks like a raw dump" warning; a 2,280-byte body is saved and carries a "large note" warning; an `update` with a dump body warns
and a title-only update does not; a credential-shaped body is still rejected as an error.

## Decisions

- Heuristic in `memb_core::hygiene_warnings(desc)`: large over 1500 bytes (the hard cap stays 4096); raw dump when at least 6 and at
  least half of the non-empty lines look like timestamps, hex dump rows, stack frames, table rows, code fences or shell prompts;
  3 or more checklist or TODO lines; a temporary path (`\Temp\`, `C:\tmp\`, `/tmp/`, `/var/folders/`).
- The result gains a `warnings` array only when there is something to say. No other result field changed.
- Version 0.18.0 (minor), not the 0.17.6 in the brief: the project rule in `CHANGELOG.md` counts a changed tool result as a
  behaviour change.

## What changed

`crates/memb-core/src/lib.rs`, `crates/memb/src/main.rs`, `crates/memb/tests/stdio.rs`, `packages/cowork/skills/memb/SKILL.md`,
`wiki/Memory.md`, `CHANGELOG.md`, and the version files from the bump script. Nothing outside the repo was touched: not the
installed `memb.exe`, not the daemon, not the data folders.

## Not verified

- `scripts/smoke-packages.py` passed, but it runs the packages already in `dist` (built 09:21 today, before this change), so it
  does not exercise the new code. The new behaviour is covered by the stdio test against a freshly built debug binary only.
- No live host session was run; Codex, Antigravity and Cowork have not seen the new description.
- The thresholds (1500 bytes, 6 lines and half, 3 checklist lines) and the line patterns are a first guess. False positives and
  misses on real notes are expected and unmeasured.
- The idea comes from a summary of Hermes Agent documentation, not from its source.
