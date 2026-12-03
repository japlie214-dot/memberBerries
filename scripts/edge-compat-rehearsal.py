"""Cross-version rehearsal for the 0.25.0 edges (T065).

Usage: python scripts/edge-compat-rehearsal.py <0.24.0 memb.exe> <new memb.exe> <empty scratch dir>

1. The OLD program (0.24.0, whose replies carry `parents`) fills a store: two topics, a fact, a claim and
   an update (which writes a revision record).
2. A COPY of that store is opened by the NEW program: every node loads with `edges` (the old parents as
   out-edges with the default label: about for a fact, cites for a claim), no reply carries `parents`,
   and the NEW program writes labelled edges: a fact with its own label, a claim that refutes, an update
   that moves and relabels an edge, a supersede, a retract. The `parents` short form still works, and
   so do the refusals (an `in` edge, a label of 11 characters, both `parents` and `edges`).
3. A COPY of the store the NEW program wrote is opened by the OLD program: it reads every node (its
   `parents` equal the targets of the labelled edges), searches, lists the history and writes again,
   including a rewrite of a node that had a labelled edge. The NEW program then reads that store: the
   targets survive and the labels of the rewritten node read back as the default (the documented limit).
Two-way (`both`) and inward edges cannot be written to a built-in form yet (the new program refuses
them, step 2); the stored form of every direction is covered by the memb-core and memb-store unit tests.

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


def env_for(data):
    return {**BASE_ENV, "MEMB_DATA_DIR": str(data), "MEMB_NO_FIRST_RUN": "1", "MEMB_DAEMON_TASK_NAME": "MemberBerriesDaemon-test-edgecompat"}


def has_key(value, key):
    if isinstance(value, dict):
        return any(k == key or has_key(v, key) for k, v in value.items())
    if isinstance(value, list):
        return any(has_key(v, key) for v in value)
    return False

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



def call(exe, data, tools, expect_new, allow_errors=False):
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
        failed = r["result"].get("isError", False)
        if failed and not allow_errors:
            raise AssertionError(text)
        body = text if failed else reply_body(text)
        if expect_new and not failed:
            assert not has_key(body, "parents"), ("the new program still carries parents in a reply", body)
        bodies.append(("error", body) if failed else body)
    return bodies


def history(exe, data, *args):
    run = subprocess.run([str(exe), "history", *args], capture_output=True, text=True, encoding="utf-8", timeout=60, env=env_for(data))
    assert run.returncode == 0, (exe, args, run.stderr)
    return [json.loads(line) for line in run.stdout.splitlines() if line.strip()]


def copy_store(src, dst):
    shutil.rmtree(dst, ignore_errors=True)
    shutil.copytree(src, dst)
    lock = dst / "store.lock"
    if lock.exists():
        lock.unlink()
    return dst


def edge(to, label):
    return {"to": to, "label": label}


# 1. The OLD program writes a graph, including an update (a revision record).
old_store = S / "old-store"
old_store.mkdir()
topic = call(OLD, old_store, [("remember", {"title": "Orchard", "desc": "Trees behind the barn", "form": "topic", "confirmed": True})], False)[0]["node"]["id"]
topic2 = call(OLD, old_store, [("remember", {"title": "Cellar", "desc": "Where the apples are kept", "form": "topic", "confirmed": True})], False)[0]["node"]["id"]
fact = call(OLD, old_store, [("remember", {"title": "Irrigation", "desc": "Water the orchard on Fridays", "form": "fact", "parents": [topic], "confirmed": True})], False)[0]["node"]["id"]
claim = call(OLD, old_store, [("remember", {"title": "Friday watering", "desc": "Water on Fridays at six", "form": "claim", "parents": [fact], "confirmed": True})], False)[0]["node"]["id"]
call(OLD, old_store, [("update", {"id": fact, "title": "Irrigation schedule", "confirmed": True})], False)
old_hist = history(OLD, old_store)
assert old_hist, old_hist
print(f"1. old program wrote topics {topic},{topic2} fact={fact} claim={claim} and {len(old_hist)} revision records")

# 2. The NEW program opens a COPY.
new_store = copy_store(old_store, S / "new-store")
found = call(NEW, new_store, [("search", {"query": "orchard"}), ("inspect", {"id": fact}), ("inspect", {"id": claim}), ("inspect", {"id": topic})], True)
assert {n["id"] for n in found[0]["nodes"]} >= {topic, fact}, found[0]
assert found[1]["node"]["edges"] == [edge(topic, "about")], found[1]
assert found[2]["node"]["edges"] == [edge(fact, "cites")], found[2]
assert found[3]["node"]["edges"] == [], found[3]
assert [r["revision"] for r in history(NEW, new_store)] == [r["revision"] for r in old_hist]
print("2a. new program reads the old store: old parents are out-edges with the default label; no reply carries parents")

w = call(NEW, new_store, [
    ("remember", {"title": "Pruning", "desc": "Prune in February", "form": "fact", "edges": [edge(topic, "in"), {"to": topic2}], "confirmed": True}),
    ("remember", {"title": "Short form", "desc": "Written with the parents short form", "form": "fact", "parents": [topic2], "confirmed": True}),
], True)
pruning, short = w[0]["node"], w[1]["node"]
assert pruning["edges"] == [edge(topic, "in"), edge(topic2, "about")], pruning
assert short["edges"] == [edge(topic2, "about")], short
refuting = call(NEW, new_store, [("remember", {"title": "Refutation", "desc": "Fridays are wrong", "form": "claim", "edges": [edge(fact, "refutes")], "confirmed": True})], True)[0]["node"]
moved = call(NEW, new_store, [("update", {"id": pruning["id"], "edges": [edge(topic2, "moved")], "confirmed": True})], True)[0]["node"]
assert moved["edges"] == [edge(topic2, "moved")], moved
rep = call(NEW, new_store, [("supersede", {"id": claim, "title": "Monday watering", "desc": "Water on Mondays at six", "form": "claim", "edges": [edge(fact, "backs")], "confirmed": True})], True)[0]["node"]
assert rep["edges"] == [edge(fact, "backs")], rep
refused = call(NEW, new_store, [
    ("remember", {"title": "Inward", "desc": "x", "form": "fact", "edges": [{"to": topic, "dir": "in"}], "confirmed": True}),
    ("remember", {"title": "Long", "desc": "x", "form": "fact", "edges": [edge(topic, "twelve chars")], "confirmed": True}),
    ("remember", {"title": "Both", "desc": "x", "form": "fact", "parents": [topic], "edges": [edge(topic, "x")], "confirmed": True}),
], True, allow_errors=True)
assert all(r[0] == "error" for r in refused), refused
assert "must point out of it" in refused[0][1] and "1 to 10 characters" in refused[1][1] and "remember needs" in refused[2][1], refused
print("2b. new program wrote labelled edges (own label, refutes, backs, a moved edge), the parents short form, and refused an inward edge, a long label and parents plus edges")

# 3. The OLD program opens a COPY of what the NEW program wrote.
back = copy_store(new_store, S / "back-store")
seen = call(OLD, back, [("search", {"query": "orchard"}), ("inspect", {"id": pruning["id"]}), ("inspect", {"id": refuting["id"]}), ("inspect", {"id": rep["id"]}), ("inspect", {"id": short["id"]})], False)
assert {topic, fact} <= {n["id"] for n in seen[0]["nodes"]}, seen[0]
assert seen[1]["node"]["parents"] == [topic2], seen[1]
assert seen[2]["node"]["parents"] == [fact] and seen[3]["node"]["parents"] == [fact], seen
assert seen[4]["node"]["parents"] == [topic2], seen
back_hist = history(OLD, back)
assert len(back_hist) >= len(history(NEW, new_store)), "the old program lists the new program's revision records"
# The old program rewrites two nodes that carry labelled edges, and writes new nodes under them.
call(OLD, back, [
    ("update", {"id": pruning["id"], "desc": "Prune in February and March", "confirmed": True}),
    ("update", {"id": refuting["id"], "desc": "Fridays are wrong, the old program says", "confirmed": True}),
], False)
late = call(OLD, back, [("remember", {"title": "Late old write", "desc": "Written by the old program", "form": "claim", "parents": [fact], "confirmed": True})], False)[0]["node"]["id"]
check = call(NEW, copy_store(back, S / "final-store"), [("inspect", {"id": pruning["id"]}), ("inspect", {"id": refuting["id"]}), ("inspect", {"id": late}), ("inspect", {"id": rep["id"]}), ("inspect", {"id": short["id"]})], True)
assert check[0]["node"]["edges"] == [edge(topic2, "about")], ("targets survive, the label reverts to the default", check[0])
assert check[1]["node"]["edges"] == [edge(fact, "cites")], ("targets survive, the label reverts to the default", check[1])
assert check[2]["node"]["edges"] == [edge(fact, "cites")], check[2]
assert check[3]["node"]["edges"] == [edge(fact, "backs")], ("a node the old program did not rewrite keeps its label", check[3])
assert check[0]["node"]["desc"] == "Prune in February and March"
print("3. old program reads the labelled store (its parents are the edge targets), lists its history and rewrites nodes; the new program reads that: targets survive, a rewritten node's label reads back as the default, an untouched node keeps its label")

doctor = subprocess.run([str(NEW), "graph", "check"], capture_output=True, text=True, encoding="utf-8", timeout=60, env=env_for(S / "final-store"))
assert doctor.returncode == 0 and "no problems found" in doctor.stdout, (doctor.stdout, doctor.stderr)
print("4. memb graph check on the final store: no problems found")

print("PASS: the edges are compatible in both directions on a real old binary")
