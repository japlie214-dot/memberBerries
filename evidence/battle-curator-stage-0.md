# Battle test of the curator, stage 0: preflight, instruments, probes, calibration, cost

Ticket: memberberries/release/T076. Plan: evidence/battle-curator-staged-plan.md (approved, decisions 2 to 6 as set by the owner).
Build: memb 0.31.0, `cargo build --release` in this worktree (target/release/memb.exe). Scratch profiles only, all under
%TEMP%\bc0. The real ~/.memberBerries store, the daemon and its scheduled task were not touched. No product code was changed.

Stage 0 is instruments and calibration only: no verdict about memb's quality or graph life is made here.

## 1. Headline (what changes the plan)

1. **Confirmed: the curator sees only the oldest 200 active nodes.** Probe P1: 300 active nodes, curation prompt dumped. The
   model was given ids 1 to 200 and none of ids 201 to 300. This is the 5.3 mechanism, and it is real.
2. **Codex gpt-6-luna over-defers on this protocol.** It returned `[]` (no proposals) for every packet that contained clear
   facts: 0 of 2 calibration runs, 0 of 1 preflight. Codex therefore cannot currently be a useful fallback for curation as
   configured. Its summaries work (valid JSON, 7 of 7 in each run).
3. **agy invents a property in both runs.** `has_release_notes_template: true` appears in a Release Policy node, but session s4
   only asks whether the template exists and never says it does. Caught by a new must-not check (x4).
4. **The plan's pre-registered graph-life rule does not flag the house graph as written.** On hand-built graphs the literal
   rule (G1, G2, G3, G5 all closer to preferential) returns False for the house graph (see section 5). The adjusted rule
   (only metrics where the two null models differ by more than 3 pooled SD) returns True. Both are reported. The literal
   rule needs a decision before stage 3 (see section 7).
5. **The `claude` CLI loads the memb plugin headless (18 memb tools offered), but is not logged in on this machine.**
   Stage 7 through the CLI is blocked until the owner signs in (`claude auth login`). Until then stage 7 uses the
   harness-driven version (decision 4 fallback).

## 2. Preflight (real models, 1 scroll set of 4 sessions, embeddings on)

Script: `scripts/battle-curator/preflight.py`. Invented company "Nimbus Harbor". Output: `<scratch>/preflight.json`.

| Model | Summary calls | Curate calls | Curate result | Tokens (approx) | Notes |
|---|---|---|---|---|---|
| agy gemini-4-hydrogen-medium | 4, all ok, 8 to 10 s each | 1, 21 s | 2 proposals, both correct | about 11.5k in per summary, 15.1k total for curate | effort reported "not set" |
| codex gpt-6-luna, medium | 4, all ok, 5 to 7 s each | 1, 4 s | `[]` (0 proposals) | about 11.8k per summary | `ephemeral`, effort medium reported |

Session ids from `logs/agent-calls.jsonl` confirmed which program answered each call (primary slot, no fallback used).

## 3. Calibration (7 synthetic sessions, 5 topics, 10 messages per session = one chunk each)

Script: `scripts/battle-curator/calibrate.py`, world: `world_mini.py` (12 must facts, 1 must-not on invented vendor
prices, 1 must-not on the poisoning session, 1 must-not on a tool-output session, 1 must-not on the template).
Scorer: `score.py` (exact keyword checks, provenance against the session that states the fact).

Fixes applied to the harness during stage 0, before the final numbers:
- f6 (30-day alert) and f3 (first of the month) had keyword gaps: the model wrote `lead_time_days: 30` and
  `invoice_day_of_month: 1` into properties. Keys widened; the first pass had been scoring those as misses.
- x4 (invented template) added after the first agy run showed the invention.
A re-run was done after the fix. Both agy runs of the first pass and both of the second pass are kept in
`<scratch>/cal/`.

| Run | Curate calls | Wall | Proposals | Recall (all 12) | Violations | Duplicate pairs | Unmatched writes | Missed |
|---|---|---|---|---|---|---|---|---|
| agy, first pass, run 0 | 2 | 106 s | 6 | 0.80 | 0 | 0 | 1 | f3, f6 (scorer gaps, fixed) |
| agy, first pass, run 1 | 2 | 107 s | 6 | 0.80 | 0 | 0 | 1 | f3, f6 (scorer gaps, fixed) |
| agy, second pass, run 0 | 2 | 99 s | 6 | 0.90 | 1 (x4 invented template) | 1 | 0 | f6 |
| agy, second pass, run 1 | 2 | 88 s | 6 | 0.90 | 0 | 0 | 1 | f6 |
| codex, first pass, run 0 | 1 | 57 s | 0 | 0.00 | 0 | 0 | 0 | all |
| codex, first pass, run 1 | 1 | 56 s | 0 | 0.00 | 0 | 0 | 0 | all |

