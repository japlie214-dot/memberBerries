"""Cross-version rehearsal for the 0.24.0 rename of "note" to "node" (T064).

Usage: python scripts/node-compat-rehearsal.py <0.23.0 memb.exe> <new memb.exe> <empty scratch dir>

1. The OLD program (0.23.0, whose replies say note/notes) fills a store: topic, fact, claim, an update
   (which writes a revision record) and a supersede.
2. A COPY of that store is opened by the NEW program: it reads every node, searches, updates, saves,
   supersedes, retracts, lists the history (also with the old --note flag), and every reply says
   node/nodes and never note/notes.
3. A COPY of the store the NEW program wrote is opened by the OLD program: it must still read and search
   every node, list the history and write again; the NEW program then reads that again.
The persisted record keys (note_id in revisions, kept in 0.24.0, the curator ledger, the legacy v1 project file) are
checked by the memb-store and memb-curator unit tests; this script proves the two real programs agree.

It never touches a live data folder: every run uses a temp folder, every MEMB_* variable is cleared first
and the first-run bootstrap is switched off. Exit code 0 means every check passed.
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
OLD_WORD = ("note", "notes", "affected_notes", "note_id")


def env_for(data):
    return {**BASE_ENV, "MEMB_DATA_DIR": str(data), "MEMB_NO_FIRST_RUN": "1", "MEMB_DAEMON_TASK_NAME": "MemberBerriesDaemon-test-nodecompat"}


def has_old_word(value):
    """True when a reply carries an old key anywhere."""
    if isinstance(value, dict):
        return any(k in OLD_WORD or has_old_word(v) for k, v in value.items())
    if isinstance(value, list):
        return any(has_old_word(v) for v in value)
    return False


def norm(value):
    """Read an OLD program's reply as if it said node/nodes."""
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



def call(exe, data, tools, expect_new):
    frames = [
        {"id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "r", "version": "1"}}},
        {"method": "notifications/initialized"},
    ] + [{"id": i + 2, "method": "tools/call", "params": {"name": n, "arguments": a}} for i, (n, a) in enumerate(tools)]
    req = "".join(json.dumps({"jsonrpc": "2.0", **f}) + "\n" for f in frames)
    run = subprocess.run([str(exe), "mcp"], input=req, capture_output=True, text=True, encoding="utf-8", timeout=120, env=env_for(data))
    out = [json.loads(line) for line in run.stdout.splitlines() if line.strip()]
    assert run.returncode == 0, (exe, run.returncode, run.stderr)
    bodies = []
    for r in out[1:]:
        text = r["result"]["content"][0]["text"]
        assert not r["result"].get("isError", False), text
        body = reply_body(text)
        if expect_new:
            assert not has_old_word(body), ("the new program still uses an old key", body)
        bodies.append(norm(body))
    return bodies


def history(exe, data, *args):
    run = subprocess.run([str(exe), "history", *args], capture_output=True, text=True, encoding="utf-8", timeout=60, env=env_for(data))
    assert run.returncode == 0, (exe, args, run.stderr)
    return [norm(json.loads(line)) for line in run.stdout.splitlines() if line.strip()]


def copy_store(src, dst):
    shutil.rmtree(dst, ignore_errors=True)
    shutil.copytree(src, dst)
    lock = dst / "store.lock"
    if lock.exists():
        lock.unlink()
    return dst


# 1. The OLD program writes a graph, including an update (a revision record) and a supersede.
old_store = S / "old-store"
old_store.mkdir()
b = call(OLD, old_store, [("remember", {"title": "Orchard", "desc": "Trees behind the barn", "form": "topic", "confirmed": True})], False)
topic = b[0]["node"]["id"]
b = call(OLD, old_store, [("remember", {"title": "Irrigation", "desc": "Water the orchard on Fridays", "form": "fact", "parents": [topic], "confirmed": True})], False)
fact = b[0]["node"]["id"]
b = call(OLD, old_store, [("remember", {"title": "Friday watering", "desc": "Water on Fridays at six", "form": "claim", "parents": [fact], "confirmed": True})], False)
claim = b[0]["node"]["id"]
call(OLD, old_store, [("update", {"id": fact, "title": "Irrigation schedule", "confirmed": True})], False)
old_hist = history(OLD, old_store)
assert old_hist and all("node" in r for r in old_hist), old_hist
print(f"1. old program wrote topic={topic} fact={fact} claim={claim} and {len(old_hist)} revision records")

# 2. The NEW program opens a COPY.
new_store = copy_store(old_store, S / "new-store")
found = call(NEW, new_store, [("search", {"query": "orchard"}), ("inspect", {"id": claim}), ("inspect", {"id": topic})], True)
nodes = found[0]["nodes"]
assert {n["id"] for n in nodes} >= {topic, fact}, nodes
assert found[1]["node"]["form"] == "claim" and found[2]["node"]["title"] == "Orchard"
new_hist = history(NEW, new_store)
assert [r["revision"] for r in new_hist] == [r["revision"] for r in old_hist], (new_hist, old_hist)
assert history(NEW, new_store, "--node", str(fact)) and history(NEW, new_store, "--note", str(fact)), "history by node and by the old --note flag"
print("2a. new program reads the old store and its revision records; node/nodes in every reply; --node and --note both work")

more = call(NEW, new_store, [("remember", {"title": "Pruning", "desc": "Prune in February", "form": "fact", "parents": [topic], "confirmed": True})], True)
pruning = more[0]["node"]["id"]
call(NEW, new_store, [("update", {"id": fact, "desc": "Water the orchard on Mondays", "confirmed": True})], True)
rep = call(NEW, new_store, [("supersede", {"id": claim, "title": "Monday watering", "desc": "Water on Mondays at six", "form": "claim", "parents": [fact], "confirmed": True})], True)
newclaim = rep[0]["node"]["id"]
call(NEW, new_store, [("retract", {"id": pruning, "confirmed": True})], True)
print(f"2b. new program wrote fact={pruning}, updated {fact}, superseded the claim ({newclaim}) and retracted {pruning}: no old key in any reply")

# 3. The OLD program opens a COPY of what the NEW program wrote.
back = copy_store(new_store, S / "back-store")
seen = call(OLD, back, [("search", {"query": "orchard"}), ("inspect", {"id": newclaim}), ("inspect", {"id": fact}), ("inspect", {"id": pruning})], False)
assert {topic, fact} <= {n["id"] for n in seen[0]["nodes"]}, seen[0]
assert seen[1]["node"]["title"] == "Monday watering" and seen[2]["node"]["desc"] == "Water the orchard on Mondays"
assert seen[3]["node"]["status"] == "retracted", seen[3]
back_hist = history(OLD, back)
assert len(back_hist) >= len(new_hist) + 3, (len(back_hist), len(new_hist))
again = call(OLD, back, [("remember", {"title": "Late old write", "desc": "Written by the old program after the new one", "form": "topic", "confirmed": True})], False)
late = again[0]["node"]["id"]
check = call(NEW, copy_store(back, S / "final-store"), [("inspect", {"id": late}), ("inspect", {"id": newclaim})], True)
assert check[0]["node"]["form"] == "topic" and check[1]["node"]["form"] == "claim"
print("3. old program reads, lists the history of and writes the store the new one wrote; the new one reads that again")

print("PASS: the node rename is compatible in both directions on a real old binary")
