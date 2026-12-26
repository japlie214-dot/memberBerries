"""Verify packaged executables exchange nodes without touching live profiles."""
import hashlib
import shutil
import json
import os
import subprocess
import tempfile
import zipfile
from pathlib import Path

from sys import argv

ROOT = Path(__file__).resolve().parents[1]
EXPECTED_TOOLS = {"remember", "search", "inspect", "update", "supersede", "retract", "curator_evidence", "curator_preview", "curator_apply", "scroll_chunk_read", "create_pocket", "list_pockets", "update_pocket", "delete_pocket", "define_form", "describe_form", "update_form", "delete_form"}

def outline_nodes(text):
    """The nodes a v1 search outline lists (0.28.0 and later): `#id form · title · ...` lines, direct
    hits first, each with its description excerpt when it has one (related nodes have none)."""
    nodes = []
    lines = text.splitlines()
    for i, line in enumerate(lines):
        if not line.startswith("#"):
            continue
        head, _, rest = line[1:].partition(" ")
        form, _, rest = rest.partition(" · ")
        title = rest.rsplit(" · ", 1)[0]
        nxt = lines[i + 1] if i + 1 < len(lines) else ""
        desc = nxt[3:] if nxt.startswith("   ") and not nxt[3:].startswith(("→", "←", "↔")) else ""
        nodes.append({"id": int(head), "form": form, "title": title, "desc": desc})
    return nodes


def reply_body(text):
    """A tool reply's body: JSON for every tool and for search before 0.28.0; the v1 search outline is
    read as {"nodes": [...]} so one check covers the old and the new program."""
    try:
        return json.loads(text)
    except ValueError:
        return {"nodes": outline_nodes(text)}



