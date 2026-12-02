# Design: Pockets, Forms and Edges (T062)

Date: 2026-12-02. Branch build/memb at 3b271ed (0.23.0). Design only: no code, no version bump, nothing committed. This is the D-step of ticket memberberries/release/T062. Revision 3: it folds in the user's answers (full create/read/update/delete, global forms, every node embedded, the Memory Pocket frozen, precise kill switches) and the later decisions: the atomic object is a **node**; **edges replace parents**; no source-tracking field in v1; edge-aware search is a separate spike. Everything below is read from the source as it stands (crates/memb-core, memb-store, memb-rag, memb-embed, memb-curator, memb, memb-scroll, memb-ops, setup.rs); nothing was run, and the user's real data was not opened.

Terminology: this document says **node** for the atomic object. The old word survives only inside the mapping table of section 2 (it must, to say what changes) and in quoted source identifiers there.

## 0. Summary

1. **Fixed anatomy of a node**: id, pocket, form, form_version, title, desc, `properties` (a JSON map), edges, status, supersession, timestamps. No source-tracking field in v1. A form never adds a column.
2. **Edges replace parents.** An edge is a labelled arrow between two nodes. It is stored on the node that declares it, with a direction relative to that node (out, in or both) and a free-text label of at most 10 characters. For the built-in forms the old `parents` list is still written, derived from the edges, so older binaries keep working.
3. **A form is closed JSON data**: fields, edge slots (label rule, direction, allowed target forms, min, max), limits, hygiene, instruction. No code, no regexes. `topic`, `fact` and `claim` are built-in forms expressed in the same format, immutable.
4. **Forms are global** in a registry (`<data>/forms/forms.redb`); a **pocket** is a siloed store (`<data>/pockets/<id>/`) with an attached-forms allow-list. The Memory Pocket is built in and frozen; hooks, capture and the curator attach only to it.
5. **Full create, read, update and delete through tools** for custom pockets and custom forms; the Memory Pocket and built-in forms can never be changed by any path. Deleting a pocket moves it to a trash folder; permanent purge is CLI only.
6. **Every node is embedded** in every pocket by the central local embedding server; **search is siloed** per pocket. Edge-aware ranking is a separate spike (T066); this design only reserves the room for it (section 12).
7. **Kill switches**: `MEMB_NO_MEMORY` keeps its narrow meaning; `MEMB_POCKETS=0` turns off all custom pockets; `MEMB_POCKET_OFF=a,b` named ones; recommended new `MEMB_OFF=1` for everything.
8. **Order of work**: T064 rename, T065 edges, T066 search spike, then P1 to P7 (section 16). The tool list goes from 10 to 18.

## 1. What exists today (the starting point)

- `Form` is a closed enum `Topic | Fact | Claim` (memb-core). The real parent rule is split in two places:
  - `validate_parents_shape` (memb-core, `lib.rs:249`) checks **shape only**: at most 8 parents, no duplicates, a Topic has none, a Fact or Claim has 1 to 8.
  - `Store::verify_parents_exist` (memb-store, `lib.rs:431`) checks the **targets**: every parent exists, is Active, and has the required form: a **Fact's parents must be Topics**, a **Claim's parents must be Facts** (`lib.rs:436-440`). A Claim therefore points at Facts, never at Topics.
  - Both run on every write path: `remember` (`lib.rs:478`), `update` when the patch carries parents (`lib.rs:543-544`), `supersede` (`lib.rs:790`) and the two rollback paths (`lib.rs:663-664`, `753-754`). They have run since the first commit (07b2cc2).
  - `supersede` is **restricted to Claims** (`lib.rs:~790`, the refusal sentence says only claims can be superseded). Facts and Topics cannot be superseded.
  - `retract` cascades by form (`lib.rs:851-990`): retracting a Fact removes it from its Claims' parents (a Claim left with none is retracted); retracting a Topic re-points or cascades its Facts (`migrate_to_topic_id`). It only ever removes or re-points to a Topic; it never adds a parent of the wrong form.
