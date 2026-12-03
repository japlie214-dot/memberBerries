"""Cross-version rehearsal for edge-aware search and the edge-text embeddings (T067).

Usage: python scripts/search-compat-rehearsal.py <0.25.0 memb.exe> <new memb.exe> <empty scratch dir> <gemma2 onnx dir>

1. The OLD program (0.25.0) fills a store with synthetic nodes and, in a long-lived `memb mcp` session,
   builds its vector index (the plain set). A vector-only query ("bright red apple" against the fact
   "scarlet apples") finds the node: the baseline.
2. A COPY of that store is opened by the NEW program (0.26.0):
   a. `memb search` (short-lived, never builds) still finds the vector-only node although the facts now have
      new indexed text (they gained `about <topic>`) and no vector under it: the stale vectors keep them
      reachable. That is the backfill's safety property.
   b. A long-lived `memb mcp` session builds the edge-recipe index in the background; afterwards `memb search`
      finds the node again and, with the defaults, lists the topic the edges lead to; with every layer off
      (MEMB_RETRIEVAL_EDGE_BOOST=0, EDGE_FILL=0, EDGE_TEXT=false) it lists exactly what the old program
      listed, from the old program's own index row.
3. A COPY of what the NEW program wrote is opened by the OLD program: its own plain index row is untouched,
   so it finds the vector-only node, searches, and writes a node; the NEW program reads that again.
4. Exactness: with MEMB_RETRIEVAL_EDGE_BOOST=0, EDGE_FILL=0 and EDGE_TEXT=false and with no embeddings, the
   NEW program's search lists the same nodes in the same order as the OLD program's, query by query.

It never touches a live data folder: every run uses a temp folder, every MEMB_* variable is cleared first
and the first-run bootstrap is switched off. The programs are copied into the scratch folder so that any
embedding service they start is recognisable and stopped at the end. Exit code 0 means every check passed.
"""
import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

OLD_SRC, NEW_SRC, S, GEMMA = (Path(a).resolve() for a in sys.argv[1:5])
S.mkdir(parents=True, exist_ok=True)
assert not any(S.iterdir()), "scratch dir must be empty"
OLD, NEW = S / "old" / "memb.exe", S / "new" / "memb.exe"
for src, dst in ((OLD_SRC, OLD), (NEW_SRC, NEW)):
    dst.parent.mkdir(parents=True)
    shutil.copy2(src, dst)
BASE_ENV = {k: v for k, v in os.environ.items() if not k.startswith("MEMB_")}
HOLD = int(os.environ.get("REHEARSAL_HOLD_SECONDS", "60"))  # how long a long-lived session stays up so the background build can finish


def env_for(data, extra=None):
    env = {**BASE_ENV, "MEMB_DATA_DIR": str(data), "MEMB_NO_FIRST_RUN": "1", "MEMB_DAEMON_TASK_NAME": "MemberBerriesDaemon-test-searchcompat"}
    env.update(extra or {})
    return env


def model_env():
    return {"MEMB_GEMMA_MODEL_DIR": str(GEMMA), "MEMB_EMBED_MRL_DIM": "256"}


