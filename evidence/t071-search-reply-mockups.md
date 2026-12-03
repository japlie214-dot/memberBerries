# T071: v1 search reply mockups

Status: mockups for review. Design only: no source, test or doc file was changed. Ticket: memberberries/release/T071. Written 2026-12-02 against HEAD 8403db6 (0.26.0) plus the uncommitted T069 work in the tree.

The question from the user, after seeing a first mockup: make the v1 search output more informative and better structured, so it is easier to read. This document shows three alternative replies for the same three scenarios, measures them against today's real reply, and recommends one. Nothing here is a decision; section 11 lists the questions that need one.

Voice rules applied throughout come from the project identity (VOICE.md): the fact first, fixed sentences, concrete verbs, the reason for a degraded answer first, no private detail. Words: node, form, pocket, edge, label, notice.

## 1. What a search reply is today (measured)

Method: I copied the release binary (`target\release\memb.exe`, memb 0.26.0) to a temp folder, started `memb mcp` over stdio in a temp profile (all `MEMB_*` cleared, a throwaway `MEMB_DAEMON_TASK_NAME`, a temp `MEMB_DATA_DIR`), created a synthetic store of 10 nodes (3 topics, 4 facts, 3 claims, with edges) through `remember`, and called `search`. For the degraded case I chose an embedding backend that does not listen (loopback port 9). The real data folder, the real store, the daemon and the plugin processes were not touched. The probe script and its raw output are in the session scratchpad, not in the repo.

What came back:

- The reply is one `content` block of type `text` whose text is compact JSON, plus `isError`. There is no `structuredContent`.
- Shape: `{"nodes":[...]}`, plus `"notice":"..."` when the backend was chosen but did not answer.
- Each node is the full stored record, keys in alphabetical order (the JSON library sorts them), so `created_at_ms` comes first and `title` comes near the end. One node of the eight returned, exactly as sent (pretty-printed here for reading; on the wire it is one line):

```json
{
 "created_at_ms": 1796203781972,
 "desc": "The daemon task could not start at logon because its exe path pointed into the redirected package folder.",
 "edges": [
  {
   "label": "about",
   "to": 2
  },
  {
   "label": "about",
   "to": 1
  }
 ],
 "form": "fact",
 "form_version": 1,
 "id": 7,
 "pocket": "memory",
 "properties": {},
 "status": "active",
 "title": "Task logon failed with 0x80070002",
 "updated_at_ms": 1796203781972
}
```

- The empty reply is exactly `{"nodes":[]}` (12 bytes). It does not say whether the pocket is empty or the query matched nothing.
- The degraded notice is 177 characters: `The embedding search is unavailable right now, so these results come from keyword matching only and may miss nodes that are related in meaning. Retry later for a fuller answer.`. It starts with how the backend feels, not with what the reader gets.
- The reply says nothing about why a node is listed (a direct hit, the parent fact of a claim, an edge neighbour, a claim of a fact), no score, no peer titles on edges, no incoming edges (a fact does not show its claims) and no counts.
- About 128 of the roughly 334 bytes of each node are fixed boilerplate that search never needs: two millisecond timestamps, `form_version`, `pocket`, `status` (search lists active nodes only: the store filters on it), and an empty `properties`.

Size of the real replies from the probe (8 nodes listed): clean 2671 B (~742 tokens), degraded 2859 B, empty 12 B. Token figures in this document are an estimate (bytes / 3.6); no tokenizer was available offline.

How hosts show it: `evidence/t013-hosts.md` records host-issued `search` calls on Codex (`{"notes":[]}`, `isError: false`, from before the T064 rename) and tool results on the Claude and Antigravity paths. All of that evidence is about `content[].text`. Nothing in the repo says whether any of the three hosts forwards `structuredContent` to the model or shows it to the person, and I did not test that. So one text block is the only carrier known to work, and any design that adds `structuredContent` needs a host check first (question 1).

The uncommitted T069 work in the tree already changes the reply to `{"nodes":[...],"partial":bool,"degraded":[...]}` (both always present) plus the fixed `notice` string when `embed_offline` is raised. Its flags are `embed_offline`, `embed_pending`, `edges_capped` (the listing ran out of slots while arrows from listed nodes still led to nodes it did not list) and `claims_capped`. The designs below keep those names and meanings. They change one thing: `notice` (a string) becomes `notices` (a list with one fixed sentence per raised flag), which is a rename of a key that has never shipped in a release.

## 2. Decisions common to all three designs

