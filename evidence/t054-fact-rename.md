# T054: note kind `knowledge` renamed to `fact`, real validation messages (2026-12-01)

## T1 checkpoint

Claim: the middle note kind is written as `fact` everywhere; the old name `knowledge` is still read from stored notes and accepted as tool
input; a rejected `remember`, `update` or `supersede` now says what is wrong for the validation cases that cannot echo what the caller sent.
Version 0.19.0 (a changed tool schema and stored name count as a behaviour change under the CHANGELOG rule).

### What changed

| area | change |
|---|---|
| `memb-core` | `Kind::Knowledge` became `Kind::Fact` with `#[serde(rename = "fact", alias = "knowledge")]`: writes `fact`, reads both |
| all crates | every `Kind::Knowledge` use renamed (mechanical); `Counts.knowledge` became `Counts.facts` with `alias = "knowledge"` (viewer counts key updated) |
| tool schema | `kind` enum is `topic, fact, claim, knowledge` (old name kept so a strict client still validates), with a description of the parent rules; the `remember` description says fact needs 1 to 8 topic parents and claim 1 to 8 fact parents |
| mirror | file names and links `fact-<id>.md` (was `knowledge-<id>.md`); the mirror still refuses to overwrite, so an old mirror folder must be emptied (documented in `wiki/Memory.md` and the CHANGELOG) |
| curator prompt | "A fact requires an active topic parent; claims require an active fact parent", "Never grow a fact description" (the protocol action name `KNOWLEDGE_UPSERT` is unchanged on purpose: it is an internal wire name) |
| errors | `public_error` first tries `validation_hint`: digits in the error are replaced by `#`, the result is matched against a fixed list of messages built only from limits, kinds and ids, and each maps to a fixed sentence. Not listed, so still the catch-all: `invalid properties JSON: ...` (the parser can quote input) and every internal failure |
| docs | `wiki/Memory.md`, `Architecture.md`, `Operations.md`, `README.md`, ledger row 1 |
| tests/data | corpus B kinds renamed to `fact` (40); `fusion_bench.rs` reads both names |

### Proof

| check | result |
|---|---|
| `cargo test --workspace --locked --offline --no-fail-fast` before the final fix | 212 passed, 1 failed: my new stdio test, because the hint pattern held `UTF-8` and the digit normalisation turned it into `UTF-#`; fixed (patterns now `UTF-#`), and a `desc is too long` assertion added |
| final workspace run, release build, `scripts/package.py`, `scripts/smoke-packages.py` | workspace: 213 passed, 0 failed (27 test binaries, `--no-fail-fast`); release build `memb 0.19.0`; `dist` rebuilt with `scripts/package.py` after the release build, then `smoke-packages.py` PASS (hooks ok for all three packages, `agy plugin validate --strict` ok, three packaged binaries share memory over stdio) |
| `memb-core` test `kind_is_written_as_fact_and_the_old_name_is_still_read` | `fact` serialises as `"fact"`; `"fact"` and `"knowledge"` both read; a pre-0.19.0 note JSON reads and is written back as `fact`; an unknown kind is refused |
| `memb-store` test `a_store_written_with_the_old_kind_name_still_opens_searches_and_rewrites_as_fact` | a temp store whose fact note was rewritten by hand to `"kind":"knowledge"` reopens, finds all 3 notes, counts 1 topic / 1 fact / 1 claim, keeps the fact-to-claim adjacency (one hop returns 2), and after an update the stored JSON says `fact` and no `knowledge` |
| `memb` stdio test `fact_is_the_note_kind_the_old_name_still_works_and_validation_errors_say_what_is_wrong` | schema lists `fact` and `knowledge`; `fact` and `knowledge` input both store `fact`; six parent mistakes (fact or claim without parents, wrong parent kind both ways, missing parent id 9999, topic with a parent) return their real sentence and never the catch-all; an oversized title and desc are reported without echoing the text; oversized properties say "properties are too large" |
| mirror tests | updated to `fact-2.md` and `[[fact-2]]` |

## What was not verified

- No real user store was opened. The compatibility proof is a temp store rewritten by hand, which is what an older build wrote.
- Old builds cannot read a note written as `fact` (documented).
- The curation hash cache is keyed by the prompt text, so the changed prompt makes the next curation run recompute; not measured.
- No live host session has seen the new tool text or messages yet; the running daemon and the user's data folder were not touched (the daemon runs the 0.18.0 build).
- The viewer (`memb web`) was not opened; only its counts key was renamed.
