"""How the cost of a write, a search and list_pockets grows with the size of one pocket.

Usage: python scripts/battle-scale.py <memb.exe> <empty scratch dir> [max_nodes=6000] [step=500]

One `memb mcp` process writes topics into a custom pocket in pipelined batches (embeddings off), and after every
`step` nodes it times the write batch and a few single calls. Prints a table. Companion of battle-test.py (its
--full run writes 20,000 nodes and only reports the total).
"""
import json
import os
import statistics
import subprocess
import sys
import threading
import time
from pathlib import Path

EXE = Path(sys.argv[1]).resolve()
ROOT = Path(sys.argv[2]).resolve()
MAXN = int(sys.argv[3]) if len(sys.argv) > 3 else 6000
STEP = int(sys.argv[4]) if len(sys.argv) > 4 else 500
ROOT.mkdir(parents=True, exist_ok=True)
assert not any(ROOT.iterdir()), "scratch dir must be empty"
assert ".memberberries" not in str(ROOT).lower()
ENV = {k: v for k, v in os.environ.items() if not k.startswith("MEMB_")}
ENV.update({"MEMB_DATA_DIR": str(ROOT), "MEMB_NO_FIRST_RUN": "1", "MEMB_NO_TASK_SETUP": "1", "MEMB_NO_TASK_START": "1",
            "MEMB_EMBED_DISABLE": "1", "MEMB_SCROLL_CAPTURE": "0", "MEMB_DAEMON_TASK_NAME": "MemberBerriesDaemon-test-battlescale"})
p = subprocess.Popen([str(EXE), "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=ENV, cwd=str(ROOT))
cv = threading.Condition()
resp = {}


def reader():
    for raw in iter(p.stdout.readline, b""):
        msg = json.loads(raw.decode("utf-8", "replace"))
        with cv:
            if msg.get("id") is not None:
                resp[msg["id"]] = msg
                cv.notify_all()


threading.Thread(target=reader, daemon=True).start()
n = 0


def send(method, params=None, notify=False):
    global n
    msg = {"jsonrpc": "2.0", "method": method}
    if params is not None:
        msg["params"] = params
    if not notify:
        n += 1
        msg["id"] = n
    p.stdin.write((json.dumps(msg) + "\n").encode())
    p.stdin.flush()
    return None if notify else n


def wait(mid, timeout=600):
    end = time.time() + timeout
    with cv:
        while mid not in resp:
            if time.time() > end:
                raise TimeoutError(mid)
            cv.wait(1)
        return resp.pop(mid)


def tool(name, args):
    msg = wait(send("tools/call", {"name": name, "arguments": args}))
    return bool(msg["result"].get("isError")), msg["result"]["content"][0]["text"]


wait(send("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "scale", "version": "1"}}))
send("notifications/initialized", notify=True)
err, text = tool("create_pocket", {"id": "bulk", "attach": ["topic"], "confirmed": True})
assert not err, text
rows = []
done = 0
while done < MAXN:
    t0 = time.time()
    ids = []
    for i in range(STEP):
        ids.append(send("tools/call", {"name": "remember", "arguments": {"pocket": "bulk", "form": "topic", "title": f"scale {done + i}",
                                                                           "desc": "x" * 80, "confirmed": True}}))
    bad = sum(bool(wait(m)["result"].get("isError")) for m in ids)
    batch_s = time.time() - t0
    done += STEP

    def timed(name, args, k=5):
        ms = []
        for _ in range(k):
            t = time.perf_counter()
            tool(name, args)
            ms.append((time.perf_counter() - t) * 1000)
        return statistics.median(ms)

    rows.append((done, STEP / batch_s, 1000 * batch_s / STEP, timed("search", {"pocket": "bulk", "query": "scale 17"}),
                 timed("list_pockets", {"id": "bulk"}), timed("inspect", {"pocket": "bulk", "id": 5}), bad))
    print(f"{done:>6} nodes: {rows[-1][1]:6.1f} writes/s ({rows[-1][2]:5.0f} ms each)  search {rows[-1][3]:5.0f} ms  list_pockets {rows[-1][4]:5.0f} ms  inspect {rows[-1][5]:4.0f} ms  refused {bad}", flush=True)
p.stdin.close()
p.wait(timeout=60)
print("\n| nodes | writes/s | ms per write | search ms | list_pockets ms | inspect ms | refused |\n|---|---|---|---|---|---|---|")
for r in rows:
    print(f"| {r[0]} | {r[1]:.1f} | {r[2]:.0f} | {r[3]:.0f} | {r[4]:.0f} | {r[5]:.0f} | {r[6]} |")
