"""Cross-version rehearsal for the T061 rename of a node's `kind` to `form`.

Usage: python scripts/form-compat-rehearsal.py <0.22.0 memb.exe> <new memb.exe> <empty scratch dir>

1. The OLD program (0.22.0 or earlier, which writes and requires `kind`) fills a store.
2. A COPY of that store is opened by the NEW program: it reads every node, searches, updates,
   saves new nodes (with `form`, and once with the old input name `kind`) and supersedes a claim.
3. A COPY of the store the NEW program wrote is opened by the OLD program: it must still read
   and search every node, including the ones the new program wrote (older programs require
   `kind`, so the new one writes it next to `form`).
The raw bytes of the records (`form`, the `kind` copy, `pocket`, `form_version`, and no copy
inside properties) are checked by the memb-store unit tests, not here.

It never touches a live data folder: every run uses a temp folder, every MEMB_* variable is
cleared first and the first-run bootstrap is switched off. Exit code 0 means every check passed.
"""
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

OLD, NEW, S = (Path(a).resolve() for a in sys.argv[1:4])
S.mkdir(parents=True, exist_ok=True)
assert not any(S.iterdir()), "scratch dir must be empty"
BASE_ENV = {k: v for k, v in os.environ.items() if not k.startswith("MEMB_")}


def norm(value):
    """Read any program's reply as if it said node/nodes (programs before 0.24.0 say note/notes)."""
    if isinstance(value, dict):
        ren = {"note": "node", "notes": "nodes", "affected_notes": "affected_nodes", "note_id": "node_id"}
        return {ren.get(k, k): norm(v) for k, v in value.items()}
    if isinstance(value, list):
        return [norm(v) for v in value]
    return value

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



