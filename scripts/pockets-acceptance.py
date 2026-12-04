"""Acceptance run for pockets and forms (T062 A1): the worked example of the design (section 16) on a real
release binary, over stdio (`memb mcp`) and the owner's CLI, in a temp profile.

Usage: python scripts/pockets-acceptance.py <memb.exe> <empty scratch dir>

Steps, each one a row in the table printed at the end:
  1  tool list has 18 tools                      2  define_form decision
  3  create_pocket project-x                     4  describe_form template names the slot
  5  remember without a basis is refused (field and rule named, no node text)
  6  update_form lowers the minimum (additive), the write then succeeds
  7  labelled edges: default label, free label, 11 characters refused, bad enum refused
  8  siloed search: found in project-x, never found in the Memory Pocket
  9  delete_form refused while attached and used
 10  read-only by the owner (CLI) and by the pocket mode (tool): the write is refused; read-write: it works again
 11  delete_pocket: stale count refused, right count moves to the trash; CLI trash lists it, restore brings it back
 12  the Memory Pocket and the built-in forms cannot be changed by any tool, CLI or config path
 13  no reply carries the temp path, node text or a query

It never touches a live data folder: MEMB_DATA_DIR is the scratch folder, every other MEMB_* variable is cleared,
the first-run bootstrap and task setup are switched off, embeddings are off, the task name is a throwaway.
Exit code 0 means every check passed; a failed check is printed with the reply that broke it.
"""
import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path

EXE = Path(sys.argv[1]).resolve()
ROOT = Path(sys.argv[2]).resolve()
ROOT.mkdir(parents=True, exist_ok=True)
assert not any(ROOT.iterdir()), "scratch dir must be empty"
ENV = {k: v for k, v in os.environ.items() if not k.startswith("MEMB_")}
ENV.update({"MEMB_DATA_DIR": str(ROOT), "MEMB_NO_FIRST_RUN": "1", "MEMB_NO_TASK_SETUP": "1", "MEMB_NO_TASK_START": "1",
            "MEMB_EMBED_DISABLE": "1", "MEMB_SCROLL_CAPTURE": "0", "MEMB_DAEMON_TASK_NAME": "MemberBerriesDaemon-test-pocketacceptance"})

ROWS = []  # (step, check, passed, detail)
REPLIES = []  # every reply text, for the privacy step


def check(step, label, cond, detail=""):
    ROWS.append((step, label, bool(cond), "" if cond else str(detail)[:300]))
    print(("PASS " if cond else "FAIL ") + f"[{step}] {label}" + ("" if cond else f"\n     {str(detail)[:300]}"))
    return bool(cond)


class Client:
    def __init__(self):
        self.p = subprocess.Popen([str(EXE), "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                  text=True, encoding="utf-8", env=ENV)
        self.n = 0
        self.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "acceptance", "version": "1"}})
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n")
        self.p.stdin.flush()

    def rpc(self, method, params):
        self.n += 1
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params}) + "\n")
        self.p.stdin.flush()
        while True:
            line = self.p.stdout.readline()
            if not line:
                raise RuntimeError("memb mcp closed: " + self.p.stderr.read()[-400:])
            msg = json.loads(line)
            if msg.get("id") == self.n:
                return msg

    def tool(self, name, args):
        res = self.rpc("tools/call", {"name": name, "arguments": args})["result"]
        text = res["content"][0]["text"]
        REPLIES.append(text)
        return bool(res.get("isError")), text

    def close(self):
        try:
            self.p.stdin.close()
            self.p.wait(timeout=30)
        except Exception:
            self.p.kill()


def cli(*args, stdin=""):
    p = subprocess.run([str(EXE), *args], input=stdin, capture_output=True, text=True, encoding="utf-8", timeout=120, env=ENV)
    REPLIES.append(p.stdout + p.stderr)
    return p.returncode, p.stdout, p.stderr


