import json, subprocess, sys, os, tempfile, random
exe, data = sys.argv[1], sys.argv[2]
env = dict(os.environ, MEMB_DATA_DIR=data, MEMB_EMBED_DISABLE="1", MEMB_NO_MEMORY="1")
env.pop("MEMB_INTERNAL", None)
p = subprocess.Popen([exe, "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=env, text=True, bufsize=1, encoding="utf-8")
n = 0
def call(method, params=None):
    global n
    n += 1
    p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": n, "method": method, "params": params or {}}) + "\n")
    p.stdin.flush()
    while True:
        line = p.stdout.readline()
        if not line:
            raise SystemExit("server closed")
        m = json.loads(line)
        if m.get("id") == n:
            return m
def tool(name, args):
    r = call("tools/call", {"name": name, "arguments": args})
    res = r.get("result", {})
    txt = res.get("content", [{}])[0].get("text", "")
    return res.get("isError", False), txt
call("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "probe", "version": "1"}})
p.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n"); p.stdin.flush()
random.seed(7)
subjects = ["billing", "invoices", "releases", "alerts", "onboarding", "backups", "vendors", "contracts", "audits", "pricing"]
adjs = ["quarterly", "regional", "legacy", "primary", "overnight", "manual", "automated", "shared", "private", "staged"]
nodes = []  # (id, title, key)
# 10 topics then 290 facts, so ids 201..300 are all facts written 'later'
for i, s in enumerate(subjects):
    err, txt = tool("remember", {"title": f"Topic {s}", "desc": f"Everything about {s}", "form": "topic", "confirmed": True})
    nid = (json.loads(txt).get("node_id") or json.loads(txt).get("id") or json.loads(txt).get("node",{}).get("id")) if not err else None
    nodes.append((nid, f"Topic {s}", s, None))
topic_ids = [x[0] for x in nodes]
words = ["zorblax", "quillon", "frendel", "mopsik", "tarnova", "velquin", "drobax", "sennik", "pavlu", "orrimet"]
for k in range(290):
    key = f"{random.choice(words)}{k}"
    s = subjects[k % 10]
    title = f"{random.choice(adjs)} {s} rule {key}"
    desc = f"The {key} rule covers how the team handles {s} on a {random.choice(adjs)} basis."
    err, txt = tool("remember", {"title": title, "desc": desc, "form": "fact", "edges": [{"to": topic_ids[k % 10], "label": "about"}], "confirmed": True})
    if err:
        print("remember failed", txt[:200]); break
    nodes.append(((json.loads(txt).get("node_id") or json.loads(txt).get("id") or json.loads(txt).get("node",{}).get("id")), title, key, topic_ids[k % 10]))
ids = [x[0] for x in nodes]
print("created", len(nodes), "nodes, id range", min(ids), max(ids))
def reach(sample, style):
    hit = 0
    for nid, title, key, _ in sample:
        q = key if style == "token" else " ".join(title.split()[:3])  # token: the rare word; phrase: first three title words (shared by many nodes)
        err, txt = tool("search", {"query": q})
        direct = txt.split("RELATED")[0]
        hit += f"#{nid} " in direct
    return hit
newest = [x for x in nodes if x[0] > 200][:100]
oldest = [x for x in nodes if x[0] <= 200 and x[3] is not None][:100]
for style in ("token", "phrase"):
    print(style, "query: newest 100 (ids 201-300) found in DIRECT results:", reach(newest, style), "of", len(newest), "| oldest 100 (ids <= 200):", reach(oldest, style), "of", len(oldest))
print("listed in the curator catalog today: ids 1..200 only (MAX_NODE_LINES = 200)")
p.stdin.close(); p.wait(timeout=10)