| Axis | Decision | Why |
|---|---|---|
| Per-node fields | `id`, `form`, `title`, `desc` (excerpt), `match`, `score`, `edges`, `via` (related nodes only). Dropped from search replies: `created_at_ms`, `updated_at_ms`, `form_version`, `pocket` (once per reply), `status`, empty `properties`, `supersedes`. `inspect` still returns the full record. | A hit needs to be recognised and followed; the full record is one `inspect` away. Saves about a third of each node. |
| `desc` excerpt | The text with whitespace collapsed, at most 140 characters, cut at the last word boundary, ending in `…` when cut. Fixed rule: the same text always gives the same excerpt. | Bounded size; the `…` is the truncation marker; the full text is `inspect <id>`. |
| `match` | `keyword`, `meaning` (embedding), `both`, or `edge` (reached through an edge, never matched on its own text). | Tells the agent how much to trust a hit and why it is listed. Under `embed_offline` every direct hit is `keyword`. |
| `score` | The fused score divided by the best direct hit's score, two decimals, so the best hit is 1.00. Direct hits only. | A fused rank score is not a probability. A relative number says "how far behind the best", and cannot be misread as "92% sure". |
| `edges` | Up to 4 per node: `label`, `dir` (`out`, `in` or `both`, always read from the node that carries it), `to` (peer id), `title` (peer title, 60 characters at most, then `…`). Out edges first in declared order, then in edges newest first. `edges_more` (or `(+N more)`) when cut. | Shows structure at a glance, including the claims that cite a fact (incoming edges are new). Peers are in the same pocket: there are no cross-pocket edges in v1. |
| `via` | For a related node: the edge that led to it, `{id, label, dir}`, with `dir` read from the related node and `id` the direct hit it hangs off. | One vocabulary for edges and for via. |
| Order | Direct hits by score; related nodes in the listing order T067 already produces (parent fact of a claim, edge neighbours, claims of fact seeds). | No new ranking. |
| Size bound | The listing cap stays what T067 sets (8 today); `edges` 4 per node; excerpt 140 characters; peer title 60. Every cut has a marker: `…`, `edges_more` / `(+N more)`, and the T069 flags for a full listing. | A reply is bounded by construction and says when it was cut. |
| Flags (T069) | `partial` and `degraded` always present; one fixed sentence per raised flag, in `notices` (JSON) or on a `PARTIAL ·` line (text). | Same names and meanings as T069. |
| Key order | Stable and human-first: `summary`, `pocket`, `partial`, `degraded`, `notices`, then the groups; per node `id`, `form`, `title`, `desc`, `match`, `score`, `via`, `edges`, `edges_more`. | Today's alphabetical order scatters the fields a reader wants. Needs the JSON library's order-preserving mode (or a hand-written serialiser). |

Fixed sentences (voice: reason first, no apology, no private detail; each keeps the phrase "keyword matching only" that the T060 tests match on):

- `embed_offline`: `keyword matching only: the embedding backend did not answer; nodes related in meaning may be missing.`
- `embed_pending`: `keyword matching only for some nodes: their embeddings are still being built; nodes related in meaning may be missing.`
- `edges_capped`: `the listing is full: arrows from listed nodes lead to nodes not listed; inspect an id to follow them.`
- `claims_capped`: `the listing is full: some facts here have claims not listed; inspect the fact to see them.`
- No match: `0 nodes match. The pocket holds N active nodes.` and, for an empty pocket, `The pocket holds 0 nodes. remember writes the first.` Counts only: no path, no query text.

## 3. The three scenarios

All three use the synthetic store of section 1.

1. **Clean hybrid search**, Memory Pocket. Query: "why did the daemon task fail at logon after the redirect". Three direct hits (a fact matched by keyword and meaning, two facts matched by meaning), then four related nodes: the two topics the best fact is about, the claim that cites it, and the claim that cites another hit.
2. **Degraded search.** Query: "daemon task logon". The embedding backend did not answer, so `embed_offline`; the listing is full while arrows still lead to unlisted nodes, so `edges_capped`. This scenario assumes a slightly larger store than the probe's (four more facts about the daemon task, ids 11 to 14), so that the topic hit shows the per-node cap `(+2 more)`.
3. **Empty result.** Query: "quarterly sales forecast spreadsheet". The pocket holds 10 active nodes.

Mockups are generated from one data model by a script (`gen2.py`, scratchpad), so the three designs show the same content and the sizes below are measured on the exact text. The scores, `match` values and `via` links are illustrative: today's search does not expose them (section 9).


## 4. Design A: flat enriched list (today's shape, richer)

`nodes` stays one ranked array; every node gains `match`, `score`, `via` and richer `edges`; `pocket`, `count`, `partial`, `degraded`, `notices` go on top. The reply is one text block holding compact JSON, as today. Smallest change for anything that already reads `nodes`.

### A1. Clean hybrid search (pretty-printed here; on the wire it is one line, Appendix A)

