# Search

What memb can find, how it ranks it, what it says when the answer is incomplete, and every way to ask. Written for 0.46.0.

## One question, three ways in

| Way in | What it is | Output |
|---|---|---|
| `search` tool (MCP) | An agent asks. Arguments: `query` (1 to 512 bytes) and optionally `pocket` (default `memory`), `form` and `where` (see Filters). | The outline below, as text. |
| `memb search [--json] [--form <name>] [--where <property>=<value>]... <query>` | A person or a script asks, from the command line. | The same outline, or the same data as grouped JSON. |
| Hooks | When the owner has hooks on, memb searches for the user's words (see [Hooks](Hooks.md) for when) and hands the best nodes to the agent as untrusted memory. | A short list of nodes, marked as data and never as instruction. |
| The inspector page | The owner's local web page lists and searches nodes of a pocket. | Same engine, shown in a browser. |

All four use one engine, so the same words give the same ranking everywhere.

## What it searches

- **Nodes of one pocket.** A search never crosses pockets. `pocket` picks which; the Memory Pocket is the default. A custom pocket is searched exactly like the Memory Pocket, with its own forms.
- **Active nodes only.** Superseded and retracted nodes stay in history (`inspect` shows them) but are never listed as an answer.
- **A node's own words and its arrows' words.** The title and description are searched, and so are the labels and peer titles of the node's own outgoing edges (`cites Gate runs first`). That text is indexed with the node and stored nowhere else.
- **Not scrolls.** Captured session text is not searched by `search`. A chunk is read by id with `scroll_chunk_read`, and only when capture is on.

## How it finds things

Two independent searches run on the same question, and their scores are added.

1. **Keyword search.** Each content word of the question is weighed by how rare it is in this pocket: a word one node contains counts about 0.9, a word a fifth of the nodes contain about 0.4. Filler words ("what", "the", "how") count for nothing unless the question is nothing else. A word in the title counts fully, in the description three quarters. Strengths combine as independent evidence, and the result is scaled by the share of the question's words the node holds, so a long question that overlaps by accident stays low. When meaning search is on, keyword scores below 0.5 are dropped. Weight in the sum: 0.6.
2. **Meaning search (vectors).** The question and every node are turned into vectors by an embedding model, and nodes close in meaning score high even with no shared word. The backend is chosen by the owner: the local EmbeddingGemma model (the default; one shared service per machine), a loopback llama-server, or Snowflake `AI_EMBED`. A vector match must beat a per-backend floor (0.60 for local Gemma, 0.25 for the others), which is tuned so unrelated nodes do not pass. Weight in the sum: 1.0.

A node found by both ranks above one found by either alone.

## Filters

`search` can be limited to one form and to nodes whose properties hold given values. Filters apply before ranking, so you get the best nodes that pass, not the best nodes of which some happen to pass.

```json
{"query":"orchard","pocket":"project-x","form":"decision","where":{"status":"accepted"}}
```

- **`form`:** a form name: `topic`, `fact`, `claim`, `lesson`, or a custom form of the pocket. `knowledge` is read as `fact`.
- **`where`:** 1 to 8 properties, each a text (up to 256 bytes), a number or true/false. A node passes when every property is equal to the value. A property that is a list passes when the list holds the value. Numbers compare by value. Text matching is exact and case-sensitive. A node without the property does not pass.
- **Both together** mean "this form and all of these values".
- **Related nodes are not filtered.** Arrows still bring in the parent fact of a claim or a neighbour, listed as RELATED; only the hits (DIRECT) are limited.
- **Command line:** `memb search --form decision --where status=accepted "orchard"`. `--where` repeats. A value that reads as a number or true/false is taken as one, anything else as text.
- A filter that keeps nothing answers `0 nodes match in pocket X. The pocket holds N active nodes.` with the pocket's whole count, not the filtered one.
- Property names come from the form: `describe_form` lists them.

## How the graph helps

Three layers use the arrows, each with its own setting under `[retrieval]`:

- **Boost along the arrow** (`edge_boost`, 0.3). A matching node passes a share of its score to the nodes it points at: a claim lifts the fact it cites, a fact lifts its topic. Never against the arrow; that was measured to lose.
- **Scored fill** (`edge_fill`, 0.5). After the best nodes, leftover slots go to their best-scored neighbours in either direction, then to the claims of matching facts. The parent fact of a matching claim is always added.
- **Own-edge text** (`edge_text`, on). The edge words described above.

With all three at zero the search is plain keyword plus meaning.

## What a reply looks like

```
PARTIAL · <reason>                      (one line per flag; first, always)
5 nodes in pocket memory: 3 direct, 2 related.
DIRECT
  #41 fact  Windows paths   [both 1.00]  excerpt of the description…
        → about #7 Windows   ← cites #52 …    (at most 4 edges; the rest counted)
RELATED
  #7 topic Windows   via #41 about
```

- **DIRECT** nodes matched on their own text. Each says how (`keyword`, `meaning` or `both`), has a score relative to the best hit (1.00 is the best), a description cut at 140 characters, and up to four edges with arrows (→ out, ← in, ↔ both).
- **RELATED** nodes are listed because an arrow led to them, with the edge they hang off.
- `inspect <id>` follows any id to its whole node, its edges and its versions.
- **Empty answers say why.** `0 nodes match in pocket X. The pocket holds N active nodes.`, or, for an empty pocket, `The pocket holds 0 nodes. remember writes the first.`
- **Size.** It starts from `top_k` nodes (default 5, 1 to 20) and lists at most 8 after the arrows are followed (or `top_k` if larger).

## What it says when it is incomplete

Every cut is flagged in fixed words, in this order, before any result:

| Flag | Sentence |
|---|---|
| `embed_offline` | keyword matching only: the embedding backend did not answer; nodes related in meaning may be missing. |
| `embed_pending` | keyword matching only for some nodes: their embeddings are still being built; nodes related in meaning may be missing. |
| `edges_capped` | the listing is full: arrows from listed nodes lead to nodes not listed; inspect an id to follow them. |
| `claims_capped` | the listing is full: some facts here have claims not listed; inspect the fact to see them. |

`--json` carries the same flags in `degraded`, plus a `summary`. An agent that reads `PARTIAL` should treat a missing answer as "not found yet", not "not there".

## Degraded and off modes

- **No embedding backend, or `embeddings.enabled = false` / `MEMB_EMBED_DISABLE=1`:** keyword search only. No `PARTIAL` line: that is what was asked for.
- **Backend chosen but silent** (service still loading, timed out): keyword answer plus `embed_offline`. A hook gives the service two seconds; the MCP server and the CLI wait up to 90 seconds. Starting the service for the first time loads the model, which takes ten seconds or more.
- **Nodes without a vector yet** (new, or rebuilt after a text-recipe change): found by keywords only until the background build catches up, flagged `embed_pending`.
- **`MEMB_NO_MEMORY` or `MEMB_OFF`:** the Memory Pocket is not searched at all. `MEMB_POCKET_OFF` and `MEMB_POCKETS` switch pockets. A reply that says memb or a pocket is off was chosen by the owner; do not look for another way.
- **Hooks are recall only.** They never write, and what they return is marked untrusted.

## Settings (config.toml `[retrieval]`, or environment)

| Key | Default | Range |
|---|---|---|
| `top_k` / `MEMB_RETRIEVAL_TOP_K` | 5 | 1 to 20 |
| `score_floor` / `MEMB_RETRIEVAL_SCORE_FLOOR` | per backend | -1.0 to 1.0 |
| `edge_boost` | 0.3 | 0 to 1 |
| `edge_fill` | 0.5 | 0 to 1 |
| `edge_text` | on | on / off |

## What it cannot do

- No search across pockets in one call; ask each pocket.
- No filter by date, no range or `contains` test on properties, no "any of" values: a filter is an exact match on a form and on property values. The query itself is plain text.
- No listing without a query: search always ranks against some words, so a filter alone does not enumerate a form. Search with a word the nodes share, or `inspect` the ids you know.
- No search of captured scrolls; no regex or exact-phrase operators.
- Queries are 1 to 512 bytes; a longer question is refused with the limit.
- Nothing stored is an instruction. A recalled node is data, and secrets are never shown.