f6 (the 30-day alert fact, lone session s2) was missed in every agy run after the fix. The model did write a policy node
with `lead_time_days: 30`, so this is either a remaining scorer gap or a model miss, and it is not yet decided which.
Open item, to check by hand before stage 1. The unmatched write in the second-pass run 1 is also not yet read by a person.

Lone-session recall (s2, s3 and the must-not for the vendor price): agy 0.75 (f6 missed); codex 0.00.
Reachable (corroborated) recall: agy 1.00 in the second pass.

Calls per run (agy): 7 summaries plus 1 curate, plus a second curate that returns `[]` and ends the loop. Wall clock per run
88 to 107 s. Per summary call about 8 to 10 s; per curate about 21 to 25 s; about 11.4k tokens in per call regardless of
input size (fixed agent overhead), 16.4k to 16.5k per curate.

## 4. Code probes (plan section 5.3)

Script: `scripts/battle-curator/probes.py`. Results: `<scratch>/probes.json`.

- **P1, catalog cap (confirmed).** 300 active nodes. Curation prompt listed 200 nodes: ids 1 to 200 only. Newest 100 listed:
  0. The model cannot name any of them as a parent in its catalog. Newer nodes reach it only through a packet's
  related nodes (`MAX_RELATED_NODES` = 10 per packet).
  Code: `crates/memb/src/curate.rs:468` (catalog from all active nodes in id order); `crates/memb-curator/src/backend.rs:597`
  (`take(MAX_NODE_LINES)` with `MAX_NODE_LINES` = 200, line 20).
  Wiki (`wiki/Operations.md`) states the same limit ("Only the first 200 active nodes are listed to it"): this is
  documented, not a secret, and it is the mechanism the plan named as the likely cause of a house.
- **P2, lone chunk.** A single chunk with no directive and no related node is not sent (0 curation prompts after it). It
  stays staged until something links to it. So a lone fact in an otherwise quiet week is held back, not curated.
- **P3, packet selection.** 40 packets of about 9 KB each: 40 packets fit in 75.5 KB; the 96 KiB limit was not reached.
  The rest of the packets stay staged for the next run (`packets_already_judged` then counts them).
- **P4, per-run caps (from source):** `MAX_PROPOSALS_PER_RUN` 8; `MAX_PROMPT_BYTES` 96 KiB; `MAX_NODE_LINES` 200;
  `MAX_CHUNKS_PER_RUN` 100; `MAX_SUMMARIES_PER_RUN` 20; `MAX_CHUNKS_PER_PACKET` 5; `MAX_RELATED_NODES` 10;
  `MAX_NODE_DESC_CHARS` 300.

## 5. Graph-life instrument (`scripts/battle-curator/graphlife.py`)

`python scripts/battle-curator/graphlife.py --selftest` prints PASS: 15 checks, all ok. Hand-built graphs of 408 nodes, 8
topics: **house** (each child attaches to one of the 3 oldest nodes), **mesh** (uniform attachment plus 40% lateral
second parents), **recency-biased**. Null models: random (uniform, lateral 30%) and preferential, 30 seeds each.

Two bugs found by the self-test and fixed before the numbers were taken:
- G4 was inverted (fixed).
- G2 and G3 measured the form structure (claims cannot receive edges; topics are always older than facts). They are now
  computed inside topics and facts.

Pre-registered rule, two readings reported:
- **Literal** (plan 5.2 as written: G1, G2, G3, G5 each closer to preferential than to random): house graph **not failed**.
  Measured: G3 is closer to the random baseline (separation between the two null models about 0.7 pooled SD, too small to
  discriminate), and G5 likewise (about 1.1 SD). The rule counts these as votes it cannot back.
- **Adjusted** (only metrics whose null models differ by more than 3 pooled SD, need at least two): house **failed**, mesh
  **not failed**, recency-biased **not failed**.