```json
{
  "pocket": "memory",
  "count": 7,
  "partial": false,
  "degraded": [],
  "notices": [],
  "nodes": [
    {
      "id": 7,
      "form": "fact",
      "title": "Task logon failed with 0x80070002",
      "desc": "The daemon task could not start at logon because its exe path pointed into the redirected package folder.",
      "match": "both",
      "score": 1.0,
      "edges": [
        {
          "label": "about",
          "dir": "out",
          "to": 2,
          "title": "Daemon task"
        },
        {
          "label": "about",
          "dir": "out",
          "to": 1,
          "title": "Windows paths"
        },
        {
          "label": "cites",
          "dir": "in",
          "to": 10,
          "title": "Moving the exe fixed the logon failure"
        }
      ]
    },
    {
      "id": 6,
      "form": "fact",
      "title": "The daemon is a console process",
      "desc": "Closing its console window ends the daemon with exit code 0xC000013A, so the window must stay open.",
      "match": "meaning",
      "score": 0.69,
      "edges": [
        {
          "label": "about",
          "dir": "out",
          "to": 2,
          "title": "Daemon task"
        },
        {
          "label": "cites",
          "dir": "in",
          "to": 9,
          "title": "Keeping the window open is acceptable"
        }
      ]
    },
    {
      "id": 4,
      "form": "fact",
      "title": "Packaged apps redirect AppData writes",
      "desc": "An MSIX packaged app that writes under LOCALAPPDATA lands in a per-package folder that other programs, including Task Scheduler, cannot see.",
      "match": "meaning",
      "score": 0.64,
      "edges": [
        {
          "label": "about",
          "dir": "out",
          "to": 1,
          "title": "Windows paths"
        },
        {
          "label": "cites",
          "dir": "in",
          "to": 8,
          "title": "Redirection explains the split data folder"
        }
      ]
    },
    {
      "id": 2,
      "form": "topic",
      "title": "Daemon task",
      "desc": "The scheduled task that keeps the memb daemon running.",
      "match": "edge",
      "via": {
        "id": 7,
        "label": "about",
        "dir": "in"
      },
      "edges": [
        {
          "label": "about",
          "dir": "in",
          "to": 14,
          "title": "The task name is checked before any change"
        },
        {
          "label": "about",
          "dir": "in",
          "to": 13,
          "title": "The task starts the exe from the stable folder"
        },
        {
          "label": "about",
          "dir": "in",
          "to": 12,
          "title": "The task restarts the daemon after a crash"
        },
        {
          "label": "about",
          "dir": "in",
          "to": 11,
          "title": "The task runs only while the user is logged on"
        }
      ],
      "edges_more": 2
    },
    {
      "id": 1,
      "form": "topic",
      "title": "Windows paths",
      "desc": "How Windows redirects and resolves per-user folders for packaged apps.",
      "match": "edge",
      "via": {
        "id": 7,
        "label": "about",
        "dir": "in"
      },
      "edges": [
        {
          "label": "about",
          "dir": "in",
          "to": 7,
          "title": "Task logon failed with 0x80070002"
        },
        {
          "label": "about",
          "dir": "in",
          "to": 4,
          "title": "Packaged apps redirect AppData writes"
        }
      ]
    },
    {
      "id": 10,
      "form": "claim",
      "title": "Moving the exe fixed the logon failure",
      "desc": "Copying memb.exe to a stable folder under the profile and re-pointing the task fixed logon.",
      "match": "edge",
      "via": {
        "id": 7,
        "label": "cites",
        "dir": "out"
      },
      "edges": [
        {
          "label": "cites",
          "dir": "out",
          "to": 7,
          "title": "Task logon failed with 0x80070002"
        }
      ]
    },
    {
      "id": 8,
      "form": "claim",
      "title": "Redirection explains the split data folder",
      "desc": "The store seen by the Claude desktop app differed from the store seen by the terminal because of the package redirect.",
      "match": "edge",
      "via": {
        "id": 4,
        "label": "cites",
        "dir": "out"
      },
      "edges": [
        {
          "label": "cites",
          "dir": "out",
          "to": 4,
          "title": "Packaged apps redirect AppData writes"
        }
      ]
    }
  ]
}
```

### A2. Degraded search (abridged for reading: first node shown; exact text in Appendix A)

```json
{
  "pocket": "memory",
  "count": 6,
  "partial": true,
  "degraded": [
    "embed_offline",
    "edges_capped"
  ],
  "notices": [
    "keyword matching only: the embedding backend did not answer; nodes related in meaning may be missing.",
    "the listing is full: arrows from listed nodes lead to nodes not listed; inspect an id to follow them."
  ],
  "nodes": [
    {
      "id": 2,
      "form": "topic",
      "title": "Daemon task",
      "desc": "The scheduled task that keeps the memb daemon running.",
      "match": "keyword",
      "score": 1.0,
      "edges": [
        {
          "label": "about",
          "dir": "in",
          "to": 14,
          "title": "The task name is checked before any change"
        },
        {
          "label": "about",
          "dir": "in",
          "to": 13,
          "title": "The task starts the exe from the stable folder"
        },
        {
          "label": "about",
          "dir": "in",
          "to": 12,
          "title": "The task restarts the daemon after a crash"
        },
        {
          "label": "about",
          "dir": "in",
          "to": 11,
          "title": "The task runs only while the user is logged on"
        }
      ],
      "edges_more": 2
    },
    "... 5 more, same shape"
  ]
}
```

### A3. Empty result

```json
{
  "pocket": "memory",
  "count": 0,
  "partial": false,
  "degraded": [],
  "notices": [],
  "nodes": [],
  "total": 10
}
```

## 5. Design B: grouped JSON, summary first

Two arrays: `hits` (direct, with score and edges) and `related` (one line each: id, form, title, `via`). A `summary` string comes first and is built from the same counts as the fields, so the human line and the machine fields cannot disagree. Related nodes carry no `desc` and no `edges` of their own: the agent sees what they are and how they connect, and calls `inspect` for more. One text block, compact JSON.

### B1. Clean hybrid search