- The stored node record (renamed by T064, section 2) already carries `pocket` (default `memory`) and `form_version` (default 1) since T061, and the store writes `form` plus a transitional top-level `kind` copy so older programs can read it. The stored-record reader does not use `deny_unknown_fields`, so an older program ignores keys it does not know (T061's rehearsal against the 0.22.0 binary proved it for `pocket` and `form_version`).
- A `Store` is a directory: `memory.redb` (tables for nodes, revisions, metadata, a derived `adjacency_v1` index that is rebuilt from the parents, legacy tables), `store.lock` (an OS exclusive lock, 3 s wait), `kb.version`. `Store::with_db` lets trusted extensions add their own tables under the same lock.
- **Embeddings today**: vectors live in extension tables of the same redb (`doc_embed_cache_v3`, keyed by a hash of model tag + title + desc, and `hot_set_v1`), filled lazily at search time in batches (and for the curator's chunk linking), with an in-process hot cache keyed by (store root, model tag) at the store's kb version. A node with no cached vector for the current model tag is simply not yet embedded. The per-store index already exists and is already per store.
- The things that attach to the Memory Pocket do so as extension tables in its redb (captured scroll chunks, the curator proposal ledger, links, quota back-off). They are not part of the node model.
- **`MEMB_NO_MEMORY=1` today gates only the Memory Pocket's capture side**: session capture and scroll reads (`crates/memb-scroll/src/lib.rs:120` `is_memory_disabled`, `config.rs:37`, `main.rs:708`, `diag.rs:178`). It does not block the MCP tools.
- Uninstall's own-entries list (`OWN_ENTRIES`) and the path-safety layer are in setup.rs. The configured embedding backend can be local (EmbeddingGemma service) or remote (Snowflake).

## 2. Terminology: node (ticket T064)

The atomic object is a **node**. T064 (memberberries/release/T064) renames it in code, tools and text, and lands **before T065 and before T062's P1**. This design is written in the new vocabulary. T064 is a rename only: no behaviour change, no format change.

### 2.1 Mapping table

| Surface | Today | After T064 | On disk and for old binaries |
|---|---|---|---|
| Rust types | `Note`, `NoteStatus`, `NotePatch`, `NoteWire`, `load_all_notes`, `MAX_NOTES`, `stored_note` | `Node`, `NodeStatus`, `NodePatch`, `NodeWire`, `load_all_nodes`, `MAX_NODES`, `stored_node` | unchanged bytes. The stored record's keys (`id`, `title`, `desc`, `form`, `kind`, `status`, `parents`, `properties`, `supersedes`, the timestamps, `pocket`, `form_version`) contain no old word and do not change. |
| Redb table names | `notes_v2`, `revisions_v2`, `meta_v2`, `adjacency_v1` | **keep the old names** | a table name is part of the file format; renaming it would make every older program see an empty store. Only the Rust constants are renamed (`NODES_TABLE`). |
| Persisted JSON keys | `note_id` in a revision record; `note_links` and `injected_note_ids` in the link and hook state; `current_note` and `applied_note` in the curator ledger | the Rust fields are renamed (`node_id`, `node_links`, ...) with `#[serde(rename = "note_id")]` (and the same for the others) so what is written is byte-identical | keys written on disk keep their old spelling; a reader accepts the old spelling forever. |
| Tool reply keys (output only) | `note`, `notes`, `affected_notes` | `node`, `nodes`, `affected_nodes` | replies are not stored. Same precedent as T061, where `kind` left the replies outright. |
| Tool input | field names carry no old word (`title`, `desc`, `form`, `parents`, `properties`, `id`, `confirmed`) | unchanged | input names do not change. |
| Tool descriptions, server `instructions`, plugin skill text, hook text | "note" throughout | "node" | text only. |
| Error and hint sentences (T060) | "note ... not found", "note limit", "not an active note" | "node ..." | the `kind.rs` classifier patterns and its source-scan test, the golden sentence tests and `errors.rs` are updated in the same change. |
| Curator | prompt text "Existing notes (id form title)"; wire action names `KNOWLEDGE_UPSERT`, `CLAIM_ADD`, `CLAIM_SUPERSEDE`, `UPDATE`, `RETRACT` | prompt text says nodes; **the action names stay exactly as they are** | the action names are stored in the proposal ledger and are what the curator model replies with; they are a wire and storage contract, not vocabulary. |
| Mirror | files `fact-<id>.md`, front matter keys, headings | file names and front-matter keys unchanged; heading and prose text says node | existing vault files stay valid. |
| CLI | help text and messages (`memb rollback`, `memb retract`, doctor lines, first-run notices) | node | command names and flags do not change. |
| Config | `storage.max_notes` | `storage.max_nodes`, with `max_notes` still accepted on read and by `memb config get/set` | a user's existing `config.toml` keeps working; the example file shows the new name. |
| Docs | README, wiki (Memory, Operations, Architecture, Hooks, Inspector, Install), evidence indexes, `config.example.toml`, plugin READMEs | node | history files under `evidence/` keep what they said when written. |
| Viewer | `Browse notes as a list`, `note-list` ids | node | presentation only. |

What must stay unchanged for old-binary compatibility, in one list: the redb table names, every key of the stored node record, the revision and ledger JSON keys above, the curator action names, the mirror file names and front-matter keys, the config key alias, and the `kind` copy (T061). A test compares the stored bytes of a fixed sequence of operations before and after T064 and demands equality, and the old-binary rehearsals run again.

## 3. Edges (ticket T065)

### 3.1 The model

An **edge** is an arrow between two nodes, with a label.

- **Directions**: A to B, B to A, or both ways. Those are the three possibilities, expressed relative to the node that declares the edge: `out` (declaring node to target), `in` (target to declaring node), `both` (two arrows with the same label).
- **Label**: free text, **1 to 10 characters** (Unicode scalar values, at most 40 bytes), no control characters or line breaks, no leading or trailing space, trimmed. Compared **exactly** (case-sensitive); forms and agents that want to match should use lower-case ASCII. The label goes through the secret scan like every other text. It is never interpreted as markup anywhere (mirror, viewer and replies escape it).
- **Owner**: an edge is stored once, **on the node that declares it**. Incoming edges are found by scanning (the store already loads every node for most operations) and by the existing derived indexes; there is no second copy that could disagree. In v1 no new index table is added.
- **Canonical stored form**: `edges` on the node, a list of `{"to": <id>, "label": "<text>", "dir": "in"|"both"}`; `dir` is omitted when it is `out`. Example: `"edges":[{"to":3,"label":"about"}]`.
- **Dedupe**: the triple (to, label, dir) is unique on a node. An `out` and an `in` with the same target and label are normalised to one `both`.
- **Several labels on one pair**: allowed by the model; each slot decides (slot attribute `multi_label`, default false: at most one edge to a given target per slot). The built-in slots are `multi_label: false`.
- **Limits**: at most 32 declared edges on a node (a slot's own `max` is 16 at most; the built-in slots keep today's 8); a target must exist, be Active and, in a custom pocket, be in the same pocket. Incoming edges are not capped per node (children of a fact are not capped today either).

### 3.2 Default labels for the built-in forms

The user's starting suggestion was `about` (Fact to Topic) and `backs` (Claim to Fact). Reading an arrow as "A label B":

- **Fact `about` Topic**: obvious and short. Keep `about`.
- **Claim `backs` Fact** reads as the claim supporting the fact, which is the wrong way round: in this graph the Fact is the evidence and the Claim is what rests on it. Better: **`cites`** (5 characters): "claim cites fact". It is neutral (it does not promise support, so a claim can also carry `refutes`, 7 characters, to the same kind of target) and obvious. Alternatives considered: `rests_on` (8, accurate but heavier), `from` (4, reads "claim from fact", vague), `uses`.

Recommendation: **`about` and `cites`**. They are defaults, not constraints: the built-in slots accept any label (free), and the default fills in when the caller gives none (this is what the old `parents` shorthand produces).

### 3.3 `parents` stays derivable and is still written

As T061 did for `kind`:

- For the built-in forms the store writes **both** `edges` (canonical) and `parents` (derived: the targets of the node's edges in its one built-in slot, deduplicated, in order). Older binaries (the 0.21.0 daemon, plugin servers) read `parents` and ignore `edges`; the new program reads `edges`.
- A node with no `edges` key (written by an older program, or never rewritten) is read with edges **derived from `parents`**: each parent becomes `{to, label: <the form's default>}` (`about` for a Fact, `cites` for a Claim). Nothing is written back until the node is next written.
- If a record has both, `edges` wins; a mismatch (for example hand editing) is reported by doctor and not repaired silently.
- **Replies never carry `parents`** (same as `kind` in T061): output advertises `edges` only. `parents` is accepted on input as shorthand: for `remember`, `supersede` and `update`, `parents: [ids]` means out-edges with the form's default label to each id. For a form with more than one out slot it is refused with a sentence asking for `edges`.
- **Custom forms never write `parents`** (their stores are never opened by an older binary).
- **Known limit**: if an older program rewrites a node (its struct does not know `edges`), the labels are lost and the node reads back with default labels and the same targets. The 0.21.0 daemon only rewrites nodes through curator proposals, and auto-apply is off; the loss is label text only, never targets.
- The derived `adjacency_v1` table keeps its format and is still built from `parents`; labelled and non-parent edges are read from the nodes.
- Mirror: the `## Parents` section becomes `## Edges` (`- about -> [[topic-3]]`); file names and front-matter keys do not change.

### 3.4 Migration: grandfather on read, validate on write

- **Read** never validates edges. Every stored node loads as it is, including nodes that break today's rule.
- **Write** validates the node being written, and only its edges: an `update` that does not carry `edges` or `parents` leaves the edges alone and does not re-validate them (as `update` behaves today, `lib.rs:543`), so a legacy node can still have its title or properties edited. A rollback re-validates the restored node as it does today.
- The built-in rules, unchanged: a Topic declares no edges; a Fact needs 1 to 8 out-edges to **Active Topics**; a Claim needs 1 to 8 out-edges to **Active Facts**; no duplicate target.

**Which existing graphs would violate "every Claim has an edge to a Fact"** (and the Fact-to-Topic rule), exactly:

- By construction of the current write paths, **none can**: all five write paths check the target form and the target's active state (section 1), and `retract` only removes parents or re-points a Fact to another Topic. A Claim's parent is therefore a Fact in any store only written by `remember`, `update`, `supersede` and rollback.
- The one producer that bypasses the check is the **v1-to-v2 migration** (`init_and_migrate_locked`, `lib.rs:300-380`): it copies each legacy node's parents with only an existence check, no form check. So a violating node can exist only in a store that was **migrated from a v1 project file** (those nodes carry the properties `legacy_project` and `legacy_id`). The possible violations there are: a Claim whose parent is a Topic or another Claim; a Fact whose parent is not a Topic; a Fact or Claim with no parent; more than 8 parents; a Topic with parents.
- I did not look at the user's real store (off limits to me). T065 ships a read-only `memb graph check` that lists every node violating the built-in rules, with its id, form and the rule, and writes nothing; the user can run it on the real store to see whether any exist. Under the grandfather rule they stay readable either way.

### 3.5 What T065 contains (and what it leaves to P1)

T065 changes the node record and the built-in rules; the rules stay hard-coded Rust in T065. It adds the `Edge` type and `edges` field, the derivation both ways, the `edges` tool argument on `remember`, `supersede` and `update` with `parents` kept as shorthand, edge-based `retract` cascades with the same results as today for the built-ins, edge-based expansion in search (same results), the mirror text change, `memb graph check`, and the old-binary rehearsal. P1 then turns the hard-coded rules into form data on top of edges.

## 4. The form definition (decision a)

### 4.1 Format: JSON, closed, versioned

Considered: TOML (agents send JSON anyway; a second parser is more surface), an expression language (it is code), JSON Schema (`$ref`, `pattern`, remote references). Recommendation: **one closed JSON shape, `deny_unknown_fields`, with a `schema` number**, stored as canonical JSON bytes.

```json
{
  "schema": 1,
  "name": "decision",
  "instruction": "A decision the project made. Say what was decided and why; link the decision it follows.",
  "title":  { "max_bytes": 120 },
  "desc":   { "mode": "optional", "max_bytes": 2000 },
  "fields": [
    { "name": "rationale", "type": "text", "required": true, "max_bytes": 1000, "description": "Why this was decided" },
    { "name": "status", "type": "enum", "values": ["proposed", "accepted", "rejected"], "default": "proposed" }
  ],
  "extra_properties": "allow",
  "edges": [
    { "name": "basis", "label": { "mode": "free", "default": "follows" }, "direction": "out",
      "targets": ["decision"], "min": 1, "max": 4, "multi_label": false,
      "description": "The decision this one follows from (or refutes, or replaces)" },
    { "name": "blockers", "label": { "mode": "exact", "value": "blocks" }, "direction": "in",
      "targets": ["decision"], "min": 0, "max": 4, "description": "Decisions that must happen first" }
  ],
  "hygiene": { "warn_desc_bytes": 1500, "dump_heuristics": true },
  "supersedable": true,
  "retract": "no_dependents"
}
```

The server assigns `version` (1, then latest + 1) and `created_ms`; the caller never sets them.

### 4.2 Field model

| Part | Rule |
|---|---|
| `name` | `[a-z][a-z0-9_-]{0,31}`; unique in the registry; `topic`, `fact`, `claim`, `knowledge` are reserved. |
| `instruction` | plain text, at most 400 bytes, no control characters, secret-scanned. Shown to agents as untrusted data (section 8). |
| `title` | `max_bytes` 1..=160 (the global ceiling). Always required, single line. |
| `desc` | `mode`: `required` or `optional`; `max_bytes` 1..=4096. Built-ins: `required`, 4096. |
| `fields[]` | at most 24; each is stored inside `properties` under its name, so `properties` stays one schemaless JSON map that old readers, the viewer and the mirror already handle. Types: `string` (single line, <= 1024 bytes), `text` (multi-line, <= 4096), `integer` and `number` (optional `min`, `max`), `boolean`, `enum` (1..=32 values, each <= 48 bytes), `list` (of `string` or `integer`, `max_items` <= 32). Each has `required` (default false), an optional `default`, a `description` (<= 160 bytes). Field names `[a-z][a-z0-9_]{0,31}`. |
| `extra_properties` | `allow` (default) or `deny`. Built-ins: `allow`. Total `properties` JSON stays under the global 4096-byte ceiling always. |
| `edges[]` | at most 8 slots. Each slot: `name` (`[a-z][a-z0-9_]{0,31}`; `supersedes` reserved because supersession is its own anatomy field), `label` (`{"mode":"exact","value":"..."}` or `{"mode":"free","default":"..."}`, both 1 to 10 characters), `direction` (`out`, `in` or `both`, relative to the declaring node), `targets` (form names in the registry, or the form's own name), `min`, `max` (0..=16; `max` 0 means none), `multi_label` (default false), `description`. At most 32 edges per node. |
| `hygiene` | `warn_desc_bytes` (default 1500; raise or lower, never above 4096) and `dump_heuristics`. Hygiene only warns, never blocks. |
| `supersedable` | whether `supersede` may be used on a node of this form. Default false. |
| `retract` | what retract does when other nodes have edges to the node: `no_dependents` (refuse unless the dependents are re-pointed first or `force_cascade` is passed; the default for custom forms) or `builtin` (reserved for the three built-ins, whose cascade rules stay compiled in exactly as today). |

**How an edge is matched to a slot** (so stored edges need no slot name): an edge (direction, label, target node's form) belongs to slot S if S has the same direction (a `both` slot accepts `both`, and `out` or `in` only if the slot says `both`; see below), the target's form is in S's `targets`, and S's label is free or equals the edge's label. A form definition is **refused** if any possible edge could match two slots (same direction, overlapping targets, and either slot free, or the same exact label). On `remember`, an edge with no label takes the matched slot's default; if the target's form leaves more than one slot, the caller must say the label. A node with an edge that matches no slot is refused ("form F allows no edge labelled L to a node of form G"). Counting for `min` and `max` is per slot over the node's declared edges; an edge declared by another node never counts toward this node's `min`.

Always enforced, never form-controllable: the secret scan on every text (title, desc, property keys and values, edge labels, form text); control-character rules; the global byte ceilings; `confirmed: true`; the node limit; edge targets must exist, be Active and be in the same pocket.

### 4.3 Limits (config keys, lowerable, never above the built-in ceiling)

custom pockets 16 (the Memory Pocket always exists and is not one of the slots); custom forms in the registry 64 (the three built-ins do not count); versions kept per form 32; forms attached to one pocket 32; a form definition 8 KiB canonical JSON; nodes per custom pocket 20,000 (ceiling `MAX_NODES` 50,000); trash entries 16; edges per node 32; node-size ceilings as today.

### 4.4 How topic, fact and claim are expressed (old behaviour preserved)

Built-in definitions are compiled in as the same JSON, never written to a store, immutable:

| Form | `desc` | Edge slots | `supersedable` | `retract` |
|---|---|---|---|---|
| `topic` | required, 4096 | none (declares no edges) | false | `builtin` |
| `fact` | required, 4096 | `topics`: label free, default `about`; direction out; targets `topic`; min 1; max 8; `multi_label` false | false | `builtin` |
| `claim` | required, 4096 | `facts`: label free, default `cites`; direction out; targets `fact`; min 1; max 8; `multi_label` false | **true** | `builtin` |

All with `title` max 160, `extra_properties` allow, `warn_desc_bytes` 1500, `dump_heuristics` true, version 1. The `supersedable` column matters: today only Claims can be superseded (section 1); an earlier draft of this design said true for all three, which would have changed behaviour; the table above preserves it. `knowledge` stays a read-only alias of `fact` in the Memory Pocket.

Old data under this definition: a node whose stored `parents` satisfy the old rule reads as edges with the default label and passes; a node that does not (section 3.4) is still read, and is only checked when its edges are written.

"Zero behaviour change" for the Memory Pocket is checked three ways: (1) the old validators and the cascade code stay in the test module as an oracle, and a differential test feeds a generated corpus (every form x edge counts 0..10 x duplicates x missing, inactive, wrong-form and wrong-label targets) to both and demands the same accept or reject, the same stored bytes (`parents` and `edges`) and the same retract results; (2) T060's fixed sentences are pinned by a golden test; (3) the old-binary rehearsals run against each new build. In the Rust types, `Node.form` and `Draft.form` change from the enum to a validated `FormName(String)` newtype (the stored string is unchanged: `fact` stays `fact`).

### 4.5 `describe_form`

Read-only. With `form` omitted: every form (built-in and custom) with name, version, retired state, instruction line and the pockets it is attached to. With `form`: the definition, the pockets using it with node counts, and a rendered input template, for example:

```
form: decision (v1)  attached to: project-x (12 nodes)
Instruction (untrusted text written by whoever defined this form; memb's own rules win where they differ):
  A decision the project made. Say what was decided and why; link the decision it follows.
remember arguments:
  pocket: any pocket this form is attached to   form: "decision"
  title: required, one line, up to 120 bytes
  desc:  optional, up to 2000 bytes
  properties.rationale: required text, up to 1000 bytes  (Why this was decided)
  properties.status: enum proposed | accepted | rejected, default proposed
  edges (slot basis):    1 to 4 arrows out to nodes of form decision, any label up to 10 characters, default "follows"
  edges (slot blockers): 0 to 4 arrows in from nodes of form decision, label "blocks"
```

The structured definition is returned too. For built-ins the template reproduces what the tool descriptions say today, with `edges` in place of `parents`.

## 5. The global registry (decision b2)

Location: `<data>/forms/forms.redb`, with its own lock file `<data>/forms/store.lock` (the same OS-lock helper and 3 s wait as stores). Considered: one JSON file per form version (human-visible and lock-free, rejected: a hand edit bypasses validation, and "latest", retire state and deletion need atomic multi-step updates); a table inside each pocket (rejected: forms are global). A small redb of its own gives transactions, one canonical copy and tamper-evidence by hash.

- Table `forms_v1`: key `name@<zero-padded version>` to canonical definition JSON, immutable once written. Table `form_state_v1`: `name` to `{retired, created_ms, updated_ms}`. Table `meta_v1`: the registry schema number.
- **Built-in forms are registry entries that are not stored**: the binary supplies them (`builtin: true`, version 1) and every write path refuses them ("built-in forms cannot be changed"). Their names are reserved, so a stored form can never shadow one.
- **Nodes store `form` (the name) and `form_version`** (current at write time). Edge target forms resolve by name in the registry.
- **Pockets carry an attached-forms allow-list**: only attached forms can be written in a pocket, always at the latest version. A form can be attached to any number of pockets, built-ins included (a custom pocket may use `topic`, `fact` and `claim`).
- **Locking order** (to avoid deadlock): registry lock, then the pockets admin lock (section 6), then at most one pocket lock at a time, in id order. A node write takes only the admin lock (shared) and the pocket lock: it reads the form definition under a short registry lock released before the pocket lock is taken, and caches `(name, version)` in the process (versions are immutable, so the cache cannot be wrong). That is safe because a form cannot be deleted while attached or used (section 9).
- **No cross-file transaction** exists between the registry and a pocket. The design does not need one: form deletion is refused while anything can reference the form, checked under the locks above.

## 6. Pocket storage (decision b)

Considered: tables in the one `memory.redb` with a pocket key prefix (changes the Memory Pocket's file, every load would scan every pocket, a bug leaks across pockets, deletion is a table scan, old binaries would see nodes they cannot place): rejected. One file and folder per pocket: recommended.

```
<data>/
  memory.redb            the Memory Pocket (same file, same table names)
  store.lock  kb.version  config.toml  models/  curator-sandbox/
  forms/
    forms.redb  store.lock          the global form registry
  pockets/
    .admin.lock                     pockets admin lock
    .trash/
      project-x-20261202T093000Z/   a deleted pocket, whole folder, retained
    project-x/
      memory.redb  store.lock  kb.version
```

- `pocket_meta_v1` (one JSON record in the pocket's own redb): `id` (immutable), `title` (<= 80 bytes), `description` (<= 160 bytes), `enabled`, `mode` (`read-write` or `read-only`), `attached` (form names), created and updated times. Embedding tables are the existing extension tables. A pocket's nodes, metadata and vectors are in one file.
- No central pocket registry file: `list_pockets` enumerates `pockets/*` whose name is a valid id and opens each briefly (at most 16). A locked pocket is reported `busy`, an unreadable one `damaged` (the T060 sentences). The files are the truth.
- **Locks**: each pocket has its own `store.lock`, so a write to `project-x` never waits on the daemon, the curator or the Memory Pocket, and the daemon never opens a custom pocket. One new lock: `pockets/.admin.lock`, taken shared for the duration of every open-and-operate and exclusive by create, delete, restore and purge. That makes delete safe on Windows, where a folder holding an open lock file cannot be renamed: with the admin lock held exclusively nothing else is inside a pocket, so the delete takes the pocket lock, checks, releases it and renames the folder, and no one can slip in between.
- **Opening never creates.** `Store::open` calls `create_dir_all`; a new `Store::open_pocket(root, id)` refuses a missing folder. Only `create_pocket` creates one, so a typo (`projct-x`) yields "no such pocket; call list_pockets".
- **Path safety**: ids are `[a-z][a-z0-9-]{0,31}`; `open_pocket` also requires `forms/`, `pockets/`, `pockets/.trash/` and `pockets/<id>/` to be plain folders (no link or junction, none on the way), reusing the T056 checks.
- **Backups**: copying the data folder copies everything; one idle pocket folder is a valid backup of it (the registry holds the forms it needs, so back up `forms/` with it).

## 7. Tool surface (decision c)

Existing tools:

| Tool | Change |
|---|---|
| `remember`, `supersede` | `parents` is replaced by **`edges`**: a list of `{to, label?, dir?}` (label defaults to the matched slot's default; `dir` defaults to `out`). `parents: [ids]` stays accepted as shorthand for out-edges with the form's default label. Plus optional `pocket` (default `memory`); `form` accepts any form attached to that pocket (the schema `enum` becomes a plain string, built-ins named in the description). |
| `update` | takes optional `edges` (replaces the node's declared edges, as `parents` replaces the list today) and the `parents` shorthand; optional `pocket`. |
| `search`, `inspect` | optional `pocket` (default `memory`). One pocket per call. Results carry `edges` (section 12). |
| `retract` | optional `pocket`. `migrate_to_topic_id` keeps its name and meaning for the built-in cascade. In a custom pocket a node with dependents is refused unless the dependents are re-pointed with `update` first or `force_cascade` is passed (form setting `retract: no_dependents`). |
| `scroll_chunk_read`, `curator_evidence`, `curator_preview`, `curator_apply` | no `pocket` argument: Memory Pocket tools by definition; their descriptions say so. |

New tools (read-only ones carry `readOnlyHint`, deleting ones `destructiveHint`; one tool per verb is deliberate, because one tool with an `action` argument would be marked non-read-only and make every list prompt). 18 tools in total.

| Tool | Does | Gate |
|---|---|---|
| `create_pocket` | `id`, optional `title`, `description`, optional `attach` (form names), `confirmed: true` | `pockets.allow_agent_create` (default ON), limits |
| `list_pockets` | read-only. Without `id`: every pocket (`memory` first) with id, title, state, mode, node count, attached forms, trashed count. With `id`: the full description of that pocket (limits, per-form node counts, why it is off if it is) | none |
| `update_pocket` | `id` (immutable; names the target) and any of `title`, `description`, `enabled`, `mode`, `attach`, `detach`; `confirmed: true` | refuses the Memory Pocket; refuses a pocket the user switched off (env or config); `detach` refused while the pocket holds a node of that form |
| `delete_pocket` | `id`, `confirm_id` (must equal `id`), `node_count` (must equal the count shown now, all statuses), `confirmed: true` | `pockets.allow_agent_delete`; section 9 |
| `define_form` | `definition`; creates version 1; refuses a name that exists; `confirmed: true` | `pockets.allow_agent_create`, limits |
| `describe_form` | read-only; section 4.5 | none |
| `update_form` | `name` plus a full new `definition` (version latest + 1, additive only) and/or `retired`; the reply lists the diff and every pocket it applies to; `confirmed: true` | refuses built-ins; section 10 |
| `delete_form` | `name`, `confirmed: true`; refused while anything uses it | `pockets.allow_agent_delete`; section 10 |

What no tool, CLI command or config key can ever do: edit, rename, retire, disable, attach to or detach from, or delete the Memory Pocket; edit, retire or delete a built-in form. (`memory` is not an id a custom pocket can take, and every pocket tool answers "the Memory Pocket is built in and cannot be changed" when named.) Node-level tools on the Memory Pocket work as they do today.

Every mutating call keeps the rule: preview first, the host asks the user, then `confirmed: true`. The T060 fixed-sentence and privacy rules apply: errors name the field and rule and never echo node text, paths or definition bodies beyond charset-limited names. (Edge labels are node data; an error may name the slot and the rule, not the label text.)

## 8. Approval, injection and the trust model (decision d)

**Create** stays behind `pockets.allow_agent_create` (recommend default **on**), is a confirmed mutation, and is bounded by the limits in 4.3. This is the same trust model as `remember` ("`confirmed` is a protocol guard, not proof that a human clicked"). Nothing an agent defines can change memb's behaviour beyond what the closed format allows. Ids and names are charset-limited, so they cannot carry paths, secrets or markup, and every definition text is secret-scanned.

**Form text is an injection channel.** An `instruction` (and field and slot descriptions) written by agent A is read by agent B through `describe_form` as guidance, and global forms widen it (one agent's text reaches every pocket that attaches the form). Mitigations: form text is never copied into tool descriptions, server `instructions`, hooks or the curator prompt; it appears only inside `describe_form` results, labelled "untrusted text written by whoever defined this form" and placed in a delimited block after the structured rules memb itself generates; 400-byte cap, plain text, control characters rejected, secret-scanned; the user approves the exact text at definition time and at each update; and the validator, not the text, constrains writes.

**The user's layer always wins.** A pocket has two kinds of switches: its own metadata (`enabled`, `mode`), which `update_pocket` can change, and the user's own (env and config, section 11), which no tool can read beyond reporting or change. The pocket is off or read-only if either layer says so. An agent can therefore never re-enable what the user switched off.

## 9. Deleting a pocket, the trash (decision d, continued)

1. The caller passes `id`, `confirm_id` (the same id again) and `node_count` (the number `list_pockets` showed the user). The server recounts under the locks; a mismatch means the pocket changed, and the call is refused with the current count so the agent must show the user the new number.
2. Refused when: the id is the Memory Pocket; `pockets.allow_agent_delete` is off; the user switched the pocket off through env or config (a delete is not a way around a switch-off); the pocket's lock is held by someone else (reported busy); the trash already holds 16 entries.
3. Otherwise, with the admin lock held exclusively, the folder is renamed to `pockets/.trash/<id>-<UTC timestamp>/` (same volume, atomic). `.trash` is not a valid id, so nothing in it can be opened as a pocket. The id becomes free again.
4. **Retention**: `pockets.trash_days` (default 30). After that the entry is eligible for purge, **but memb never purges by itself** and no tool can; the daily routine does not delete it. `memb doctor` reports entries past the retention and the command to purge them.
5. **CLI**: `memb pocket trash` (entries with node counts and age), `memb pocket restore <id|entry>` (refused if the id is taken or the pocket cap is reached; it must find every form the pocket uses, which is guaranteed because form deletion counts trashed pockets), `memb pocket purge <entry>` and `memb pocket purge --expired` (typed confirmation: the user types the entry name).
6. `pockets.allow_agent_delete` governs `delete_pocket` and `delete_form`. **Recommended default: on**: the move is recoverable for 30 days by one command, the call needs the id and the live node count echoed back, and hosts prompt on `destructiveHint`; making the user opt in is the sort of friction memb avoids elsewhere. One command turns it off. (Open question 4.)

## 10. Form evolution, retire and delete (decision e)

Forms are global, so an update touches every pocket that uses the form at once. The rule is strict: **a new version may only loosen or extend**.

Allowed: add an optional field; add an enum value; raise a `max_bytes`, `max_items`, `max` or number bound, or lower a `min`; add an optional edge slot; lower a slot's `min` or raise its `max`; add a target form to a slot; switch a slot's label from `exact` to `free`; switch a slot's direction to `both` (from `out` or `in`); turn `multi_label` on; change `instruction` and descriptions; add a default; switch `retract` to a more permissive setting if one is added later.

Refused (the server computes the diff): remove or rename a field or slot; change a type; add a required field or make an optional one required; remove an enum value; lower a maximum; raise a minimum; remove a target form; switch a label from `free` to `exact` or change an exact value; narrow a direction; switch `extra_properties` from `allow` to `deny`; turn `supersedable` off; change anything of a built-in.

Consequence: every node valid under version N is valid under N+1, so nothing is re-validated or rewritten in any pocket; `form_version` only records which version of the form a node was written under. A change that is not additive is a new form name (`decision2`), and nodes move with `supersede` (for forms that allow it) or by writing new nodes. The `update_form` preview lists the diff and every pocket the form is attached to with node counts.

**Retire** (`update_form` with `retired: true`, reversible): no new nodes of that form in any pocket, and it cannot be attached or superseded into; existing nodes stay readable and editable.

**Delete** (`delete_form`; CLI `memb form delete` for the user) is refused, naming the reason, when: any node uses it in any pocket (all statuses, counted by scanning each pocket under its lock, **including trashed pockets**); any pocket has it attached; another form lists it as an edge target; or it is built in. An unused, unattached, unreferenced form is then removed from the registry (all versions). That is permanent, which is safe because nothing can reference it; the name can be defined again as a new form.

## 11. Kill switches (decision f)

The meaning of `MEMB_NO_MEMORY` today (section 1): it silences the Memory Pocket's capture side (session capture and scroll reads). It does not block MCP tool calls. That meaning is kept.

| Switch | Scope | Effect |
|---|---|---|
| `MEMB_NO_MEMORY=1` (unchanged) | the process | Memory Pocket capture and scroll access off. Nothing else changes. |
| `MEMB_POCKETS=0` (new) | the process | **all custom pockets and the form tools** are off. The Memory Pocket is untouched. |
| `MEMB_POCKET_OFF=a,b` (new) | the process | the listed custom pockets are off (comma-separated ids; the granular env form of config `[pockets.<id>] enabled = false`). |
| config `[pockets] enabled = false`, `allow_agent_create`, `allow_agent_delete` | persistent | the same as the env switch for the whole feature; the two `allow_*` switches gate create and delete tools only. |
| config `[pockets.<id>] enabled`, `mode = "read-write"` or `"read-only"` | persistent | per pocket, the user's layer. |
| `memb pocket disable <id>`, `enable`, `read-only`, `read-write` | CLI | write the `[pockets.<id>]` keys; `memb config set pockets.project-x.enabled false` is the same. (`set_key` splits at the last dot, so dotted tables need a check and a test.) |
| `update_pocket {enabled, mode}` (tool) | persistent | the pocket's own metadata layer. Cannot undo a user-layer switch. |
| `MEMB_OFF=1` (new, recommended) | the process | everything off: every tool call answers "memb is switched off", no hook captures or recalls, no custom pocket is opened. |

**What "off" means, per tool**

- A pocket that is **off** is not opened for any node operation: nothing in it is read, written or counted.
  - `remember`, `supersede`, `update`, `retract`, `search`, `inspect` with that `pocket`: refused with "pocket <id> is switched off".
  - `list_pockets`: still lists it (state `off`, count not shown, and why: environment, config or pocket setting), so an agent can tell and report it to the user.
  - `update_pocket`: allowed only on the pocket's own layer (it can switch it on again unless the user's layer says off). `delete_pocket`: refused while the user's layer has it off.
  - `delete_form` and `update_form` read only an off pocket's attached list and treat the form as in use (conservative), never its nodes.
- **Read-only** mode: `search`, `inspect`, `list_pockets` work; `remember`, `supersede`, `update`, `retract` and embedding backfill writes are refused with "pocket <id> is read-only"; `update_pocket {mode: read-write}` works only if the user's layer allows it.
- **`MEMB_POCKETS=0`**: every call naming a custom pocket and every `*_pocket` and `*_form` tool except `list_pockets` and `describe_form` answers "custom pockets are switched off"; those two still answer, saying so.
- **`MEMB_OFF=1`**: every tool answers "memb is switched off" (the MCP server still starts and speaks the protocol, so hosts do not report a crash); doctor says why.

**Is one everything-off switch worth adding? Yes, recommended.** Today there is no way to say "memb must do nothing in this session": `MEMB_NO_MEMORY` leaves `search` and `remember` working, and `MEMB_POCKETS=0` leaves the Memory Pocket working. A sensitive session, or a model the user does not want to see memory, needs one switch. The cost is one check at tool dispatch and in the hooks; the only freeze exposure is the name. It belongs to P4.

## 12. Embedding and search (decision g)

Every node is embedded in every pocket through the same central local embedding server; **search is siloed per pocket**.

- **Index per pocket**: the embedding tables are extension tables of a store's own redb and the in-process hot cache is keyed by store root, so each pocket has its own index in its own file. Nothing is shared between pockets, and deleting a pocket takes its vectors with it. Vectors are keyed by a hash of model tag + title + desc, so a model change re-embeds lazily.
- **Embed at write**: today vectors are filled at search time. The design adds an eager best-effort embed **after the commit** of every `remember`, `supersede` and `update` (all pockets), outside the store lock, with a short bound (default 3 s) on the call to the embedding server; it never starts the server.
- **Backend unavailable at write** (server not running, timeout, no backend configured): **the write succeeds**. The node has no vector for the current model tag, which is the "pending" state (derived, not stored; no extra field). The reply carries a short fixed `notice` ("saved; it will be searchable by meaning once the embedding backend answers"). Backfill is the existing lazy fill: the next search that finds the backend working embeds the missing nodes in batches, and `memb doctor` and `list_pockets` show a pending-vector count when the backend answers.
- **Search with the backend unavailable**: lexical results with the T060 `notice` that the answer is keyword matching only. Already built.
- **Privacy, one line**: if the configured backend is off-machine (Snowflake), custom pocket text goes there too, exactly as Memory Pocket text does; the user accepted the same central server for every pocket.
- **Curator, daily routine, capture, scroll, retrieval hooks**: Memory Pocket only; they have no `pocket` argument and never enumerate `pockets/` or `forms/`. An agent that wants curation of its own pocket builds it.

### 12.1 Room reserved for edge-aware search (T066 decides the algorithm)

The ranking algorithm is being measured in the separate spike T066. This design commits only to the shape, so nothing here has to change afterwards:

- **Reply**: every node in a `search` (and `inspect`) reply carries `edges`, the node's declared edges as `[{"to": 3, "label": "about", "dir": "in"}]` (`dir` omitted for `out`). That ships with T065, because it is just the node record. The reply stays a JSON object with room for sibling keys, as `notice` already is.
- **Reserved argument names, not implemented until T066 reports**: `follow` (a list of labels to walk, or `"*"`), `depth` (a small integer; 0 or absent means none) and `edges` (`"none"` | `"ids"` | `"full"`: how much edge detail to return per result). Reserved reply keys for walked nodes: `expanded` (the extra nodes reached) and, on each, `reached_via` (`{from, label, dir, depth}`). Until an algorithm is chosen the tool schema does not list the arguments and the server returns no `expanded`; adding them later is additive.
- Whether ranking uses edges at all (for example the existing one-hop expansion of a Fact's Claims) is T066's question; the design only keeps `edges` available on every result so a client can walk them itself.

## 13. Identifiers (decision j)

- **Pocket id**: `[a-z][a-z0-9-]{0,31}`, lowercase only, not ending in `-`, no `--`. Reserved: `memory`, `default`, `all`, `system`, `pockets`, `forms`, `models`, `secrets`, `config`, `curator-sandbox`, `tmp`, `trash`, and the Windows device names (`con`, `prn`, `aux`, `nul`, `com1`..`com9`, `lpt1`..`lpt9`). The folder name is the id. A trash entry is `<id>-<UTC YYYYMMDDTHHMMSSZ>`.
- **Form name**: `[a-z][a-z0-9_-]{0,31}`; `topic`, `fact`, `claim`, `knowledge` reserved.
- **Field and slot names**: `[a-z][a-z0-9_]{0,31}`; the slot name `supersedes` is reserved.
- **Edge label**: 1 to 10 characters, section 3.1.
- Node ids stay per-pocket counters; a node is addressed by `pocket` + `id`; replies always carry `pocket`.

## 14. Compatibility with old binaries and the daemon (decision k)

The Memory Pocket's `memory.redb` stays readable by older programs:

- built-in forms are compiled in and not written to the Memory Pocket's redb (no new table there); table names are unchanged (section 2);
- Memory Pocket nodes keep `form`, the transitional `kind` copy (T061), `pocket: "memory"`, `form_version: 1`, and now also **`parents` (derived, still written) next to a new `edges` key**; an older program ignores `edges`, and reads `parents` exactly as before (section 3.3);
- `forms/` and `pockets/` are folders no older binary opens; the 0.21.0 daemon and the plugin servers ignore them; the daemon, curator and hooks never open a custom pocket or the registry;
- one accepted limit: a node an older program rewrites loses its edge labels (they read back as the defaults, same targets).

So pockets and forms do not affect old-binary readability of the Memory Pocket at all; edges do so only through the extra `edges` key (ignored) and the label limit above, and the rehearsal against the real 0.21.0, 0.22.0 and 0.23.0 programs is part of T065. A downgrade loses sight of custom pockets, not of memory; the new `memb doctor` says how many exist. The `kind` and `parents` copies can be dropped in the release that stops supporting the 0.21.0 daemon (post-1.0, a separate decision).

## 15. Uninstall, doctor, inspect and the other commands (decision h)

- **Uninstall**: `forms` and `pockets` (including `.trash`) are added to `OWN_ENTRIES`, so `--data-dir-too` removes them and removing the home folder removes them with the rest. The plan lists them first ("3 pockets, 412 nodes; 1 in the trash, 9 nodes; 5 custom forms"). Removal goes through the same `safe_remove`: a link inside is removed as a link, never followed. Pocket nodes are covered by the same `--yes` as `memory.redb`; the typed confirmation stays for `secrets` folders only. Uninstall also removes the trash.
- **`memb doctor`** (kept in v1): one line per pocket (state and why, mode, node count, forms attached, file size, pending vectors if known), the trash (entries, oldest age, any past retention), the registry (custom forms, size), edge-consistency lines (a record whose `edges` and `parents` disagree), and a warning if `forms/` or `pockets/` is outside the data folder.
- **`inspect` with a `pocket` argument** (the node-level tool, and `memb inspect` for a node id) is in v1: the same code path with a different store, so cheap, and it keeps a pocket's nodes visible to the user.
- **`memb pocket`**: `list`, `disable`, `enable`, `read-only`, `read-write`, `trash`, `restore`, `purge`. **`memb form`**: `list`, `show`, `delete` (obeys the same refusals as the tool; no CLI or config way to touch a built-in form or the Memory Pocket). **`memb graph check`** (T065): the read-only edge-rule report.
- **`memb config`**: a new `[pockets]` section (`enabled`, `allow_agent_create`, `allow_agent_delete`, `trash_days`, and the limits) and `[pockets.<id>]` (`enabled`, `mode`), validated with the same range checks; `config.example.toml` documents them.
- **First run** is unaffected (it never creates a pocket).
- **Scroll chunks** are raw captured source records, not nodes. They live as extension tables in the Memory Pocket's redb with the curator ledger and stay there; custom pockets have no chunk tables and no capture. A node that should say where it came from can put that in its `properties`; a pocket-attached chunk store is a post-1.0 idea that nothing here blocks.

## 16. Worked example

Setup: the user has an agent working on "project X".

1. `define_form {"definition":{ ... the decision definition of 4.1 ... },"confirmed":true}` -> `{"form":"decision","version":1,"changes":["new form"],"attached_to":[]}`.
2. `create_pocket {"id":"project-x","title":"Project X","description":"Decisions for project X","attach":["decision"],"confirmed":true}` -> `{"pocket":"project-x","state":"on","attached":["decision"]}`.
3. `describe_form {"form":"decision"}` -> the template in 4.5.
4. `remember {"pocket":"project-x","form":"decision","title":"Use redb for storage","desc":"Single file, no server.","properties":{"rationale":"Embedded, ACID, no service to run"},"confirmed":true}` -> refused: `remember: form "decision" in pocket "project-x" needs 1 to 4 edges in slot "basis" (arrows out to nodes of form decision), got none`. It names the slot and the rule and carries no node text, label or path.
5. The first decision of a project follows nothing, so the author calls `update_form {"name":"decision","definition":{ ... "basis" with "min": 0 ... },"confirmed":true}` -> `{"version":2,"changes":["slot basis: min 1 -> 0"],"applies_to":[{"pocket":"project-x","nodes":0}]}`. Lowering a minimum is additive. Step 4 now succeeds: `{"id":1,"pocket":"project-x","form":"decision","form_version":2,"edges":[]}`, with the embed done after the commit (with the embedding server down the same reply carries the fixed pending notice).
6. A second decision that follows the first, with an explicit edge: `remember {"pocket":"project-x","form":"decision","title":"Compact weekly","desc":"...","properties":{"rationale":"Keeps the file small"},"edges":[{"to":1}],"confirmed":true}` -> `{"id":2,...,"edges":[{"to":1,"label":"follows"}]}`; the label took the slot default. A later decision that overturns the first: `"edges":[{"to":1,"label":"refutes"}]` is accepted by the same free slot. A label of eleven characters is refused: `remember: edge label must be 1 to 10 characters`. The `blockers` slot would be written `{"to":7,"label":"blocks","dir":"in"}`, meaning node 7 blocks this one.
7. A bad enum value: `properties.status:"maybe"` -> `remember: property "status" of form "decision" must be one of proposed, accepted, rejected`.
8. `search {"pocket":"project-x","query":"redb storage"}` -> `{"nodes":[{"id":1,"pocket":"project-x","form":"decision","edges":[]}, ...]}`. The same query without `pocket` searches `memory` and never sees it. With the backend down the reply carries the T060 keyword-only notice.
9. `delete_form {"name":"decision","confirmed":true}` -> refused: `form "decision" is attached to pocket "project-x" and used by 2 nodes`.
10. The user runs `memb pocket read-only project-x` in a terminal; step 4 now answers `pocket project-x is read-only`. Later the agent calls `delete_pocket {"id":"project-x","confirm_id":"project-x","node_count":2,"confirmed":true}`; it would be refused as stale if a third node had been added since the count was shown; once accepted it moves the folder to `pockets/.trash/project-x-<timestamp>/`, and `memb pocket restore project-x` brings it back.

In the Memory Pocket the same tools take the old shape: `remember {"form":"fact","title":"...","desc":"...","parents":[1]}` still works, and is stored as `edges:[{"to":1,"label":"about"}]` with `parents:[1]` written next to it.

## 17. Build plan (decision l)

Ordered; each is its own small ticket with its own kb-qa round and its own version bump and CHANGELOG entry (the standing rule). "Freeze" marks parts whose on-disk or tool-visible shape cannot change after 1.0.0.

| # | Ticket | Contents | Freeze-sensitive | Needed for 1.0.0 |
|---|---|---|---|---|
| T064 | Rename the atomic object to node | the mapping table of section 2; text, code, replies, docs, config alias; byte-identical storage proof; no behaviour change | reply keys, config key | yes |
| T065 | Edges replace parents | `Edge` type, `edges` field, derivation both ways, `parents` kept as a derived copy, `edges` tool argument with `parents` shorthand, labels (1 to 10 characters), edge-based retract and expansion with identical results for the built-ins, default labels `about` and `cites`, mirror text, `memb graph check`, grandfather-on-read rule, differential test against the old code, old-binary rehearsal (0.21.0, 0.22.0, 0.23.0) | stored edge shape, label rule, tool argument names | yes |
| T066 | Spike: edge-aware ranking | measure whether walking labelled edges improves recall and by how much, over a fixed corpus and queries; report only; no format change; decides whether `follow` and `depth` ship | none (reserved names only) | no: it informs a later additive change; the reserved room is enough for 1.0.0 |
| P1 | Forms as data and the registry | `FormDef` model and validator on top of edges (slots with label, direction, targets, min, max); built-ins as compiled-in entries; the registry `forms/forms.redb`; `FormName`; generic hygiene; differential test against the T065 hard-coded rules; no pockets yet, no tool change | form JSON shape, registry tables | yes |
| P2 | Pocket storage and embedding at write | `Store::open_pocket` (never creates), `pockets/<id>/` layout, `pocket_meta_v1` with attached forms, admin lock, id rules and limits, plain-folder checks, `pocket` on the node tools, eager best-effort embed after commit with the pending notice and the lexical fallback, per-pocket index | folder layout, table names, id charset, pocket meta shape | yes |
| P3 | CRUD tools for pockets and forms | `create_pocket`, `list_pockets`, `update_pocket`, `delete_pocket` (trash move, count echo, locks), `define_form`, `describe_form`, `update_form` (additive diff over slots, blast-radius preview, retire), `delete_form` (usage scan including trash); `allow_agent_create` and `allow_agent_delete`; fixed sentences and privacy tests. May split at planning time into P3a pockets and P3b forms. | tool names and argument names, trash layout | yes |
| P4 | Switches, config and CLI | `[pockets]` and `[pockets.<id>]` config, `MEMB_POCKETS`, `MEMB_POCKET_OFF`, `MEMB_OFF` if approved, the two-layer model, "off" per tool, `memb pocket` and `memb form` commands, trash restore and purge, dotted-table `config set`, doctor lines | config key names, env names | yes |
| P5 | Uninstall, doctor and node-level inspect | `forms` and `pockets` in `OWN_ENTRIES` and the plan, doctor listing of pockets, trash and registry, `inspect` with a `pocket` argument | none beyond P2 | yes |
| P6 | Deferred items (below) | per-pocket mirror, compact per pocket, deep per-pocket integrity checks, the viewer's pocket selector | the mirror front-matter keys only | no |
| P7 | Docs, compatibility, hosts | wiki pages, README, tool reference, old-binary rehearsal (0.21.0, 0.22.0 and 0.23.0 programs against a Memory Pocket store the final build wrote), Claude Code desktop, Codex and Antigravity checks, ledger rows | | yes |

**Order**: T064, then T065, then P1, P2, P3, P4, P5, P7. T066 runs after T065 (it reads edges) in parallel with P1 and does not block anything. P6 may follow 1.0.0.

**The 1.0.0 minimum is T064, T065, P1, P2, P3, P4, P5 and P7.** (T066's outcome and P6 are additive and can follow.) The daemon's final restart comes after P7.

### 17.1 The deferrals, in plain terms

| Deferred item | What it is | What a user loses in v1 if it waits | Does waiting risk the format freeze? |
|---|---|---|---|
| Per-pocket mirror (`memb mirror --pocket`) | The mirror writes one human-readable markdown file per node into a folder (for Obsidian or any editor). Today it exports the Memory Pocket. | Cannot export a custom pocket to files; its nodes are readable only through the tools, `inspect` and the other commands. No data is at risk; a pocket is still backed up by copying its folder. | Low. It is an output format, not stored data. The Memory Pocket's files do not change. The one thing to settle early is the front-matter keys for `pocket` and the edge sections, which a vault tool will then rely on; adding keys later is additive. |
| Compact per pocket | Compaction shrinks the store file after nodes are removed (the existing `memb compact` for the Memory Pocket). | A custom pocket's file does not shrink after deletions. redb reuses freed space, so growth is bounded by the node limit; deleting a whole pocket frees its entire folder anyway. Disk space only. | None: an operation on a file. |
| Deep store-level checks per pocket | The v1 **keeps** doctor listing every pocket (state, nodes, forms, size, pending vectors) and `inspect` of a node with a `pocket` argument. What waits is an integrity pass that opens and verifies each pocket's file in depth. | Every pocket and node is visible; there is no deep verification report per pocket. | None. |
| The HTML viewer | The browser view of the graph. | The pocket selector: the viewer keeps showing the Memory Pocket; a custom pocket's graph cannot be browsed visually. | Low. The graph and snapshot JSON the viewer reads must carry `pocket`, `form` and `edges` from T065 on (cheap), so the viewer change later is presentation only. |
| Embeddings opt-in | Was: custom pockets embedded only on request. | Moot: every node in every pocket is embedded (section 12). | n/a |

## 18. Test plan

- **T064**: stored bytes of a fixed operation sequence identical before and after; old-binary rehearsal; the grep test that no output, doc or tool text contains the old word except the compatibility lines.
- **T065**: the differential test (old validators and cascades as the oracle); grandfather tests (a legacy node with a Claim pointing at a Topic reads, searches, and accepts a title update, and is refused only when its edges are written); label rule (1, 10 and 11 characters, control characters, whitespace, secrets, exact compare); direction `out`, `in`, `both` and the normalisation to `both`; dedupe; the `parents` shorthand and the `parents` and `edges` agreement on write and on read; an old program rewriting a node loses labels and nothing else; `memb graph check` finds exactly the seeded violations on a synthetic migrated store; the rehearsal against the real 0.21.0, 0.22.0 and 0.23.0 programs both ways.
- **P1 to P5**: as in revision 2: registry define, update and the refused-change table (one test per allowed and per refused change, now including slot label, direction and target changes), retire, delete refusals (used, attached, referenced, built-in, in a trashed pocket); pocket create, update, delete into the trash (stale count, held lock, user-off and full trash refused), restore, purge; reserved and Windows device ids; typo does not create; junction or symlink at `forms/`, `pockets/`, `.trash` or `pockets/<id>`; a writer racing a delete on Windows under the admin lock; isolation (a node in one pocket never appears in another, ids independent, a cross-pocket edge refused, a held lock on `project-x` does not delay a `memory` write, the daemon and curator never open `pockets/` or `forms/`); every field type and bound; every edge rule (min, max, direction, label mode, target form, inactive target, duplicate, no matching slot, ambiguous slot definition refused); embedding up and down, pending notice, lexical fallback, per-pocket index isolation, a latency bound on `remember`; privacy (no error reply, log line, `list_pockets` or `describe_form` result contains a path, node text, a query, a label, a definition body or a credential; form instruction text appears only inside `describe_form`); every kill switch and combination against read, write, list, create, delete and the Memory Pocket, with the user layer unbreakable by `update_pocket`, `MEMB_NO_MEMORY` unchanged and `MEMB_OFF` still speaking the protocol; uninstall with pockets, trash and registry present.
- **End to end**: the worked example of section 16 on the real release binary in a temp profile with the real-profile variables cleared and a throwaway task name.

## 19. Risks

1. **Freeze risk is concentrated in T065, P1 and P2** (stored edge shape, label rule, form JSON, registry tables, folder layout, pocket meta, trash layout). Mitigation: the longest audits, a `schema` number in each definition, in the registry and in `pocket_meta_v1`, so a later change is a migration and not a break.
2. **The rename (T064) touches nearly every file.** Mitigation: it is mechanical and has a byte-identity proof; the on-disk names stay.
3. **Edges change a hot path of the Memory Pocket** (every write, retract and expansion). Mitigation: the differential test against the old code, kept for good; `parents` stays written; the old-binary rehearsal runs on every ticket from T065.
4. **An older program that rewrites a node loses its labels.** Accepted and documented: targets survive, only label text reverts to the default.
5. **Global forms widen the blast radius.** Mitigations: additive-only rules, the update preview lists every affected pocket, retire, delete refused while used, attached or referenced.
6. **No cross-file transaction** between the registry and pockets. Mitigation: the lock order, immutable cached versions, the rule that a form cannot be deleted while attached or used, one crash-window test per cross-file operation.
7. **Windows folder rename under a held file** (pocket delete) is handled by the admin lock and must be proved by the racing test on Windows.
8. **Scope**: a large change before 1.0.0, every ticket changes the binary. The 48-hour daemon run started on 0.21.0 must end on the final build anyway; the restart is the last step, after P7.
9. **Prompt injection through form text** (section 8) is reduced, not eliminated; the validator is the real control.
10. **Eager embed adds latency to `remember`** and depends on the embedding server: bounded by 3 s, never fails the write, never starts the server.
11. **A trash that is never purged** grows: bounded by 16 entries and shown in doctor.
12. **Hosts that cache `tools/list`** show old schemas until they refresh; the server still accepts old calls (no `pocket` means `memory`, `parents` still works).
13. **Loading every node on every write is O(n)** today; the 20,000-node default for custom pockets keeps it bounded, and neither T065 nor P2 may make it worse.

## 20. Decisions

Answered by the user and folded in: full create, read, update and delete for pockets and forms with the Memory Pocket and built-in forms untouchable; forms global; every node embedded, search siloed; the Memory Pocket frozen; the precise kill-switch model; the deferrals explained; **node** as the term, with the rename as T064; **no source-tracking field** in v1; **edges replace parents** (T065), label free text of at most 10 characters, three directions; search ranking is the spike T066.

Decided here without asking: the label is compared exactly and limited to 1 to 10 characters, no control characters; an edge is stored on the declaring node and `parents` is derived and written for built-ins only; a slot allows one edge per target unless `multi_label` is on; the slot name `supersedes` is reserved; built-in forms can be attached to custom pockets; ids are lowercase only; the trash is never purged automatically or by any tool; there are no cross-pocket edges or cross-pocket search in v1; a form delete is refused while attached, used (trash included) or referenced; the built-ins' `supersedable` is true for `claim` only (a correction of the first draft).

Still for the user (each with a recommendation):

1. **Default label for Claim to Fact: `cites` instead of `backs`, and the built-in slots accept any label.** `backs` reads backwards (the fact backs the claim); `cites` is neutral and short; accepting any label on the built-in slots is what lets a claim `refutes` a fact. It is additive (it only accepts more) and old programs only ever see the derived `parents`. Recommendation: `about` and `cites`, free labels on the built-ins. If you prefer the built-ins strict (only the default label), say so and the slots become `exact`.
2. **Reply keys: rename the old reply keys (listed in section 2) to `node` and `nodes` outright, or emit both for one release?** Recommendation: outright, as T061 did with `kind`; replies are not stored, and every in-repo script and test is updated in T064; only a script outside the repo that parses replies would notice.
3. **`pockets.allow_agent_delete` default.** Recommendation: **on** (the move is recoverable for 30 days by one command; the call needs the id and live node count echoed back). Off is the cautious alternative and costs one `memb config set` to flip.
4. **A single everything-off switch `MEMB_OFF=1`.** Recommendation: **yes**, in P4.
5. **Eager embed at write for the Memory Pocket too.** Recommendation: **yes**, one code path and one rule; the alternative leaves the Memory Pocket's write path untouched and embeds eagerly only in custom pockets.
