# Read-only inspector

The v0.4 inspector displays the **unified** local memory graph in a browser. Project isolation and the project selector from v0.3 are no longer present: anyone with access to the inspector can see nodes migrated from every legacy project in that data directory. Use search and page controls to navigate nodes; graph links are displayed only when both endpoints are on the current page. Select a node to inspect its description, properties and parent IDs. Drag to pan, scroll or use the zoom buttons, and use the list as an alternative to the graph. Refresh reloads the data; the viewer cannot modify nodes.

## Local web app

Run the Windows executable from a directory you control:

```powershell
.\memb.exe web
```

Open the entire URL printed in the terminal, including its private fragment. Use `web --port 0` to select an available port. Stop the process with Ctrl+C. Do not share the URL, proxy the server, or expose its port. The server binds to IPv4 loopback, checks host and origin, and requires a random per-process access key for API reads. `MEMB_DATA_DIR` selects the local data directory; `MEMB_PROJECT` no longer restricts access.

Since 0.37.0 the page is the whole memory graph on one canvas with the daemon, curator, proposal and version charts under it (see [Operations](Operations.md)); it is still read-only. Since 0.38.0 a row of pockets above the graph switches it to any pocket's own graph, a pocket card shows its state, forms, contents and shape, a Forms section lists every form with its definition, and a Retired switch adds superseded and retracted nodes. Since 0.39.0 an Evidence section shows where the captured chunks are (waiting, staged, curated) and the sessions behind them, and a Health section lists the checks of `memb doctor` with every Windows path replaced by a marker (see the 0.39.0 entry of the CHANGELOG for what the replacement recognises); neither shows conversation text. Since 0.40.0 Shift+Enter in the find box runs memb's own search (hits with how they matched, related nodes, partial-answer notices), and a Curator section opens any proposal (its action, sources by id and a before and after of what it changed) or agent run (its tool calls, refusals and timeline). Since 0.41.0 the node drawer compares any two kept versions of a node, and a square in the Evidence section or a source chunk of a proposal opens the chunk's messages as plain text (the same capture and memory switches as `memb chunk read`: refused when capture or memory is off).

Opening a legacy data directory initiates a schema migration. Stop all old Memb clients and make a verified backup first. The migration preserves the legacy table and records legacy project and ID metadata, but IDs in the unified graph may differ. Older clients must not write the old table afterward: the new store detects legacy changes and refuses access rather than silently diverging. Test recovery using copies before relying on a migration.

The current implementation uses the local browser inspector rather than the earlier MCP App panel. Host integration and release packaging for this version are not yet verified.