```json
{
  "summary": "7 nodes: 3 direct, 4 related.",
  "pocket": "memory",
  "partial": false,
  "degraded": [],
  "notices": [],
  "hits": [
    {
      "id": 7,
      "form": "fact",
      "title": "Task logon failed with 0x80070002",
      "desc": "The daemon task could not start at logon because its exe path pointed into the redirected package folder.",
      "match": "both",
      "score": 1.0,
      "edges": [
        {
          "label": "about",
          "dir": "out",
          "to": 2,
          "title": "Daemon task"
        },
        {
          "label": "about",
          "dir": "out",
          "to": 1,
          "title": "Windows paths"
        },
        {
          "label": "cites",
          "dir": "in",
          "to": 10,
          "title": "Moving the exe fixed the logon failure"
        }
      ]
    },
    {
      "id": 6,
      "form": "fact",
      "title": "The daemon is a console process",
      "desc": "Closing its console window ends the daemon with exit code 0xC000013A, so the window must stay open.",
      "match": "meaning",
      "score": 0.69,
      "edges": [
        {
          "label": "about",
          "dir": "out",
          "to": 2,
          "title": "Daemon task"
        },
        {
          "label": "cites",
          "dir": "in",
          "to": 9,
          "title": "Keeping the window open is acceptable"
        }
      ]
    },
    {
      "id": 4,
      "form": "fact",
      "title": "Packaged apps redirect AppData writes",
      "desc": "An MSIX packaged app that writes under LOCALAPPDATA lands in a per-package folder that other programs, including Task Scheduler, cannot see.",
      "match": "meaning",
      "score": 0.64,
      "edges": [
        {
          "label": "about",
          "dir": "out",
          "to": 1,
          "title": "Windows paths"
        },
        {
          "label": "cites",
          "dir": "in",
          "to": 8,
          "title": "Redirection explains the split data folder"
        }
      ]
    }
  ],
  "related": [
    {
      "id": 2,
      "form": "topic",
      "title": "Daemon task",
      "via": {
        "id": 7,
        "label": "about",
        "dir": "in"
      }
    },
    {
      "id": 1,
      "form": "topic",
      "title": "Windows paths",
      "via": {
        "id": 7,
        "label": "about",
        "dir": "in"
      }
    },
    {
      "id": 10,
      "form": "claim",
      "title": "Moving the exe fixed the logon failure",
      "via": {
        "id": 7,
        "label": "cites",
        "dir": "out"
      }
    },
    {
      "id": 8,
      "form": "claim",
      "title": "Redirection explains the split data folder",
      "via": {
        "id": 4,
        "label": "cites",
        "dir": "out"
      }
    }
  ]
}
```

### B2. Degraded search (abridged for reading; exact text in Appendix A)

```json
{
  "summary": "partial · 6 nodes: 3 direct, 3 related.",
  "pocket": "memory",
  "partial": true,
  "degraded": [
    "embed_offline",
    "edges_capped"
  ],
  "notices": [
    "keyword matching only: the embedding backend did not answer; nodes related in meaning may be missing.",
    "the listing is full: arrows from listed nodes lead to nodes not listed; inspect an id to follow them."
  ],
  "hits": [
    {
      "id": 2,
      "form": "topic",
      "title": "Daemon task",
      "desc": "The scheduled task that keeps the memb daemon running.",
      "match": "keyword",
      "score": 1.0,
      "edges": [
        {
          "label": "about",
          "dir": "in",
          "to": 14,
          "title": "The task name is checked before any change"
        },
        {
          "label": "about",
          "dir": "in",
          "to": 13,
          "title": "The task starts the exe from the stable folder"
        },
        {
          "label": "about",
          "dir": "in",
          "to": 12,
          "title": "The task restarts the daemon after a crash"
        },
        {
          "label": "about",
          "dir": "in",
          "to": 11,
          "title": "The task runs only while the user is logged on"
        }
      ],
      "edges_more": 2
    },
    "... 2 more, same shape"
  ],
  "related": [
    {
      "id": 1,
      "form": "topic",
      "title": "Windows paths",
      "via": {
        "id": 7,
        "label": "about",
        "dir": "in"
      }
    },
    "... 2 more, same shape"
  ]
}
```

### B3. Empty result

```json
{
  "summary": "0 nodes match. The pocket holds 10 active nodes.",
  "pocket": "memory",
  "partial": false,
  "degraded": [],
  "notices": [],
  "hits": [],
  "related": []
}
```

## 6. Design C: text outline

The text block is a plain outline, written for reading by an agent or a person: a header line, a `PARTIAL ·` line per raised flag first, then `DIRECT` and `RELATED`. Arrows read from the node on their line: `→ label #id title` is an edge out of it, `← label #id title` an edge into it, `↔` both ways. A reply with no `PARTIAL ·` line is complete. The same data as B can travel as `structuredContent` for programs, once a host check shows that no host duplicates it into the model's context (question 1); until then programs use `memb search --json` (prints B).

### C1. Clean hybrid search

```text
7 nodes in pocket memory: 3 direct, 4 related.

DIRECT
#7 fact · Task logon failed with 0x80070002 · both 1.00
   The daemon task could not start at logon because its exe path pointed into the redirected package folder.
   → about #2 Daemon task  → about #1 Windows paths  ← cites #10 Moving the exe fixed the logon failure
#6 fact · The daemon is a console process · meaning 0.69
   Closing its console window ends the daemon with exit code 0xC000013A, so the window must stay open.
   → about #2 Daemon task  ← cites #9 Keeping the window open is acceptable
#4 fact · Packaged apps redirect AppData writes · meaning 0.64
   An MSIX packaged app that writes under LOCALAPPDATA lands in a per-package folder that other programs, including Task Scheduler, cannot see.
   → about #1 Windows paths  ← cites #8 Redirection explains the split data folder

RELATED
#2 topic · Daemon task · ← about #7
#1 topic · Windows paths · ← about #7
#10 claim · Moving the exe fixed the logon failure · → cites #7
#8 claim · Redirection explains the split data folder · → cites #4
```

### C2. Degraded search

