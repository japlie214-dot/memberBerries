# T024 and T034: sign-off of the departures from the Phase 1-4 plans (2026-11-30)

## T1 checkpoint

Claim: every deliberate departure from the Phase 1-4 plans is in the ledger (`wiki/Phase-Coverage.md`, section "Departure
approvals (T024)", rows 1 to 25) and is approved by the user or ticketed; and every requirement row of the table at the top of that
file is either built or points at the ticket that tracks what is still open.

### Departures (rows 1 to 25)

| ledger rows | what | decision | source |
|---|---|---|---|
| 1 to 16, 18, 19 | LanceDB to redb, no managed llama-server, stdio, generic tools, per-host hooks, secret reject, no sidecar, packaging, CLI-only session inspect, query LRU in the MCP server, reversible consolidation, one-way mirror, no GPU tier, headless-CLI curation, no f32 rescore, adjacency edges, shared embedding service, Snowflake backend | Approved | user, 2026-11-26 ("I approve all of them except the 45 ms check"); 18 and 19 approved the same day |
| 17 | knowledge-base version check on every query | Rejected, ticket T029 (done) | user, 2026-11-26 |
| 20 to 25 | agy has no prompt-submit retrieval; hook latency target under 8 ms not met; no `claude -p` backend (T026, future); no topic-slug upsert; parameter differences; no `init` | Approved | user, 2026-11-30 ("T024 T034: yes to all"; recorded by the worker, the approval is the user's) |

No row was rejected on 2026-11-30, so no new ticket follows from T034. The only rejected row (17) became T029.
Row 21 quotes the measured hook latency from `evidence/t040-hook-latency.md` (0.23, 2.25, 0.37, 0.39 s); the plan's target is under 8 ms.
The earlier T034 text "median about 75 ms" is not in any evidence file and is not repeated in the ledger.

### Requirement table (top of the ledger)

The sign-off approves departures, not build status. Rows that still say Open or Partial now name their ticket:

| row | open item | ticket |
|---|---|---|
| Phase 3 Layer 1/2 curation | unattended run with the real CLIs | T014 |
| Phase 4 routine | restart, wake and long-run behaviour | T014 |
| Phase 4 logon task | run at logon, long unattended run | T014 |
| Shared design, hooks | real model-driven sessions per host (Antigravity done in T013) | T027 (Codex), T005 (Claude Desktop and the rest of host verification) |
| Phase 3 source chunk pointers | raw chunk deletion lifecycle; source pointer on a retraction | T048 (new, backlog, needs the user's build-or-accept decision) |
| Phase 3 direct model APIs and CLI backends | no direct model APIs, no `claude -p` | approved departures, rows 14 and 22 |

Rows whose text said "no recorded user approval yet (T024)" (per-type tools, `session_inspect`, consolidation, mirror) now cite the approved departure rows.

## What changed

Only `wiki/Phase-Coverage.md` (rows 20 to 25, an approval sentence, ticket citations on open rows, stale "no approval yet" text) and this file. No code, no version change
(the text ships in no package), nothing deleted. Retirement checklist step 2 (explicit approval of every replacement or omission) is met for the departures;
open requirements are tracked by tickets, not closed. Steps 1, 3 and 4 (host verification, Kanban QA review of the ledger, deleting the four phase
directories) are still open and are not part of these tickets.