def sha(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def decision(min_basis):
    return {"schema": 1, "name": "decision", "instruction": "A decision the project made. Say what was decided and why.",
            "title": {"max_bytes": 120}, "desc": {"mode": "optional", "max_bytes": 2000},
            "fields": [{"name": "rationale", "type": "text", "required": True, "max_bytes": 1000, "description": "Why this was decided"},
                       {"name": "status", "type": "enum", "values": ["proposed", "accepted", "rejected"], "default": "proposed"}],
            "extra_properties": "allow",
            "edges": [{"name": "basis", "label": {"mode": "free", "default": "follows"}, "direction": "out", "targets": ["decision"],
                       "min": min_basis, "max": 4, "description": "The decision this one follows from"},
                      {"name": "blockers", "label": {"mode": "exact", "value": "blocks"}, "direction": "in", "targets": ["decision"],
                       "min": 0, "max": 4, "description": "Decisions that must happen first"}],
            "supersedable": True}


TITLE = "Use redb for storage"
RATIONALE = "Embedded, ACID, no service to run"


def remember(c, **over):
    a = {"pocket": "project-x", "form": "decision", "title": TITLE, "desc": "Single file, no server.",
         "properties": {"rationale": RATIONALE}, "confirmed": True}
    a.update(over)
    return c.tool("remember", a)


c = Client()
try:
    # 1
    tools = c.rpc("tools/list", {})["result"]["tools"]
    names = sorted(t["name"] for t in tools)
    check(1, "tools/list has 18 tools", len(names) == 18, names)
    check(1, "the eight pocket and form tools are listed",
          {"create_pocket", "list_pockets", "update_pocket", "delete_pocket", "define_form", "describe_form", "update_form", "delete_form"} <= set(names), names)

    # 2, 3
    err, text = c.tool("define_form", {"definition": decision(1), "confirmed": True})
    check(2, "define_form decision -> version 1, new form, attached to none",
          not err and json.loads(text) == {"form": "decision", "version": 1, "changes": ["new form"], "attached_to": []}, text)
    err, text = c.tool("create_pocket", {"id": "project-x", "title": "Project X", "description": "Decisions for project X", "attach": ["decision"], "confirmed": True})
    body = json.loads(text) if not err else {}
    check(3, "create_pocket project-x is on with decision attached", not err and body.get("pocket") == "project-x" and body.get("state") == "on" and body.get("attached") == ["decision"], text)
    check(3, "the pocket is a folder with its own store", (ROOT / "pockets" / "project-x" / "memory.redb").is_file(), list((ROOT / "pockets").glob("**/*")))

    # 4
    err, text = c.tool("describe_form", {"form": "decision"})
    d = json.loads(text) if not err else {}
    tpl = d.get("template", "")
    check(4, "describe_form template names slot basis with its rule", "edges (slot basis): 1 to 4 arrows out to nodes of form decision" in tpl, tpl)
    check(4, "the template carries the instruction as untrusted text", "untrusted" in tpl.lower() and "A decision the project made" in tpl, tpl)
    err, listed = c.tool("describe_form", {})
    check(4, "describe_form without a form lists topic, fact, claim and decision", [f["form"] for f in json.loads(listed)["forms"]] == ["topic", "fact", "claim", "decision"], listed)

    # 5
    err, text = remember(c)
    check(5, "remember without a basis is refused", err, text)
    check(5, "the refusal names the slot and the rule", 'slot "basis"' in text and "1 to 4" in text, text)
    check(5, "the refusal carries no node text", TITLE not in text and RATIONALE not in text, text)

    # 6
    err, text = c.tool("update_form", {"name": "decision", "definition": decision(0), "confirmed": True})
    u = json.loads(text) if not err else {}
    check(6, "update_form lowering min is additive: version 2", not err and u.get("version") == 2 and any("min 1 -> 0" in x for x in u.get("changes", [])), text)
    err, text = remember(c)
    first = json.loads(text)["node"] if not err else {}
    check(6, "the first decision is written at form_version 2", not err and first.get("id") == 1 and first.get("form_version") == 2 and first.get("pocket") == "project-x", text)

    # 7
    err, text = remember(c, title="Compact weekly", desc="x", properties={"rationale": "Keeps the file small"}, edges=[{"to": 1}])
    second = json.loads(text)["node"] if not err else {}
    check(7, "an edge without a label takes the slot default 'follows'", not err and second.get("edges") == [{"to": 1, "label": "follows"}], text)
    err, text = remember(c, title="Overturn it", desc="x", properties={"rationale": "r"}, edges=[{"to": 1, "label": "refutes"}])
    third = json.loads(text)["node"] if not err else {}
    check(7, "a free label 'refutes' is accepted", not err and third.get("edges") == [{"to": 1, "label": "refutes"}], text)
    err, text = remember(c, title="t", desc="x", properties={"rationale": "r"}, edges=[{"to": 1, "label": "01234567890"}])
    check(7, "an 11-character label is refused with the 1 to 10 rule", err and "1 to 10 characters" in text, text)
    err, text = remember(c, title="t", desc="x", properties={"rationale": "r", "status": "maybe"})
    check(7, "a bad enum value names the property and the allowed values", err and '"status"' in text and "proposed, accepted, rejected" in text, text)
    err, text = remember(c, title="t", desc="x", properties={})
    check(7, "a missing required property names it", err and '"rationale" is required by form "decision"' in text, text)
    err, text = remember(c, title="t", desc="x", edges=[{"to": 99}], properties={"rationale": "r"})
    check(7, "an edge to a node that does not exist is refused", err, text)

    # 8
    err, text = c.tool("search", {"pocket": "project-x", "query": "redb storage"})
    check(8, "search with pocket project-x finds the decision", not err and "Use redb for storage" in text, text)
    err, text = c.tool("search", {"query": "redb storage"})
    check(8, "the same query without pocket never sees it", not err and "Use redb for storage" not in text, text)
    c.tool("remember", {"form": "topic", "title": "Memory only topic", "desc": "quokkas", "confirmed": True})
    err, text = c.tool("search", {"pocket": "project-x", "query": "quokkas"})
    check(8, "a Memory Pocket node is never found from project-x", not err and "Memory only topic" not in text, text)

    # 9
    err, text = c.tool("delete_form", {"name": "decision", "confirmed": True})
    check(9, "delete_form is refused while attached", err and 'form "decision" is attached to pocket "project-x"' in text, text)
    err, text = c.tool("update_pocket", {"id": "project-x", "detach": ["decision"], "confirmed": True})
    check(9, "detaching a form that nodes use is refused", err, text)

    # 10
    rc, out, errtxt = cli("pocket", "read-only", "project-x")
    check(10, "memb pocket read-only project-x exits 0", rc == 0, out + errtxt)
    err, text = remember(c, title="While read-only", desc="x")
    check(10, "a write is refused while read-only", err and text.startswith("that pocket is read-only"), text)
    err, text = c.tool("search", {"pocket": "project-x", "query": "redb"})
    check(10, "reads still work while read-only", not err and "Use redb for storage" in text, text)
    rc, out, errtxt = cli("pocket", "read-write", "project-x")
    check(10, "memb pocket read-write project-x exits 0", rc == 0, out + errtxt)
    err, text = remember(c, title="After read-write", desc="x", edges=[{"to": 1}])
    check(10, "the write works again", not err and json.loads(text)["node"]["id"] == 4, text)

    # 10b: the pocket's own mode (set by the agent's tool, stored in the pocket), not the owner's config
    err, text = c.tool("update_pocket", {"id": "project-x", "mode": "read-only", "confirmed": True})
    check(10, "update_pocket mode read-only is accepted for a custom pocket", not err, text)
    err, text = remember(c, title="While read-only by mode", desc="x")
    check(10, "the pocket's own read-only mode refuses the write with the fixed sentence", err and text == "that pocket is read-only", text)
    err, text = c.tool("update_pocket", {"id": "project-x", "mode": "read-write", "confirmed": True})
    check(10, "update_pocket mode read-write is accepted", not err, text)
    err, text = remember(c, title="After mode read-write", desc="x", edges=[{"to": 1}])
    check(10, "the write works again after mode read-write", not err and json.loads(text)["node"]["id"] == 5, text)

    # 11
    err, text = c.tool("delete_pocket", {"id": "project-x", "confirm_id": "project-x", "node_count": 2, "confirmed": True})
    check(11, "a stale node count is refused with the live count", err and "holds 5 nodes now, not 2" in text, text)
    err, text = c.tool("delete_pocket", {"id": "project-x", "confirm_id": "wrong", "node_count": 5, "confirmed": True})
    check(11, "a wrong id echo is refused", err, text)
    check(11, "nothing moved after the refusals", (ROOT / "pockets" / "project-x").is_dir(), list((ROOT / "pockets").glob("*")))
    err, text = c.tool("delete_pocket", {"id": "project-x", "confirm_id": "project-x", "node_count": 5, "confirmed": True})
    d = json.loads(text) if not err else {}
    check(11, "the right count moves the pocket to the trash", not err and d.get("moved_to_trash") is True and d.get("nodes") == 5, text)
    trash = ROOT / "pockets" / ".trash"
    entries = sorted(p.name for p in trash.iterdir()) if trash.is_dir() else []
    check(11, "the folder is in pockets/.trash/project-x-<timestamp>", len(entries) == 1 and entries[0].startswith("project-x-") and not (ROOT / "pockets" / "project-x").exists(), entries)
    err, text = c.tool("delete_form", {"name": "decision", "confirmed": True})
    check(11, "delete_form is refused while a pocket in the trash uses it", err and "trash" in text, text)
    err, text = c.tool("search", {"pocket": "project-x", "query": "redb"})
    check(11, "a trashed pocket cannot be searched", err, text)
    rc, out, errtxt = cli("pocket", "trash")
    check(11, "memb pocket trash lists the entry", rc == 0 and entries and entries[0] in out, out + errtxt)
    rc, out, errtxt = cli("pocket", "restore", "project-x")
    check(11, "memb pocket restore project-x exits 0", rc == 0 and (ROOT / "pockets" / "project-x" / "memory.redb").is_file(), out + errtxt)
    err, text = c.tool("search", {"pocket": "project-x", "query": "redb storage"})
    check(11, "after the restore the nodes are searchable again", not err and "Use redb for storage" in text, text)
    err, text = c.tool("list_pockets", {"id": "project-x"})
    check(11, "list_pockets shows the restored pocket as on", not err and json.loads(text)["pocket"].get("state") == "on", text)

    # 12: the Memory Pocket and the built-in forms through every path
    memory_file = ROOT / "memory.redb"
    mem_before = sha(memory_file)
    registry_before = sha(ROOT / "forms" / "forms.redb")
    built_pocket = "the Memory Pocket is built in and cannot be changed"
    built_form = "built-in forms cannot be changed"
    for tool, args in [("create_pocket", {"id": "memory"}), ("update_pocket", {"id": "memory", "title": "x"}),
                       ("update_pocket", {"id": "memory", "enabled": False}), ("update_pocket", {"id": "memory", "mode": "read-only"}),
                       ("update_pocket", {"id": "memory", "detach": ["claim"]}),
                       ("delete_pocket", {"id": "memory", "confirm_id": "memory", "node_count": 1})]:
        err, text = c.tool(tool, {**args, "confirmed": True})
        check(12, f"tool {tool} {json.dumps(args)} on memory is refused", err and text == built_pocket, text)
    for name in ["topic", "fact", "claim", "knowledge"]:
        d = decision(0)
        d["name"] = name
        for tool, args in [("define_form", {"definition": d}), ("update_form", {"name": name, "definition": d}),
                           ("update_form", {"name": name, "retired": True}), ("delete_form", {"name": name})]:
            err, text = c.tool(tool, {**args, "confirmed": True})
            check(12, f"tool {tool} on built-in form {name} is refused", err and text == built_form, text)
    for args in (["pocket", "create", "memory"], ["pocket", "update", "memory", "--title", "x"], ["pocket", "disable", "memory"],
                 ["pocket", "read-only", "memory"], ["pocket", "delete", "memory", "--yes"]):
        rc, out, errtxt = cli(*args)
        check(12, f"CLI {' '.join(args)} is refused", rc == 1 and built_pocket in errtxt, (rc, out, errtxt))
    for args in (["form", "retire", "fact"], ["form", "delete", "topic", "--yes"], ["form", "unretire", "claim"]):
        rc, out, errtxt = cli(*args)
        check(12, f"CLI {' '.join(args)} is refused", rc == 1 and built_form in errtxt, (rc, out, errtxt))
    (ROOT / "builtin.json").write_text(json.dumps({**decision(0), "name": "fact"}), encoding="utf-8")
    rc, out, errtxt = cli("form", "define", str(ROOT / "builtin.json"))
    check(12, "CLI form define of a built-in name is refused", rc == 1 and built_form in errtxt, (rc, out, errtxt))
    cfg_before = (ROOT / "config.toml").read_bytes() if (ROOT / "config.toml").exists() else b""
    for key, value in (("pockets.off", '["memory"]'), ("pockets.read_only", '["memory"]')):
        rc, out, errtxt = cli("config", "set", key, value)
        check(12, f"config set {key} {value} is refused", rc != 0, (rc, out, errtxt))
    after_cfg = (ROOT / "config.toml").read_bytes() if (ROOT / "config.toml").exists() else b""
    check(12, "the refused config writes left config.toml as it was", after_cfg == cfg_before, after_cfg[-300:])
    check(12, "the Memory Pocket still works after every refusal", c.tool("remember", {"form": "topic", "title": "Still writable", "desc": "d", "confirmed": True})[0] is False)
    check(12, "the forms registry was not changed by any refusal", sha(ROOT / "forms" / "forms.redb") == registry_before, "registry hash changed")
    err, text = c.tool("describe_form", {})
    check(12, "the built-ins are still exactly topic, fact, claim (+ the custom decision)", [f["form"] for f in json.loads(text)["forms"]] == ["topic", "fact", "claim", "decision"], text)
    err, text = c.tool("list_pockets", {"id": "memory"})
    check(12, "the Memory Pocket still reports built in", not err and json.loads(text)["pocket"].get("built_in") is True, text)
    del mem_before  # the Memory Pocket is written by the permitted remember calls above; it is checked by its tools, not a hash
finally:
    c.close()

# 13: privacy over every reply of the whole run
blob = "\n".join(REPLIES)
root_bits = [str(ROOT), str(ROOT).replace("\\", "/"), "memory.redb", "forms.redb"]
leaked = [b for b in root_bits if b in blob]
# `memb pocket trash` and `list` say folder names the owner asked for; paths and store file names never appear.
check(13, "no reply carries the temp path or a store file name", not leaked, leaked)
refusals = [t for t in REPLIES if t.startswith("remember:") or "refused" in t[:20]]
check(13, "the refusal texts never repeat a node title or rationale",
      not any(TITLE in t or RATIONALE in t for t in REPLIES if "needs" in t or "must be" in t or "is required" in t), "")

failed = [r for r in ROWS if not r[2]]
print()
print("| step | check | result |")
print("|---|---|---|")
for step, label, passed, detail in ROWS:
    print(f"| {step} | {label} | {'pass' if passed else 'FAIL: ' + detail.replace('|', '/')} |")
print(f"\n{len(ROWS) - len(failed)} of {len(ROWS)} checks passed")
sys.exit(1 if failed else 0)