```text
PARTIAL · keyword matching only: the embedding backend did not answer; nodes related in meaning may be missing.
PARTIAL · the listing is full: arrows from listed nodes lead to nodes not listed; inspect an id to follow them.
6 nodes in pocket memory: 3 direct, 3 related.

DIRECT
#2 topic · Daemon task · keyword 1.00
   The scheduled task that keeps the memb daemon running.
   ← about #14 The task name is checked before any change  ← about #13 The task starts the exe from the stable folder  ← about #12 The task restarts the daemon after a crash  ← about #11 The task runs only while the user is logged on  (+2 more)
#7 fact · Task logon failed with 0x80070002 · keyword 0.74
   The daemon task could not start at logon because its exe path pointed into the redirected package folder.
   → about #2 Daemon task  → about #1 Windows paths  ← cites #10 Moving the exe fixed the logon failure
#6 fact · The daemon is a console process · keyword 0.50
   Closing its console window ends the daemon with exit code 0xC000013A, so the window must stay open.
   → about #2 Daemon task  ← cites #9 Keeping the window open is acceptable

RELATED
#1 topic · Windows paths · ← about #7
#10 claim · Moving the exe fixed the logon failure · → cites #7
#9 claim · Keeping the window open is acceptable · → cites #6
```

### C3. Empty result

```text
0 nodes match in pocket memory. The pocket holds 10 active nodes.
```

## 7. Size and cost

Measured on the exact wire text of each reply (the text block). Tokens are an estimate (bytes / 3.6). "10 hits" is six direct hits plus four related nodes (the current column is the real 8-node reply scaled by 10/8).

| Reply | Clean (7 nodes; current: 8) | Degraded | Empty | 10 hits |
|---|---|---|---|---|
| Today | 2671 B / ~742 tok | 2859 B / ~794 tok | 12 B / ~3 tok | 3339 B / ~927 tok |
| A flat enriched | 2878 B / ~799 tok | 2627 B / ~730 tok | 94 B / ~26 tok | 3660 B / ~1017 tok |
| B grouped JSON | 1735 B / ~482 tok | 2013 B / ~559 tok | 146 B / ~41 tok | 2588 B / ~719 tok |
| C text outline | 1099 B / ~305 tok | 1338 B / ~372 tok | 65 B / ~18 tok | 1701 B / ~472 tok |

Per hit at ten hits: today about 334 B, A about 366 B, B about 259 B, C about 170 B. Against today at ten hits: A +9 percent, B -23 percent, C -50 percent. A carries about twice the information of today's reply (why, score, labelled edges with peer titles, incoming edges) for about the same bytes, because the boilerplate fields are gone. B and C also stop repeating a description and an edge list for nodes the agent only needs to recognise. The agent's context window is the scarce resource, so the bytes per useful fact matter more than the headline size.


## 8. Comparison

| | A flat enriched | B grouped JSON | C text outline |
|---|---|---|---|
| Agent reads fastest | Slowest: related nodes look like hits; the reader must scan `match` | Good: groups are explicit, `summary` states the counts | Best: outline, arrows and one line per related node read at a glance |
| Person reads it in a host tool pane | A wall of one-line JSON | Same | Readable as it is |
| Program parses it | Trivial | Trivial | Needs the `structuredContent` copy or `--json`; do not parse the outline |
| Extends to pockets and forms (more fields, form-specific properties) | Easy: add keys | Easy: add keys | Needs a rendering rule per new field (`properties` lines) |
| Bytes at 10 hits | about the same as today | about 23 percent less | about 50 percent less |
| Backward compatible with a reader of `nodes` | Closest: `nodes` stays | No: `hits` and `related` replace it | No: not JSON |
| Machine fields and human text agree | By construction (one text) | By construction (`summary` from the same counts) | By construction in one text; with `structuredContent` they come from one data model and a test compares them |
| Implementation | Smallest | Small | Largest: a renderer and its tests, plus `--json` |

## 9. What each design needs from the code (not built; for T071's plan)

- **`match` and `via`**: today `memb_rag::select` composes four lists (seeds, parent facts of claim seeds, edge neighbours, claims of fact seeds) and the final listing is a plain list of nodes, so provenance is lost. It must return the role and the node that led to each. For keyword versus meaning per direct hit, the fusion step has both ranked lists and can say which list a hit came from. This is a change in `memb-rag`, small to moderate.
- **Incoming edges with labels**: the T067 in-memory adjacency stores outgoing neighbours by id. A reply needs labelled in-edges and peer titles; the node map is already loaded, so the adjacency needs a labelled reverse index. Moderate.
- **Score**: the best direct hit's score is known when the listing is built; dividing is trivial.
- **Key order**: the JSON library sorts keys alphabetically today. Stable human-first order needs its order-preserving mode or a hand-written serialiser. Either way a test pins the order.
- **Flags and sentences**: T069 already raises the flags; the sentences move into one fixed table and `notice` becomes `notices`.
- **CLI**: `memb search <query>` prints the same reply (`main.rs`); with C it would print the outline (what a person at a terminal wants) and gain `--json`.
- **Not covered here**: the prompt-submit hook's injected text is a separate surface that reads the library, not this reply. C's line format could be reused there later; that is outside T071.
- **Privacy**: the reply carries node text (titles, excerpts) because that is what a search returns. Counts, flag names and fixed sentences carry no path, query or credential. With pockets, edges never cross pockets, so a peer title always comes from the same pocket. The T060 privacy scan applies unchanged.

## 10. Recommendation

**C as the text block agents read, with B's data as `structuredContent` once a host check passes; B alone as the fallback.** Reasons:

1. The reader that matters most is a model with a limited context window, and the person looking at a host tool pane. C is about half the bytes of today's reply at ten hits and the only design a person can read without a formatter.
2. B is the best machine-readable form and the right fallback: it is about a quarter smaller than today's, grouped, and parses without help. If the host check shows a host mishandles `structuredContent`, ship B as the single text block and keep C for `memb search` in a terminal.
3. A is the cheapest to build and the closest to today's shape, but it keeps the wall of JSON and mixes direct and related nodes in one list, which is the thing the user asked to fix.

