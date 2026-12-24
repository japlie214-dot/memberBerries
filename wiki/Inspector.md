# Inspector

The v0.4 inspector displays the **unified** local memory graph in a browser. Project isolation and the project selector from v0.3 are no longer present: anyone with access to the inspector can see nodes migrated from every legacy project in that data directory. Use search and page controls to navigate nodes; graph links are displayed only when both endpoints are on the current page. Select a node to inspect its description, properties and parent IDs. Drag to pan, scroll or use the zoom buttons, and use the list as an alternative to the graph. Refresh reloads the data; the viewer cannot modify nodes.

## Local web app

Run the Windows executable from a directory you control (on [Linux](Install.md#linux): `memb web`):

```powershell
.\memb.exe web
```

Open the entire URL printed in the terminal, including its private fragment. Use `web --port 0` to select an available port. Stop the process with Ctrl+C. Do not share the URL, proxy the server, or expose its port. The server binds to IPv4 loopback, checks host and origin, and requires a random per-process access key for API reads. `MEMB_DATA_DIR` selects the local data directory; `MEMB_PROJECT` no longer restricts access.

Since 0.37.0 the page is the whole memory graph on one canvas with the daemon, curator, proposal and version charts under it (see [Operations](Operations.md)); it reads (since 0.51.0 it also changes `config.toml` settings and restarts the daemon, see below). Since 0.38.0 a row of pockets above the graph switches it to any pocket's own graph, a pocket card shows its state, forms, contents and shape, a Forms section lists every form with its definition, and a Retired switch adds superseded and retracted nodes. Since 0.39.0 an Evidence section shows where the captured chunks are (waiting, staged, curated) and the sessions behind them, and a Health section lists the checks of `memb doctor` with every Windows path replaced by a marker (see the 0.39.0 entry of the CHANGELOG for what the replacement recognises); neither shows conversation text. Since 0.40.0 Shift+Enter in the find box runs memb's own search (hits with how they matched, related nodes, partial-answer notices), and a Curator section opens any proposal (its action, sources by id and a before and after of what it changed) or agent run (its tool calls, refusals and timeline). Since 0.41.0 the node drawer compares any two kept versions of a node, and a square in the Evidence section or a source chunk of a proposal opens the chunk's messages as plain text (the same capture and memory switches as `memb chunk read`: refused when capture or memory is off). Since 0.50.0 two boxes beside the find box limit memb's own search (Shift+Enter) like the `search` tool: `form` takes a form name (`knowledge` reads as `fact`), and the property box takes `name=value, name=value` (up to 8; a number that reads back the same, such as 2026, and true/false are read as such, anything else (007, 1.0) is text, text is exact and case-sensitive, a name given twice is refused, and blank entries between commas are skipped); a bad entry is answered with the rule and nothing is searched. The same limits are the `form` and `where` query parameters of `/api/search` (`where` is a JSON object); the find box itself, which filters the loaded graph by title, is not changed.

Opening a legacy data directory initiates a schema migration. Stop all old Memb clients and make a verified backup first. The migration preserves the legacy table and records legacy project and ID metadata, but IDs in the unified graph may differ. Older clients must not write the old table afterward: the new store detects legacy changes and refuses access rather than silently diverging. Test recovery using copies before relying on a migration.

The current implementation uses the local browser inspector rather than the earlier MCP App panel. Host integration and release packaging for this version are not yet verified.

## Since 0.51.0: the whole of memb in one page

Everything memb shows or does at the command line is on the page, apart from writing nodes, forms and pockets, applying or rolling back proposals, restoring versions, the mirror export and `routine run-now`, which stay in the tools and the commands.

- **Scrolls.** Every session in the Evidence section has a **Read scroll** button: the live scroll (the messages not yet cut into a chunk), a page of 10 at a time, with the client, the last activity, the chunks made and the nodes recall does not show again yet. Under a message of yours stand the memories it brought up. A chunk is read as before. Both are conversation text: they follow the capture and memory switches.
- **History.** The newest 40 revisions of the graph (`memb history`), or of one node; a row opens that node's versions.
- **Checks.** `memb graph check` (the nodes that break the built-in edge rules), `memb curate report` for the last 1, 7 or 30 days, and `memb models status` (no hashing), with every path replaced by a marker.
- **Settings.** Every `config.toml` setting with its effective value (`memb config list`), the switches (`memb doctor`'s switch lines, and quick turn on and off for session capture, daily curation, automatic apply and custom pockets) and the daemon.
- **Changes are previewed, then confirmed.** The only things the page changes are a `config.toml` setting (set or back to the default; the same checks and the same file write as `memb config set` and `unset`) and the daemon (end the task, stop the daemon process by its id, start the task again). Each is a POST that the page sends from its own origin with the viewer key. The first POST changes nothing: it answers what would change and a one-time token; the second POST must repeat the same request with that token within a minute to do it, and one offer stands at a time. A `GET` never changes anything. A page that reads another data folder than the daemon's refuses to restart the daemon.
- **Endpoints** (all need the viewer key): `/api/scroll?id=&offset=&limit=`, `/api/history?node=&limit=`, `/api/graphcheck`, `/api/report?since=7d`, `/api/models`, `/api/config`, and the POSTs `/api/config/set?key=&value=`, `/api/config/unset?key=`, `/api/daemon/restart`, each with an optional `confirm=`.

## Since 0.52.0: served by the daemon

When `memb daemon` runs, the inspector runs with it: on `http://127.0.0.1:7741/` by default, on a thread of the daemon's own, reading the daemon's data folder, so there is no `memb web` to start. A failure of the page never stops the daemon; a port that is in use is said in the daemon log.

- **The private address.** `memb web url` prints it. The key is made once, kept in the data folder as `web.key` and reused, so a bookmark keeps working when the daemon restarts; delete `web.key` and restart the daemon for a new one. Anyone who can read your data folder can read the key, and the data.
- **Settings.** `web.enabled` (default true) and `web.port` (default 7741) in [Configuration](Configuration.md); `MEMB_NO_WEB=1` turns the page off for one daemon. The Settings section of the page edits them like any other.
- **Restarting the daemon from the page.** The page says "Reconnecting…" while the daemon is away and comes back by itself, trying again every 5 seconds.
- **`memb web`** still serves the page in the foreground, for another data folder or port (`--port`); if the daemon already holds the port it says so.
- **Many requests at once (0.52.1).** Each connection is served on a thread of its own (32 at most; one more is refused with a 503), and at most 4 API requests work on the store files at the same time, so a silent or slow client holds up nobody and the page's calls do not meet "busy" at the file.
- **Kept answers (0.52.2).** The server keeps the answer to a read for 10 to 45 seconds and uses it again only while the stores' data versions, the form files' sizes and config.toml are unchanged, so refreshing is quick; the first read after a change does the whole work. Nodes show at once; a pocket's title, description or attached forms changed from outside the page can show up to 10 seconds late, and the vector counts up to 45. The page draws the pockets first and the rest as it arrives, each part on its own.

**Since 0.52.4:** the sections are tabs (Graph, Forms, Pulse, Activity, Curator, Scrolls, History, Checks, Settings, Health), the last one is remembered in this browser. The private address is needed once: opening it stores the key in this browser, and the plain address connects after that; without a key the page says so. **Scrolls** is a table of every captured session (up to 100): what it is about, client, first captured, last active, open messages, chunks and Read scroll, in two groups, waiting for the curator and consumed. The opening lines come from `/api/scrolltitles` (key, capture on). The key is kept in this browser's local storage for this address only; a refused key is forgotten.

**Since 0.52.5 the page needs no key to read** (`web.require_key`, default false, on Linux [true](Install.md#linux); `memb config set web.require_key true` brings the key back for reads). Changes, which are the settings, the switches and the daemon restart, still need the private address from `memb web url`, opened once in a browser. Anyone who can reach the port on this machine can read the page while the key is off; that includes every other account on it, so turn the key on where others sign in too.

## The rebuilt page

The page is rendered on the server with Laravel views (`crates/memb/src/inspector.rs`, views in `inspector_views/`). It replaces the single page described above; everything that page did is still there.

- **Addresses.** Every screen has its own: `#/graph/<pocket>/<node>`, `#/scrolls/<session>/<chunk>/<offset>`, `#/curator/proposal/<id>`, `#/history/<node>/<revision>`. Back and Forward work. The key leaves the address bar once it is stored.
- **Graph.** One berry per node and one drupelet per connection, up to 24. The wheel zooms without Ctrl.
- **Ripeness.** A chunk is a green ring while it waits, half coloured once staged and dark once curated.
- **Scrolls.** A session reads from its first chunk to its open messages with Earlier and Later, 20 messages a page. **Edit title** gives a session a name of your own (one line, up to 120 characters). It is stored beside the conversation in its own table and shown only in the Inspector: the messages, chunks and summaries the curator reads are not touched. *Use the automatic title* takes the name away.
- **Show retired.** Off by default; your choice is remembered in this browser. It draws memories that were superseded or retracted as hollow berries: they are kept but never recalled.
- **Logs.** `hooks.log`, `daemon.log` and `memb.log` as one list, newest first, by source or problems only, with every path taken out.
- **Access.** Fragments come from `/ui/<screen>` under the same Host, Origin and key rules as `/api/`. Changes are still keyed POSTs that are previewed and then confirmed.

To look at it with invented data: `cargo run -p memb --example inspector_seed -- <empty folder>`, then `memb web --port <port>` with `MEMB_DATA_DIR` set to that folder.
