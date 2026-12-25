# Install and verify

Windows x64 is the first target; [Linux](#linux) has its own section. The archives contain the same executable. Claude Cowork only needs `memb.plugin`. Use one Windows account and keep all clients on the same data directory; otherwise they cannot share nodes. No archive installs an API client. **The first time memb runs with its own data folder it sets itself up** (since 0.21.0): it creates `%USERPROFILE%\.memberBerries\data`, writes a commented `config.toml`, copies itself to `%USERPROFILE%\.memberBerries\bin`, registers the `MemberBerriesDaemon` task (a console window is that daemon's log; keep it open) and prints one notice saying what is on. Chat capture through the hooks is on, and daily curation is on when `agy` or `codex` is found (conversation text is sent to that model; every proposal waits for your approval); see [Hooks](Hooks.md) and [Operations](Operations.md). The embedding model (207 MB) is downloaded and loaded by the daemon when it starts, or now with `memb setup model`. A [configuration file](Configuration.md) changes any setting. Keep the executable in a stable directory; do not run it directly from the ZIP viewer.

| Client | Package | Setup |
|---|---|---|
| Claude Code (CLI) | marketplace `memberberries` | `claude plugin marketplace add japlie214-dot/memberBerries`, then `claude plugin install memb@memberberries`. Update with `claude plugin update memb@memberberries`; auto-update is switched on per user in `/plugin`. The plugin is the release asset `memb-X.Y.Z.zip` (the same bytes as `memb.plugin`), pinned by its sha256 in `.claude-plugin/marketplace.json`; the Release workflow writes that file when a `vX.Y.Z` tag is pushed. Checked with the published v0.40.0 release (add, install, the memb server Connected); `claude plugin update` picking up v0.41.0 from v0.40.0 was checked too (the plugin cache held 0.41.0 and its server reported 0.41.0). The daemon's own copy of the program is not changed by a plugin update: after an update run `memb setup task` from the new plugin to move it. |
| Claude Desktop Cowork | `memb.plugin` | Use the Cowork plugin import UI if available. The skill and MCP registration are bundled. If tools do not appear, the current Cowork sandbox or policy may not let it launch a Windows process. Do not expose local memory to the network to bypass this. |
| Antigravity | `memb-agy.zip` | Extract to a stable directory. For the predictable manual route, merge `mcpServers.memb` into `.agents/mcp_config.json` in a trusted workspace or `~/.gemini/config/mcp_config.json` for the account. Use the absolute executable path. |
| Codex | `memb-codex.zip` | Extract to a stable directory. Register it with `codex mcp add memb -- 'C:\Tools\memb\server\memb.exe' mcp`, or add `[mcp_servers.memb]` to a trusted project's `.codex/config.toml`. The ZIP is not consumed by Claude's import UI. |

### One data folder for every host (nothing to set)

The Claude desktop app is a packaged app: what it writes under `%LOCALAPPDATA%` is redirected into its own package folder (`%LOCALAPPDATA%\Packages\Claude_...\LocalCache\Local\...`), and programs outside the app (the scheduled task, Codex, Antigravity, a terminal) do not see it. That is why memb no longer uses `%LOCALAPPDATA%` by default. The data folder is, in this order:

1. `MEMB_DATA_DIR`, when it is set (an absolute folder you chose);
2. `%USERPROFILE%\.memberBerries\data`, memb's own per-user folder, which every host and the daemon see alike (created on first run);
3. the old `%LOCALAPPDATA%\memberBerries` folder, only while it holds a database and the per-user folder does not exist yet. `memb doctor` then warns and `memb setup migrate` copies the store (database, `config.toml`, models) to the per-user folder without touching the old one; restart every host and the daemon afterwards. The old folder's `secrets` folder is not copied; a `key_file` in config.toml keeps pointing where you put the key.

The first-run bootstrap (config file, program copy in `%USERPROFILE%\.memberBerries\bin`, scheduled task, one notice) runs once, only for an empty per-user folder, and is skipped when `MEMB_DATA_DIR` is set. A per-user folder that already holds `memory.redb` or `config.toml` (an install made before the bootstrap existed) is never bootstrapped: memb writes only the `.first-run-done` marker and prints one short notice about the defaults, because a host may start memb without `MEMB_DATA_DIR` (Codex does). A bootstrap writes `.first-run-started` first and `.first-run-done` last, so one that was interrupted is finished by the next run (a folder interrupted by an older memb, 0.21.0 or 0.21.1, looks like an old install: run `memb setup all`). Two processes starting at once take a `.first-run-lock`: one does the work and prints the notice, the other waits briefly and prints nothing. To register or repair the task on such an install, run `memb setup task` yourself. An identical program copy in the bin folder is never replaced.

`memb doctor` also warns when the folder in use is inside an app package. `memb setup` shows the folder, the settings in effect and whether the model and the task are in place, and `memb setup config`, `task`, `model` or `all` repairs a step.

### Settings and removal without hand-editing

- `memb config list`, `get <section.key>`, `set <section.key> <value>`, `unset <section.key>` and `path` read and change `config.toml`. A value outside its range, a wrong type or an unknown setting is refused with the setting named and the file is left as it was; your comments stay. Examples: `memb config set scroll.capture false`, `memb config set curator.daemon_enabled false`.
- `memb uninstall` lists what it would remove and removes nothing. `memb uninstall --yes` asks you to type `DELETE`, then stops the daemon task, removes it, removes the user variable `MEMB_DATA_DIR` (only when it points into memb's folders), and deletes `%USERPROFILE%\.memberBerries` entirely (data, bin, models, `config.toml`, and every custom pocket, the pocket trash and the form registry, which the plan lists as counts) and the old `%LOCALAPPDATA%\memberBerries`. Any `secrets` folder (it may hold your own Snowflake key) is kept unless you also type `DELETE-SECRETS`. `MEMB_SCROLL_CAPTURE`, `MEMB_NO_MEMORY`, `MEMB_OFF`, `MEMB_POCKETS`, `MEMB_POCKET_OFF` and any other variable are never removed automatically (memb never writes them): the dry run lists them as found, and `--also-env` removes those five only. memb refuses to run unless `USERPROFILE` and `LOCALAPPDATA` are absolute folders, never deletes a drive root, your profile folder, the current folder or a folder containing either, and, in uninstall (only there: `memb config set`, `memb setup` and the first run write under the data folder and follow a junction you made on purpose), never follows a link or junction (a link inside its folders is removed as a link; a link on the way to something it would delete makes it refuse that path). Every path is normalised first (`.`/`..`, trailing separators, case) and checked against its real path, so `MEMB_DATA_DIR` counts as inside memb's folders only when both agree. A data folder outside those (`MEMB_DATA_DIR`) is reported and left; `--data-dir-too` removes only memb's own files (`memory.redb`, `config.toml`, models, `pockets\`, `forms\` and the like) from it, and only if it is a plain folder (not a link, none on the way to it) that holds `memory.redb` or `config.toml`. Files held open by a host (a running `memb mcp` or the embedding service started from a plugin) are reported: close the hosts and run it again. Remove memb from Claude, Codex and Antigravity in those apps.

### Manual configuration and removal

Use this JSON entry inside the client's existing `mcpServers` object. Double backslashes are JSON escaping, not part of the Windows path. Replace the path with the actual location. Do not replace the entire config file. Optionally add an `env` object with an absolute `MEMB_DATA_DIR` to choose the shared data directory; there is no project setting any more.

```json
{"memb":{"command":"C:\\Tools\\memb\\server\\memb.exe","args":["mcp"]}}
```

The same fields in Codex TOML:

```toml
[mcp_servers.memb]
command = 'C:\Tools\memb\server\memb.exe'
args = ['mcp']
```

To uninstall, remove only the `memb` extension/plugin or configuration entry and restart the host. For manual Codex registration use `codex mcp remove memb`. Removing the integration does not remove memory. For upgrades, close connected clients, make a backup (`memb backup now`), and replace the old binary/package with the new version.

### Verification matrix

Since v0.30.0 (tool list updated for pockets and forms): `scripts/smoke-packages.py` runs the three packaged binaries as separate stdio processes against one data directory (remember, search, update, retract, inspect) and asserts the exact eighteen-tool list (the ten node and curation tools plus the eight pocket and form tools), so `open_inspector` and the old project tools cannot ship unnoticed. Real-host installs of the v0.4 packages (Claude Desktop, Codex, AGY) are not yet verified; earlier checks covered v0.1.0 only (Cowork import and a native `search` call, Codex CLI 0.156.0 manual registration in an isolated profile, AGY 1.5.14 CLI syntax). The MCP App panel was dropped because Claude Desktop strips the UI metadata; use `memb.exe web` instead.

### Older programs and pockets (compatibility matrix)

Rehearsed with real older builds (`scripts/pocket-compat-rehearsal.py`, and the older-program rehearsals for nodes, forms, edges and search) against this build. Install the new program over the old one and keep the data folder; to go back, put the old program back.

| older program | reads and writes the Memory Pocket the new program wrote | `config.toml` with a `[pockets]` table | `config.toml` the new program writes | a node of a custom form (pocket folder opened by hand) |
|---|---|---|---|---|
| 0.21.0, 0.22.0, 0.23.0 | yes (search, inspect, remember; the new program reads what the old one wrote) | refused | read (`storage.max_nodes` and `retrieval.edge_*` are commented out) | refused, node unchanged |
| 0.24.0, 0.25.0 | yes (edges and the search rehearsal) | refused | read (`retrieval.edge_*` is commented out) | refused, node unchanged |
| 0.29.0 (0.26.0 to 0.28.0 share its config keys and were not run) | yes | refused | read | refused, node unchanged |

- The Memory Pocket file and its records are unchanged by pockets and forms. Pockets are separate folders (`pockets\<id>\`) that an older program never opens.
- That is why the generated `config.toml` and `config.example.toml` keep `[pockets]` as comments. Owner commands that write the table say so; remove the table before going back to an older program.
- `storage.max_nodes` (0.24.0 on) and `retrieval.edge_boost`, `edge_fill`, `edge_text` (0.26.0 on) are unknown to older programs, which refuse a config.toml that names them. The generated file and the example keep them as comments (their values are the defaults), so the file memb writes is read all the way back to 0.21.0. `memb config set` on one of them writes it as an active key; remove it again (`memb config unset`) before going back to a program from before that version.
- Nodes of a custom form cannot be read by any older program. They live only in custom pockets, so the Memory Pocket stays readable.

### Cross-client smoke test

1. Use only synthetic text and a fresh, absolute `MEMB_DATA_DIR` shared by both hosts.
2. In the first host ask it to show and save one `topic` with title `Orchard checklist` and description `Check the hose each Friday`. Confirm only that exact content.
3. In the second host, search for `orchard`. Confirm that the exact same ID and description are returned, including after a host restart.
4. Retract the node after checking its ID and confirming. In either host, inspect the ID again; its status should be `retracted`. Retraction is a soft delete, not physical erasure.
5. If no tools appear, verify the path, `memb.exe --version`, startup environment and workspace trust; if results are empty, compare `MEMB_DATA_DIR` in both hosts. Do not enable unauthenticated HTTP to troubleshoot.

## Linux

For x86-64 with glibc 2.39 or newer (Ubuntu 24.04, Debian 13, Fedora 40), and `curl`. The plugin `memb-linux`, in the marketplace from the first release built with it, is the Claude Code plugin with the Linux program; inside Claude Code its name is `memb`. There is no Linux package for Codex or Antigravity yet; both can start `~/.memberBerries/bin/memb mcp` as a stdio server.

To build and install it from a checkout:

```bash
cargo build --release --locked
python3 scripts/package.py
claude plugin marketplace add ./dist/linux-marketplace
claude plugin install memb-linux@memberberries-local
```

`python3 scripts/smoke-packages.py` checks the package. Such a build needs at least the glibc of the machine it was built on, and Claude Code runs it from `dist/linux-marketplace`, so keep that folder while it is installed. What this wiki says about Windows holds with these differences (where a page writes `memb.exe` and `\`, read `memb` and `/`):

| Windows | Linux |
|---|---|
| `%USERPROFILE%\.memberBerries\data` and `\bin` | `~/.memberBerries/data` and `/bin`; new files are readable by you only |
| the old `%LOCALAPPDATA%\memberBerries` folder, `memb setup migrate` | none |
| the `MemberBerriesDaemon` scheduled task and its console window | the systemd user service of that name; `systemctl --user status MemberBerriesDaemon`, log: `journalctl --user -u MemberBerriesDaemon` |
| 2 GiB cap on the daemon and the MCP server | 2 GiB cap on the daemon service, without the embedding service; the MCP server has only its memory governor |
| named pipe of the embedding service | a socket in `/run/user/<uid>`, else in `/tmp/memb-<uid>` |
| `%VAR%` in `config.toml` | the same spelling, for example `%HOME%/vault` |
| Windows' own `curl.exe` | the system's `curl` |
| `memb uninstall` needs `USERPROFILE` and `LOCALAPPDATA`, and removes the user variable `MEMB_DATA_DIR` | it needs `HOME`, and refuses while something is mounted inside a folder it would remove; take variables out of your shell's files yourself |
| `icacls` for the `secrets` folder | `chmod 700 ~/.memberBerries/secrets` |

The service keeps the `HOME`, the `PATH` and, if it is set, the `MEMB_DATA_DIR` that `memb setup task` ran with, and no other variable of your shell. Run it again after you installed `agy`, `codex` or `opencode` somewhere new, or to move the daemon to another data folder; its answer names the folder. Folders on the `PATH` that somebody else can write to, and those of the project you are in, are left out, because the daemon starts programs from there. A proxy goes into `~/.config/environment.d/memb.conf`; sign in again after that.

**The [Inspector](Inspector.md) asks for its key, also for reading** (`web.require_key`, on by default here): every account of the machine can reach `127.0.0.1:7741`, whatever the permissions of your files say. Run `memb web url` once and open that address; the browser then remembers it. Where you are the only user, `memb config set web.require_key false` makes the plain address work, as on Windows. The commands of the curator cannot be changed on the page, only with `memb config` in a terminal.

## Cloud embeddings (Snowflake AI_EMBED)

If you have a Snowflake account with Cortex access, memb can use its `AI_EMBED` function instead of a local model. **This sends node titles, descriptions and search queries (and, on the first search, every node you have) to Snowflake.** It is used only when you add the table below, and only when no local model is in use: an explicit `embeddings.gemma_model_dir` or port, or an installed local model (`memb models install`), always wins.

```toml
[embeddings.snowflake]
account   = "ab14212.ap-southeast-1"
user      = "YOUR_USER"
warehouse = "YOUR_WAREHOUSE"
# role    = "YOUR_ROLE"                       # optional: the role needs SNOWFLAKE.CORTEX_USER or CORTEX_EMBED_USER
# model   = "snowflake-arctic-embed-m-v1.5"   # default
key_file  = '%LOCALAPPDATA%\memberBerries\secrets\snowflake_private_key.p8'   # single quotes: a TOML literal string, backslashes stay as they are
```

The key is an unencrypted PKCS#8 private key (`-----BEGIN PRIVATE KEY-----`) registered on your Snowflake user (`ALTER USER ... SET RSA_PUBLIC_KEY=...`). It stays in that file: memb reads it, signs a short-lived token with it and never copies, prints or sends it. Keep it somewhere only your user can read, for example (on Linux: `chmod 700` on its folder, and `key_file = '%HOME%/.memberBerries/secrets/snowflake_private_key.p8'`):

```powershell
icacls "%LOCALAPPDATA%\memberBerries\secrets" /inheritance:r /grant:r "%USERNAME%:(OI)(CI)F"
```

Measured on a 30-node synthetic corpus ([evidence](../evidence/t031-snowflake-ai-embed.md)): the default `snowflake-arctic-embed-m-v1.5` with memb's retrieval prefix ranks best (recall@1 0.93) and is the fastest, about 0.8 s per request; `snowflake-arctic-embed-l-v2.0` is nearly as good and slower. Searches take about 1 s each (the first one after a change also embeds the new nodes, 16 per request). `memb doctor` reports the backend and checks that the key file is readable without making a request.

## Semantic search (EmbeddingGemma 2)

Out of the box memb searches lexically. For meaning-based search it can run Google's EmbeddingGemma 2 on your CPU, inside memb, with nothing sent anywhere. The model is not in the package (207 MB for the 4-bit build, 346 MB for the 8-bit build), so it is fetched once:

```powershell
memb models install
```

memb reads your machine (CPU features, physical cores, RAM) and picks the build that fits: a weaker machine gets the 4-bit build with 256-wide vectors, a machine with AVX2 or AVX-512, at least 8 physical cores and 16 GB gets the 8-bit build with 512-wide vectors. A machine without AVX2 with FMA (or AVX-512), or with under 8 GB of RAM, is told it cannot run the model well and nothing is installed; `memb models install --variant q4` overrides that. The command says what it will download and from where, and asks you to type `yes` (or pass `--yes`). It fetches three files from one pinned revision of `onnx-community/embeddinggemma-2-ONNX` on Hugging Face into `%LOCALAPPDATA%\memberBerries\models\embeddinggemma-2` (4-bit) or `...\embeddinggemma-2-int8` (8-bit), checks each file's size and SHA-256 against values built into memb, and makes a file visible only after it matches. An interrupted download resumes when you run the command again. A running memb server or host picks the model up when it restarts.

- `memb models status` shows this machine, the recommended build and what is installed (`--verify` also hashes the files); `memb doctor` reports it too.
- `memb models disable` stops memb from using an installed model automatically without deleting it (`memb models enable` turns it back on; installing also does). An explicit `embeddings.gemma_model_dir` or `embeddings.port` is not affected, and `embeddings.enabled = false` switches everything off.
- `memb models remove` deletes it; search is lexical again.
- `embeddings.threads` (1 to 64; same as the environment variable `MEMB_EMBED_THREADS`, which wins) sets the threads ONNX Runtime uses for one embedding. The default is half the physical cores, at least 2 and at most 8 (6 on a 12-core machine), chosen from measurements: a short query took about 90 ms with 6 to 12 threads and 154 ms with 2; see evidence/t038-embedding-threads.md and evidence/t036-embeddinggemma-q4-benchmark.md, which also say what to expect from a first search (the index is built then, about 0.3 s per node).
- To let memb do this on its own, set `embeddings.auto_download = true`: the daemon then downloads the model when it starts, if none is installed and no other backend is chosen, and loads it. The file that the first run writes has this on.
- An explicit choice always wins: `embeddings.gemma_model_dir`, `embeddings.port` or `embeddings.enabled = false`.
- A search never waits for the vector index. After the model appears (or after nodes change) a search answers at once from lexical search plus the vectors that are already saved, and the MCP server embeds the missing nodes in the background (about 0.3 s per node: 100 nodes took 33 s), saving its progress every 16 nodes so an interrupted build resumes where it stopped. Hooks and `memb search` never start a build. `memb doctor` shows whether the index is up to date.
- It needs Windows' own `curl.exe` (present on Windows 10 and later), or on Linux the system's `curl`.