What the T069 flags look like inside it: in C, one `PARTIAL · <fixed sentence>` line per raised flag above the header, in the fixed flag order, so the reason is the first thing read (section 6, C2). In B, `partial`, `degraded` and `notices` come right after `summary` (section 5, B2). `partial` and `degraded` are always present in JSON; absence of a `PARTIAL ·` line means complete in text.

## 11. Compatibility with what exists today

1.0.0 has not shipped, so keys may be renamed outright. The current keys and what happens to them under the recommendation:

| Today | Under B (and the JSON copy of C) |
|---|---|
| `nodes` (array of full records) | `hits` (direct) and `related` (one-liners); `inspect` keeps the full record |
| `notice` (string, T060; T069 keeps it for `embed_offline`) | `notices` (list, one sentence per raised flag) |
| `partial`, `degraded` (T069, in the tree) | unchanged, always present |
| per node `created_at_ms`, `updated_at_ms`, `form_version`, `pocket`, `status`, `properties`, `supersedes` | not in search replies; `pocket` once per reply |
| per node `edges` items `{label, to}` | `{label, dir, to, title}`; incoming edges added |
| new | `summary`, `match`, `score`, `via`, `edges_more` |

In-repo readers that parse `nodes` and would change: `crates/memb/tests/stdio.rs`, `errors.rs`, `background_build.rs`, `config.rs`; the scripts `smoke-packages.py`, `search-compat-rehearsal.py`, `node-compat-rehearsal.py`, `edge-compat-rehearsal.py`, `form-compat-rehearsal.py`, `migration-rehearsal.py`; the plugin skill text under `packages/*`. The viewer reads its own feed and is not affected. Older programs that read the store are unaffected: this is the tool reply, not the stored data.

## 12. Open questions for the user

1. **Text outline or JSON for the body agents read?** I recommend C (text) with B's JSON as `structuredContent` after a host check, and B alone if any host mishandles it. The check is a small test in each of Claude Code, Codex and Antigravity: does the model's context receive both blocks (double cost), only the text, or only the structured copy? Do you want the check as part of T071, or should v1 ship B alone and keep C for the terminal?
2. **Incoming edges and peer titles on every direct hit?** They show which claims cite a fact and add about a quarter of a hit's bytes; related nodes stay one line. I recommend yes, at most 4 edges per node with `(+N more)`.
3. **A number for `score` at all?** It is relative to the best hit (1.00), never a probability. I recommend showing it for direct hits only; the alternative is to drop it and rely on order plus `match`.
4. **Rename outright?** Replace `nodes` and `notice`, and drop the boilerplate fields from search replies, with no period where both shapes are sent (as T061 and T064 did). I recommend yes, since nothing has shipped.

## Appendix A. Exact wire text (what the text block carries)

Each block is exactly the characters sent. A and B are compact JSON on one line.

**A / clean** (2878 bytes)

```json
{"pocket":"memory","count":7,"partial":false,"degraded":[],"notices":[],"nodes":[{"id":7,"form":"fact","title":"Task logon failed with 0x80070002","desc":"The daemon task could not start at logon because its exe path pointed into the redirected package folder.","match":"both","score":1.0,"edges":[{"label":"about","dir":"out","to":2,"title":"Daemon task"},{"label":"about","dir":"out","to":1,"title":"Windows paths"},{"label":"cites","dir":"in","to":10,"title":"Moving the exe fixed the logon failure"}]},{"id":6,"form":"fact","title":"The daemon is a console process","desc":"Closing its console window ends the daemon with exit code 0xC000013A, so the window must stay open.","match":"meaning","score":0.69,"edges":[{"label":"about","dir":"out","to":2,"title":"Daemon task"},{"label":"cites","dir":"in","to":9,"title":"Keeping the window open is acceptable"}]},{"id":4,"form":"fact","title":"Packaged apps redirect AppData writes","desc":"An MSIX packaged app that writes under LOCALAPPDATA lands in a per-package folder that other programs, including Task Scheduler, cannot see.","match":"meaning","score":0.64,"edges":[{"label":"about","dir":"out","to":1,"title":"Windows paths"},{"label":"cites","dir":"in","to":8,"title":"Redirection explains the split data folder"}]},{"id":2,"form":"topic","title":"Daemon task","desc":"The scheduled task that keeps the memb daemon running.","match":"edge","via":{"id":7,"label":"about","dir":"in"},"edges":[{"label":"about","dir":"in","to":14,"title":"The task name is checked before any change"},{"label":"about","dir":"in","to":13,"title":"The task starts the exe from the stable folder"},{"label":"about","dir":"in","to":12,"title":"The task restarts the daemon after a crash"},{"label":"about","dir":"in","to":11,"title":"The task runs only while the user is logged on"}],"edges_more":2},{"id":1,"form":"topic","title":"Windows paths","desc":"How Windows redirects and resolves per-user folders for packaged apps.","match":"edge","via":{"id":7,"label":"about","dir":"in"},"edges":[{"label":"about","dir":"in","to":7,"title":"Task logon failed with 0x80070002"},{"label":"about","dir":"in","to":4,"title":"Packaged apps redirect AppData writes"}]},{"id":10,"form":"claim","title":"Moving the exe fixed the logon failure","desc":"Copying memb.exe to a stable folder under the profile and re-pointing the task fixed logon.","match":"edge","via":{"id":7,"label":"cites","dir":"out"},"edges":[{"label":"cites","dir":"out","to":7,"title":"Task logon failed with 0x80070002"}]},{"id":8,"form":"claim","title":"Redirection explains the split data folder","desc":"The store seen by the Claude desktop app differed from the store seen by the terminal because of the package redirect.","match":"edge","via":{"id":4,"label":"cites","dir":"out"},"edges":[{"label":"cites","dir":"out","to":4,"title":"Packaged apps redirect AppData writes"}]}]}
```