def call(exe, store, tool, args):
    frames = [
        {"id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "archive-smoke", "version": "1"}}},
        {"method": "notifications/initialized"},
        {"id": 2, "method": "tools/list"},
        {"id": 3, "method": "tools/call", "params": {"name": tool, "arguments": args}},
    ]
    request = "".join(json.dumps({"jsonrpc": "2.0", **f}) + "\n" for f in frames)
    run = subprocess.run([exe, "mcp"], input=request, capture_output=True, text=True, encoding="utf-8", timeout=20, check=True,
                         env={**os.environ, "MEMB_DATA_DIR": str(store)})
    assert not run.stderr, run.stderr
    init, tools, response = map(json.loads, run.stdout.splitlines())
    assert init["result"]["protocolVersion"] == "2025-06-18"
    assert {t["name"] for t in tools["result"]["tools"]} == EXPECTED_TOOLS
    assert not response["result"]["isError"], response
    return reply_body(response["result"]["content"][0]["text"])


HOOK_FILES = {"memb.plugin": "hooks/hooks.json", "memb-codex.zip": "hooks/hooks.json", "memb-agy.zip": "hooks.json"}
LINUX = "-linux-x64.zip"


def hook_commands(name, archive):
    """Every command string a package's hook file declares, as the host would run it."""
    data = json.loads(archive.read(HOOK_FILES.get(name, "hooks/hooks.json")))
    if name == "memb-agy.zip":  # {"<group>": {"Stop": [{...}]}}
        groups = [h for group in data.values() for event in group.values() if isinstance(event, list) for h in event]
        events = {e for group in data.values() for e in group if e != "enabled"}
    else:  # {"hooks": {"<Event>": [{"hooks": [{...}]}]}}
        groups = [h for matcher in (m for v in data["hooks"].values() for m in v) for h in matcher["hooks"]]
        events = set(data["hooks"])
    return events, [" ".join([h["command"], *h.get("args", [])]) for h in groups]


def codex_problems(commands, mcp):
    """What Codex 0.156.0 on Windows cannot run (T027, T049). `commands` are the hook commands, `mcp` the parsed .mcp.json.

    A hook command that starts with a quote exits 1 before it reaches the program. The plugin MCP entry gets no
    ${PLUGIN_ROOT} substitution and no plugin-root working directory by default, so a bare `memb.exe` is "program not
    found"; a relative command with a relative `cwd` is resolved against the plugin root and starts.
    """
    problems = [f"hook command starts with a quote: {c}" for c in commands if c.lstrip().startswith(('"', "'"))]
    for key, server in mcp["mcpServers"].items():
        command = server.get("command", "")
        if "${" in command or not command.replace("\\", "/").startswith("./") or "server/memb.exe" not in command.replace("\\", "/"):
            problems.append(f"mcp server {key}: command {command!r} is not a ./server/memb.exe relative path")
        if server.get("cwd") != ".":
            problems.append(f"mcp server {key}: cwd {server.get('cwd')!r} is not '.' (relative to the plugin root)")
    return problems


def check_hooks(name, archive, exe, tmp):
    events, commands = hook_commands(name, archive)
    if name == "memb-codex.zip":
        problems = codex_problems(commands, json.loads(archive.read(".mcp.json")))
        assert not problems, problems
    want = {"memb-agy.zip": {"Stop"}, "memb-codex.zip": {"SessionStart", "UserPromptSubmit", "Stop"}}.get(name, {"SessionStart", "UserPromptSubmit", "Stop", "PostCompact"})
    assert events == want, (name, events)
    assert commands and all("server" in c and ("memb.sh" if name.endswith(LINUX) else "memb.exe") in c and " hook " in f" {c} " and f"--cli" in c for c in commands), commands
    # Every hook of the packaged binary runs, and without memories only the start of a chat says something.
    cwd = tmp / "hook-cwd"
    cwd.mkdir(exist_ok=True)
    payload = json.dumps({"session_id": "smoke", "cwd": str(cwd), "prompt": "hello", "last_assistant_message": "hi"})
    data = tmp / f"hook-data-{name}"
    env = {k: v for k, v in os.environ.items() if not k.startswith("MEMB_")}
    for extra in ({}, {"MEMB_SCROLL_CAPTURE": "1"}):
        for event in ("session-start", "prompt-submit", "assistant-stop", "compacted"):
            run = subprocess.run([exe, "hook", event, "--cli", "cc"], input=payload, capture_output=True, text=True, encoding="utf-8", timeout=30,
                                 env={**env, "MEMB_DATA_DIR": str(data), **extra}, cwd=cwd)
            said = run.stdout
            if event == "session-start":
                # With no memories yet a chat still starts with what the Handbook has for it, and nothing else.
                text = json.loads(said)["hookSpecificOutput"]["additionalContext"]
                assert text.startswith("From memb's Handbook") and all(f"#{lesson} " in text for lesson in (1000002, 1000003, 1000004, 1000005)), text
                said = ""
            assert run.returncode == 0 and said == "", (name, event, extra, run.returncode, run.stdout)
    return len(commands)


def check_linux(package, archive, tmp):
    """Every command the Linux package declares starts its program, as the host would run it: from the
    whole unpacked plugin, and without the permission to run it, as an installer may leave it."""
    modes = {i.filename: i.external_attr >> 16 for i in archive.infolist()}
    assert all(mode == (0o100755 if name.startswith("server/") else 0o100644) for name, mode in modes.items()), modes
    root = tmp / "plugin"
    archive.extractall(root)
    program = root / "server/memb"
    hooks = [h for event in json.loads(archive.read("hooks/hooks.json"))["hooks"].values() for m in event for h in m["hooks"]]
    for entry in (json.loads(archive.read(".mcp.json"))["mcpServers"]["memb"], *hooks):
        program.chmod(0o644)
        command = [part.replace("${CLAUDE_PLUGIN_ROOT}", str(root)) for part in (entry["command"], *entry["args"])]
        is_mcp = entry["args"][-1] == "mcp"
        given = {"jsonrpc": "2.0", "id": 1, "method": "ping"} if is_mcp else {"session_id": "smoke", "cwd": str(tmp), "prompt": "hello", "last_assistant_message": "hi", "compact_summary": "hi"}
        run = subprocess.run(command, input=json.dumps(given) + "\n", capture_output=True, text=True, encoding="utf-8", timeout=30, cwd=tmp,
                             env={**os.environ, "MEMB_DATA_DIR": str(tmp / "linux-data")})
        assert run.returncode == 0 and not run.stderr, (command, run)
        assert not is_mcp or json.loads(run.stdout)["id"] == 1, run.stdout
    print(f"declared commands ok: {package.name} ({1 + len(hooks)} commands)")
    return program


def main(temp_parent):
    dist = ROOT / "dist"
    with tempfile.TemporaryDirectory(prefix="memb package smoke ", dir=temp_parent) as tmp:
        tmp = Path(tmp)
        paths = {}
        for spec in (dist / "SHA256SUMS.txt").read_text(encoding="ascii").splitlines():
            digest, name = spec.split("  ")
            package = dist / name
            assert hashlib.sha256(package.read_bytes()).hexdigest() == digest
            with zipfile.ZipFile(package) as archive:
                assert archive.testzip() is None
                if name.endswith(LINUX) == (os.name == "nt"):
                    continue  # the program of the other system
                if name.endswith(LINUX):
                    path = check_linux(package, archive, tmp)
                else:
                    path = tmp / name / "memb.exe"
                    path.parent.mkdir()
                    path.write_bytes(archive.read("server/memb.exe"))
                paths[name] = path
                if name in HOOK_FILES or name.endswith(LINUX):
                    print(f"hooks ok: {name} ({check_hooks(name, archive, path, tmp)} commands)")
                if name == "memb-agy.zip" and shutil.which("agy"):
                    check = subprocess.run(["agy", "plugin", "validate", str(package), "--strict"], capture_output=True, text=True, encoding="utf-8", timeout=60)
                    assert check.returncode == 0, check.stdout + check.stderr
                    print("agy plugin validate --strict: ok")
        store = tmp / "data"
        # On Linux one package plays all three hosts.
        only = next(iter(paths.values()))
        plugin, agy, codex = (paths.get(n, only) for n in ("memb.plugin", "memb-agy.zip", "memb-codex.zip"))
        node = call(plugin, store, "remember", {"title": "Orchard", "desc": "Check the hose each Friday", "form": "topic", "parents": [], "confirmed": True})["node"]
        for exe in (agy, codex):
            found = call(exe, store, "search", {"query": "orchard"})["nodes"]
            assert [(n["id"], n["form"], n["title"]) for n in found] == [(node["id"], "topic", node["title"])], found
        updated = call(agy, store, "update", {"id": node["id"], "properties": {"checked": "yes"}, "confirmed": True})["node"]
        assert updated["properties"] == {"checked": "yes"}
        assert call(codex, store, "retract", {"id": node["id"], "confirmed": True})["retracted_root"] == node["id"]
        assert call(plugin, store, "inspect", {"id": node["id"]})["node"]["status"] == "retracted"
        print(f"PASS: {len(paths)} packaged program(s) shared memory from separate stdio processes")


if __name__ == "__main__":
    main(argv[1] if len(argv) > 1 else os.environ.get("RUNNER_TEMP"))