def call(exe, data, tools):
    frames = [
        {"id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "r", "version": "1"}}},
        {"method": "notifications/initialized"},
    ] + [{"id": i + 2, "method": "tools/call", "params": {"name": n, "arguments": a}} for i, (n, a) in enumerate(tools)]
    req = "".join(json.dumps({"jsonrpc": "2.0", **f}) + "\n" for f in frames)
    env = {**BASE_ENV, "MEMB_DATA_DIR": str(data), "MEMB_NO_FIRST_RUN": "1", "MEMB_DAEMON_TASK_NAME": "MemberBerriesDaemon-test-formcompat"}
    run = subprocess.run([str(exe), "mcp"], input=req, capture_output=True, text=True, encoding="utf-8", timeout=120, env=env)
    out = [json.loads(line) for line in run.stdout.splitlines() if line.strip()]
    assert run.returncode == 0, (exe, run.returncode, run.stderr)
    results = []
    for r in out[1:]:
        text = r["result"]["content"][0]["text"]
        try:
            results.append((r["result"].get("isError", False), norm(reply_body(text))))
        except ValueError:
            results.append((r["result"].get("isError", False), text))
    return results


def ok(results):
    for err, body in results:
        assert not err, body
    return [b for _, b in results]


def copy_store(src, dst):
    shutil.rmtree(dst, ignore_errors=True)
    shutil.copytree(src, dst)
    lock = dst / "store.lock"
    if lock.exists():
        lock.unlink()
    return dst


# 1. The OLD program writes a graph, including a supersede and an update.
old_store = S / "old-store"
old_store.mkdir()
b = ok(call(OLD, old_store, [
    ("remember", {"title": "Orchard", "desc": "Trees behind the barn", "kind": "topic", "confirmed": True, "properties": {"form": "a property named like the new field", "kind": "and one named like the old"}}),
]))
topic = b[0]["node"]["id"]
b = ok(call(OLD, old_store, [
    ("remember", {"title": "Irrigation", "desc": "Water the orchard on Fridays", "kind": "fact", "parents": [topic], "confirmed": True}),
]))
fact = b[0]["node"]["id"]
b = ok(call(OLD, old_store, [
    ("remember", {"title": "Friday watering", "desc": "Water on Fridays at six", "kind": "claim", "parents": [fact], "confirmed": True}),
]))
claim = b[0]["node"]["id"]
ok(call(OLD, old_store, [("update", {"id": fact, "title": "Irrigation schedule", "confirmed": True})]))
print(f"1. old program wrote topic={topic} fact={fact} claim={claim}")

# 2. The NEW program opens a COPY.
new_store = copy_store(old_store, S / "new-store")
found = ok(call(NEW, new_store, [("search", {"query": "orchard"}), ("inspect", {"id": claim}), ("inspect", {"id": topic})]))
nodes = found[0]["nodes"]
assert {n["id"] for n in nodes} >= {topic, fact}, nodes
for n in nodes:
    assert "form" in n and "kind" not in n, n
# The search reply carries no record boilerplate since 0.28.0 (T071): pocket and form_version are read with inspect.
assert found[1]["node"]["pocket"] == "memory" and found[1]["node"]["form_version"] == 1, found[1]
by_id = {n["id"]: n for n in nodes}
assert by_id[topic]["form"] == "topic" and by_id[fact]["form"] == "fact", by_id
assert found[1]["node"]["form"] == "claim" and "kind" not in found[1]["node"]
# The property keys the user chose are untouched by the rename.
props = found[2]["node"]["properties"]
assert props == {"form": "a property named like the new field", "kind": "and one named like the old"}, props
print("2a. new program reads the old store: forms, defaults and user properties intact")

more = ok(call(NEW, new_store, [
    ("remember", {"title": "Pruning", "desc": "Prune in February", "form": "fact", "parents": [topic], "confirmed": True}),
    ("remember", {"title": "Old input name", "desc": "Saved with the old field name", "kind": "fact", "parents": [topic], "confirmed": True}),
]))
pruning, oldname = more[0]["node"]["id"], more[1]["node"]["id"]
assert more[0]["node"]["form"] == "fact" and more[1]["node"]["form"] == "fact"
assert all("kind" not in m["node"] for m in more)
ok(call(NEW, new_store, [("update", {"id": fact, "desc": "Water the orchard on Mondays", "confirmed": True})]))
rep = ok(call(NEW, new_store, [("supersede", {"id": claim, "title": "Monday watering", "desc": "Water on Mondays at six", "kind": "claim", "parents": [fact], "confirmed": True})]))
newclaim = rep[0]["node"]["id"]
print(f"2b. new program wrote fact={pruning} (form) fact={oldname} (old input name) claim={newclaim} (supersede) and updated {fact}")

# 3. The OLD program opens a COPY of what the NEW program wrote.
back = copy_store(new_store, S / "back-store")
seen = ok(call(OLD, back, [("search", {"query": "orchard"}), ("search", {"query": "pruning"}), ("inspect", {"id": newclaim}), ("inspect", {"id": oldname}), ("inspect", {"id": fact})]))
ids = {n["id"] for n in seen[0]["nodes"]} | {n["id"] for n in seen[1]["nodes"]}
assert {topic, fact, pruning} <= ids, ids
assert seen[2]["node"]["kind"] == "claim" and seen[2]["node"]["title"] == "Monday watering"
assert seen[3]["node"]["kind"] == "fact"
assert seen[4]["node"]["desc"] == "Water the orchard on Mondays"
# and the old program can write to it again, which the new program then reads
again = ok(call(OLD, back, [("remember", {"title": "Late old write", "desc": "Written by the old program after the new one", "kind": "topic", "confirmed": True})]))
late = again[0]["node"]["id"]
check = ok(call(NEW, copy_store(back, S / "final-store"), [("inspect", {"id": late}), ("inspect", {"id": newclaim})]))
assert check[0]["node"]["form"] == "topic" and check[1]["node"]["form"] == "claim"
print("3. old program reads and writes the store the new one wrote; the new one reads that again")

print("PASS: the form rename is compatible in both directions on a real old binary")