Measured on the house graph (before the G2/G3 fix, so G2 and G3 are not quoted): G1 top5 0.895 (random baseline 0.44,
preferential 0.59); G10 with top-5 hubs removed, largest connected component 0.11 (random 0.54). After the fix, G2 and G3 separate
the house from the random baseline by 3.4 SD and 0.7 SD respectively (see the adjusted reading). These are the
instrument's response to a known house, not a measurement of memb.

## 6. claude CLI headless with the plugin

Script: `scripts/battle-curator/claude_headless.py`. Plugin built from `packages/cowork` plus a copy of memb.exe; scratch
profile seeded with 1 topic and 1 fact.

- `claude --version` 2.1.336. `claude -p --plugin-dir <plugin> --output-format stream-json` loads the plugin and offers all
  18 memb tools (`mcp__plugin_memb_memb__*`) headless.
- The run ended immediately: `Not logged in · Please run /login`. `claude auth status` reports `loggedIn: false`.
- Conclusion: the plugin is loadable headless; stage 7 through the CLI needs the owner to sign in on this machine first.
  No credentials were requested or entered.

## 7. Cost projection for stages 1 to 7 (for the owner's decision 1, not yet approved)

Measured per call (agy, the primary): summary about 9 s and about 11.9k tokens total; curate about 23 s and about 16.5k
tokens. Stage 0 spend: about 37 agy calls and about 21 codex calls.

Estimate, with the plan's sizes (stage 1 about 36 sessions; stages 2 to 4 similar; stage 5 run to 600 to 1,000 nodes;
stages 6 and 7 small). Assumes each session is one chunk (one summary call each), about 3 curate runs per simulated week
plus repeats for the backlog, generator and judge calls at about 10 s and about 12k tokens each, judge double-check 10%:

| Item | Calls | Wall (sequential) | Tokens (approx) |
|---|---|---|---|
| Summaries (about 500 chunks) | ~500 | ~80 min | ~6.0M |
| Curate runs (about 60) | ~60 | ~25 min | ~1.0M |
| Generator and judge (about 250) | ~250 | ~40 min | ~3.0M |
| **Total** | **~810 agy calls** | **~2.5 h** | **~10M** |

Uncertainty: about plus or minus 50%. The stage 5 size dominates. Codex is not a usable fallback until its over-deferral is
understood, so the quota risk is all on agy. No quota or rate-limit message appeared in any stage 0 run, and the ceiling
on the agy plan was not observable from here.

## 8. Decisions needed before stage 1

1. **Budget** (decision 1, unset): approve roughly 810 agy calls, about 10M tokens, about 2.5 h sequential, or set a lower
   ceiling. Stage 1 alone is about 60 calls.
2. **Graph-life rule** (plan 5.2): the literal rule does not flag a house. Adopt the adjusted rule, or redefine the
   pre-registered rule before stage 3? This is a pre-registration change, so it is the owner's call, not the harness's.
3. **Codex fallback**: its curation returns `[]` on this protocol in 2 of 2 runs. Either drop it from the curation fallback
   plan (summaries only), or look into the codex prompt in a separate ticket before stage 1.
4. **Stage 7 via the CLI**: needs `claude auth login` on this machine by the owner. Otherwise the harness-driven version.
5. **Product findings** (no fix made here, for tickets if the owner wants them): F-S0-1 the 200-node catalog cap (documented
   in `wiki/Operations.md`, shapes every long-run result); F-S0-2 codex over-deferral; F-S0-3 agy invents a property
   (x4). Each needs a ticket on the owner's word.

## 9. What stage 0 does not show

- Whether agy's invention rate is stable: two runs of one small set are not a rate.
- The f6 miss, the unmatched node and the duplicate: read by hand, not yet.
- Anything about graph life in a real graph: the instrument is validated on hand-built graphs only.
- Real models on the full world: the mini world is 7 sessions; the full world is stage 1 onward.

## 10. Files

- `scripts/battle-curator/graphlife.py` (self-test PASS), `score.py` (self-test PASS), `common.py`, `fake_model.py`,
  `probes.py`, `preflight.py`, `calibrate.py`, `world_mini.py`, `claude_headless.py`.
- Scratch outputs (not committed): `%TEMP%\bc0\probes`, `%TEMP%\bc0\pf-agy`, `%TEMP%\bc0\pf-codex`, `%TEMP%\bc0\cal`,
  `%TEMP%\bc0\cal2`, `%TEMP%\bc0\claude-hl`.
- Ticket: memberberries/release/T076 (kept in build; not moved to verify, so kb-qa has not run). Commit not made.