**A / degraded** (2627 bytes)

```json
{"pocket":"memory","count":6,"partial":true,"degraded":["embed_offline","edges_capped"],"notices":["keyword matching only: the embedding backend did not answer; nodes related in meaning may be missing.","the listing is full: arrows from listed nodes lead to nodes not listed; inspect an id to follow them."],"nodes":[{"id":2,"form":"topic","title":"Daemon task","desc":"The scheduled task that keeps the memb daemon running.","match":"keyword","score":1.0,"edges":[{"label":"about","dir":"in","to":14,"title":"The task name is checked before any change"},{"label":"about","dir":"in","to":13,"title":"The task starts the exe from the stable folder"},{"label":"about","dir":"in","to":12,"title":"The task restarts the daemon after a crash"},{"label":"about","dir":"in","to":11,"title":"The task runs only while the user is logged on"}],"edges_more":2},{"id":7,"form":"fact","title":"Task logon failed with 0x80070002","desc":"The daemon task could not start at logon because its exe path pointed into the redirected package folder.","match":"keyword","score":0.74,"edges":[{"label":"about","dir":"out","to":2,"title":"Daemon task"},{"label":"about","dir":"out","to":1,"title":"Windows paths"},{"label":"cites","dir":"in","to":10,"title":"Moving the exe fixed the logon failure"}]},{"id":6,"form":"fact","title":"The daemon is a console process","desc":"Closing its console window ends the daemon with exit code 0xC000013A, so the window must stay open.","match":"keyword","score":0.5,"edges":[{"label":"about","dir":"out","to":2,"title":"Daemon task"},{"label":"cites","dir":"in","to":9,"title":"Keeping the window open is acceptable"}]},{"id":1,"form":"topic","title":"Windows paths","desc":"How Windows redirects and resolves per-user folders for packaged apps.","match":"edge","via":{"id":7,"label":"about","dir":"in"},"edges":[{"label":"about","dir":"in","to":7,"title":"Task logon failed with 0x80070002"},{"label":"about","dir":"in","to":4,"title":"Packaged apps redirect AppData writes"}]},{"id":10,"form":"claim","title":"Moving the exe fixed the logon failure","desc":"Copying memb.exe to a stable folder under the profile and re-pointing the task fixed logon.","match":"edge","via":{"id":7,"label":"cites","dir":"out"},"edges":[{"label":"cites","dir":"out","to":7,"title":"Task logon failed with 0x80070002"}]},{"id":9,"form":"claim","title":"Keeping the window open is acceptable","desc":"The user chose to keep the console window because it doubles as a log monitor.","match":"edge","via":{"id":6,"label":"cites","dir":"out"},"edges":[{"label":"cites","dir":"out","to":6,"title":"The daemon is a console process"}]}]}
```

**A / empty** (94 bytes)

```json
{"pocket":"memory","count":0,"partial":false,"degraded":[],"notices":[],"nodes":[],"total":10}
```

**B / clean** (1735 bytes)

```json
{"summary":"7 nodes: 3 direct, 4 related.","pocket":"memory","partial":false,"degraded":[],"notices":[],"hits":[{"id":7,"form":"fact","title":"Task logon failed with 0x80070002","desc":"The daemon task could not start at logon because its exe path pointed into the redirected package folder.","match":"both","score":1.0,"edges":[{"label":"about","dir":"out","to":2,"title":"Daemon task"},{"label":"about","dir":"out","to":1,"title":"Windows paths"},{"label":"cites","dir":"in","to":10,"title":"Moving the exe fixed the logon failure"}]},{"id":6,"form":"fact","title":"The daemon is a console process","desc":"Closing its console window ends the daemon with exit code 0xC000013A, so the window must stay open.","match":"meaning","score":0.69,"edges":[{"label":"about","dir":"out","to":2,"title":"Daemon task"},{"label":"cites","dir":"in","to":9,"title":"Keeping the window open is acceptable"}]},{"id":4,"form":"fact","title":"Packaged apps redirect AppData writes","desc":"An MSIX packaged app that writes under LOCALAPPDATA lands in a per-package folder that other programs, including Task Scheduler, cannot see.","match":"meaning","score":0.64,"edges":[{"label":"about","dir":"out","to":1,"title":"Windows paths"},{"label":"cites","dir":"in","to":8,"title":"Redirection explains the split data folder"}]}],"related":[{"id":2,"form":"topic","title":"Daemon task","via":{"id":7,"label":"about","dir":"in"}},{"id":1,"form":"topic","title":"Windows paths","via":{"id":7,"label":"about","dir":"in"}},{"id":10,"form":"claim","title":"Moving the exe fixed the logon failure","via":{"id":7,"label":"cites","dir":"out"}},{"id":8,"form":"claim","title":"Redirection explains the split data folder","via":{"id":4,"label":"cites","dir":"out"}}]}
```

**B / degraded** (2013 bytes)