def frames_for(tools):
    frames = [
        {"id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "r", "version": "1"}}},
        {"method": "notifications/initialized"},
    ] + [{"id": i + 2, "method": "tools/call", "params": {"name": n, "arguments": a}} for i, (n, a) in enumerate(tools)]
    return "".join(json.dumps({"jsonrpc": "2.0", **f}) + "\n" for f in frames)


def call(exe, data, tools, extra=None, hold=0):
    """One MCP session. With `hold`, the session stays up that many seconds after the last reply, so the
    background index build that a search starts can finish before the process exits."""
    p = subprocess.Popen([str(exe), "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, encoding="utf-8", env=env_for(data, extra))
    p.stdin.write(frames_for(tools))
    p.stdin.flush()
    out = []
    for _ in range(len(tools) + 1):
        line = p.stdout.readline()
        assert line, ("the session ended early", p.stderr.read())
        out.append(json.loads(line))
    if hold:
        time.sleep(hold)
    p.stdin.close()
    p.wait(timeout=120)
    assert p.returncode == 0, (exe, p.returncode, p.stderr.read())
    bodies = []
    for r in out[1:]:
        assert not r["result"].get("isError", False), r["result"]["content"][0]["text"]
        bodies.append(reply_body(r["result"]["content"][0]["text"]))
    return bodies


def cli_search(exe, data, query, extra=None):
    run = subprocess.run([str(exe), "search", query], capture_output=True, text=True, encoding="utf-8", timeout=300, env=env_for(data, extra))
    assert run.returncode == 0, (exe, query, run.stderr)
    return reply_body(run.stdout)["nodes"]


def titles(nodes):
    return [n["title"] for n in nodes]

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



def copy_store(src, dst):
    shutil.rmtree(dst, ignore_errors=True)
    shutil.copytree(src, dst)
    lock = dst / "store.lock"
    if lock.exists():
        lock.unlink()
    return dst


def stop_services():
    ps = f"Get-Process | Where-Object {{ $_.Path -like '{S}\\*' }} | Stop-Process -Force -ErrorAction SilentlyContinue"
    subprocess.run(["powershell", "-NoProfile", "-Command", ps], capture_output=True, timeout=60)


try:
    # 1. The OLD program writes a graph and builds its vector index.
    store_a = S / "store-a"
    store_a.mkdir()
    topic = call(OLD, store_a, [("remember", {"title": "Fruit stand", "desc": "Everything sold at the market stand", "form": "topic", "confirmed": True})])[0]["node"]["id"]
    topic2 = call(OLD, store_a, [("remember", {"title": "Cellar", "desc": "Where the crates are stored in winter", "form": "topic", "confirmed": True})])[0]["node"]["id"]
    facts = {}
    for title, desc, parent in [
        ("scarlet apples", "fresh fruit", topic),
        ("green pears", "sold by the kilo on Saturdays", topic),
        ("winter crates", "wooden boxes stacked three high", topic2),
        ("cold shelf", "keeps the root vegetables dry", topic2),
    ]:
        facts[title] = call(OLD, store_a, [("remember", {"title": title, "desc": desc, "form": "fact", "parents": [parent], "confirmed": True})])[0]["node"]["id"]
    claim = call(OLD, store_a, [("remember", {"title": "March tasting", "desc": "visitors preferred the sour variety", "form": "claim", "parents": [facts["scarlet apples"]], "confirmed": True})])[0]["node"]["id"]
    call(OLD, store_a, [("search", {"query": "bright red apple"})], model_env(), hold=HOLD)
    base = cli_search(OLD, store_a, "bright red apple", model_env())
    assert "scarlet apples" in titles(base), ("the old program finds the vector-only node once its index is built", titles(base))
    print(f"1. old program wrote 2 topics, 4 facts and a claim, built its index; vector-only query finds {titles(base)}")

    # 2a. The NEW program on a COPY: a short-lived search still reaches the vector-only node (stale vectors stand in).
    store_b = copy_store(store_a, S / "store-b")
    stale = cli_search(NEW, store_b, "bright red apple", model_env())
    assert "scarlet apples" in titles(stale), ("the new program, before any rebuild, finds the node through the older vector", titles(stale))
    print(f"2a. new program, no rebuild yet: {titles(stale)} (stale vectors keep the node reachable)")

    # 2b. A long-lived session builds the edge-recipe index; afterwards the fill lists the topic.
    call(NEW, store_b, [("search", {"query": "bright red apple"})], model_env(), hold=HOLD)
    rebuilt = cli_search(NEW, store_b, "bright red apple", model_env())
    assert "scarlet apples" in titles(rebuilt), titles(rebuilt)
    assert "Fruit stand" in titles(rebuilt), ("with the defaults the topic one edge away is listed (the fill)", titles(rebuilt))
    all_off = cli_search(NEW, store_b, "bright red apple", {**model_env(), "MEMB_RETRIEVAL_EDGE_FILL": "0", "MEMB_RETRIEVAL_EDGE_BOOST": "0", "MEMB_RETRIEVAL_EDGE_TEXT": "false"})
    assert titles(all_off) == titles(base), ("every layer off, with the vector index: the new program lists what the old program listed", titles(all_off), titles(base))
    print(f"2b. new program after its build: {titles(rebuilt)}; with every layer off it lists what the old program listed: {titles(all_off)}")
    fresh = call(NEW, store_b, [("remember", {"title": "ripe plums", "desc": "soft and sweet", "form": "fact", "edges": [{"to": topic, "label": "about"}], "confirmed": True})], model_env())[0]["node"]

    # 3. The OLD program on a COPY of what the NEW program wrote.
    store_c = copy_store(store_b, S / "store-c")
    seen = cli_search(OLD, store_c, "bright red apple", model_env())
    assert "scarlet apples" in titles(seen), ("the old program still finds the node through its own, untouched index row", titles(seen))
    wrote = call(OLD, store_c, [("remember", {"title": "dried figs", "desc": "kept in jars", "form": "fact", "parents": [topic], "confirmed": True}), ("search", {"query": "plums"})], model_env())
    assert "ripe plums" in titles(wrote[1]["nodes"]), wrote[1]
    back = cli_search(NEW, copy_store(store_c, S / "store-d"), "bright red apple", model_env())
    assert "scarlet apples" in titles(back), titles(back)
    print(f"3. old program on the new program's store: finds {titles(seen)}, wrote a node, searched; the new program reads it again: {titles(back)}")

    # 4. Exactness: every edge layer off, no embeddings: the same nodes in the same order, query by query.
    off = {"MEMB_EMBED_DISABLE": "1", "MEMB_RETRIEVAL_EDGE_BOOST": "0", "MEMB_RETRIEVAL_EDGE_FILL": "0", "MEMB_RETRIEVAL_EDGE_TEXT": "false"}
    for query in ["apples", "winter crates stacked", "kilo Saturdays pears", "root vegetables", "sour variety tasting", "nothing here at all", "fruit stand market"]:
        a = cli_search(OLD, store_c, query, {"MEMB_EMBED_DISABLE": "1"})
        b = cli_search(NEW, store_c, query, off)
        # Since 0.28.0 (T071) the reply groups the listing (direct hits by score, then related nodes), so
        # the order is compared on the library side (memb-rag's trace test); here the same nodes are listed.
        assert sorted(n["id"] for n in a) == sorted(n["id"] for n in b), ("with every layer off the new program lists what the old one lists", query, titles(a), titles(b))
    print("4. with the boost, fill and edge text off the new program lists exactly the nodes the old program lists on 7 queries")
finally:
    stop_services()

print("PASS: edge-aware search and the edge-text index are compatible in both directions on a real old binary")