```json
{"summary":"partial · 6 nodes: 3 direct, 3 related.","pocket":"memory","partial":true,"degraded":["embed_offline","edges_capped"],"notices":["keyword matching only: the embedding backend did not answer; nodes related in meaning may be missing.","the listing is full: arrows from listed nodes lead to nodes not listed; inspect an id to follow them."],"hits":[{"id":2,"form":"topic","title":"Daemon task","desc":"The scheduled task that keeps the memb daemon running.","match":"keyword","score":1.0,"edges":[{"label":"about","dir":"in","to":14,"title":"The task name is checked before any change"},{"label":"about","dir":"in","to":13,"title":"The task starts the exe from the stable folder"},{"label":"about","dir":"in","to":12,"title":"The task restarts the daemon after a crash"},{"label":"about","dir":"in","to":11,"title":"The task runs only while the user is logged on"}],"edges_more":2},{"id":7,"form":"fact","title":"Task logon failed with 0x80070002","desc":"The daemon task could not start at logon because its exe path pointed into the redirected package folder.","match":"keyword","score":0.74,"edges":[{"label":"about","dir":"out","to":2,"title":"Daemon task"},{"label":"about","dir":"out","to":1,"title":"Windows paths"},{"label":"cites","dir":"in","to":10,"title":"Moving the exe fixed the logon failure"}]},{"id":6,"form":"fact","title":"The daemon is a console process","desc":"Closing its console window ends the daemon with exit code 0xC000013A, so the window must stay open.","match":"keyword","score":0.5,"edges":[{"label":"about","dir":"out","to":2,"title":"Daemon task"},{"label":"cites","dir":"in","to":9,"title":"Keeping the window open is acceptable"}]}],"related":[{"id":1,"form":"topic","title":"Windows paths","via":{"id":7,"label":"about","dir":"in"}},{"id":10,"form":"claim","title":"Moving the exe fixed the logon failure","via":{"id":7,"label":"cites","dir":"out"}},{"id":9,"form":"claim","title":"Keeping the window open is acceptable","via":{"id":6,"label":"cites","dir":"out"}}]}
```

**B / empty** (146 bytes)

```json
{"summary":"0 nodes match. The pocket holds 10 active nodes.","pocket":"memory","partial":false,"degraded":[],"notices":[],"hits":[],"related":[]}
```

**C / clean** (1099 bytes)

```text
7 nodes in pocket memory: 3 direct, 4 related.

DIRECT
#7 fact · Task logon failed with 0x80070002 · both 1.00
   The daemon task could not start at logon because its exe path pointed into the redirected package folder.
   → about #2 Daemon task  → about #1 Windows paths  ← cites #10 Moving the exe fixed the logon failure
#6 fact · The daemon is a console process · meaning 0.69
   Closing its console window ends the daemon with exit code 0xC000013A, so the window must stay open.
   → about #2 Daemon task  ← cites #9 Keeping the window open is acceptable
#4 fact · Packaged apps redirect AppData writes · meaning 0.64
   An MSIX packaged app that writes under LOCALAPPDATA lands in a per-package folder that other programs, including Task Scheduler, cannot see.
   → about #1 Windows paths  ← cites #8 Redirection explains the split data folder

RELATED
#2 topic · Daemon task · ← about #7
#1 topic · Windows paths · ← about #7
#10 claim · Moving the exe fixed the logon failure · → cites #7
#8 claim · Redirection explains the split data folder · → cites #4
```

**C / degraded** (1338 bytes)

```text
PARTIAL · keyword matching only: the embedding backend did not answer; nodes related in meaning may be missing.
PARTIAL · the listing is full: arrows from listed nodes lead to nodes not listed; inspect an id to follow them.
6 nodes in pocket memory: 3 direct, 3 related.

DIRECT
#2 topic · Daemon task · keyword 1.00
   The scheduled task that keeps the memb daemon running.
   ← about #14 The task name is checked before any change  ← about #13 The task starts the exe from the stable folder  ← about #12 The task restarts the daemon after a crash  ← about #11 The task runs only while the user is logged on  (+2 more)
#7 fact · Task logon failed with 0x80070002 · keyword 0.74
   The daemon task could not start at logon because its exe path pointed into the redirected package folder.
   → about #2 Daemon task  → about #1 Windows paths  ← cites #10 Moving the exe fixed the logon failure
#6 fact · The daemon is a console process · keyword 0.50
   Closing its console window ends the daemon with exit code 0xC000013A, so the window must stay open.
   → about #2 Daemon task  ← cites #9 Keeping the window open is acceptable

RELATED
#1 topic · Windows paths · ← about #7
#10 claim · Moving the exe fixed the logon failure · → cites #7
#9 claim · Keeping the window open is acceptable · → cites #6
```

**C / empty** (65 bytes)

```text
0 nodes match in pocket memory. The pocket holds 10 active nodes.
```

## Appendix B. What was and was not verified

Verified (run, not read):
- The current reply shape, key order, sizes and degraded notice, from the real 0.26.0 release binary over stdio in a temp profile on a synthetic store.
- Search lists active nodes only (read in `memb-store` and `memb-rag`), so `status` is redundant in a search reply.
- Sizes of all mockups, computed on the exact text.

Not verified:
- How Claude Code, Codex and Antigravity display or forward `structuredContent` (nothing in the repo; not tested).
- Real token counts (estimate only).
- That `match`, `via` and labelled in-edges are cheap to produce in `memb-rag` (read, not prototyped; section 9 says what each needs).
- The scores, `match` values and related links in the mockups are illustrative; they were not produced by the search.
- Scenario 2 uses four extra facts that are not in the probe's store.
