"""Cross-version rehearsal for pockets and custom forms (T062 P7).

Usage: python scripts/pocket-compat-rehearsal.py <new memb.exe> <empty scratch dir> <older memb.exe> [<older memb.exe> ...]

Each older program may be any build from 0.21.0 up (the matrix is 0.21.0, 0.22.0, 0.23.0, 0.29.0). For each one:

1. The NEW program fills a fresh data folder: a topic, a fact and a claim in the Memory Pocket, a custom form
   `decision`, a pocket `project-x` with a node of that form, and a second pocket that is deleted (trash).
2. The OLD program, on a COPY of that folder, reads the Memory Pocket nodes (search and inspect find the same
   titles) and writes a claim; the NEW program then reads the old program's claim.
3. The OLD program, on a COPY with a `[pockets]` table added to config.toml, refuses the config (0.29.0 and older
   use `deny_unknown_fields`: this is why the generated config keeps `[pockets]` commented out); the same copy
   with the table removed is read again, and the store file is byte-identical after the refusal.
4. The OLD program pointed at the custom pocket's own folder cannot read the node of a custom form: it answers an
   error (the server keeps answering), the reply does not echo the node, and the node is
   unchanged afterwards (read back by the new program). That is the documented limit: custom-form nodes are for pockets-aware programs.

It never touches a live data folder: every run uses a temp folder, every MEMB_* variable is cleared first, the
first-run bootstrap and task setup are switched off, embeddings are off, and the task name is a throwaway.
Exit code 0 means every check passed. A matrix row per older program is printed at the end.
"""
import hashlib
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

NEW = Path(sys.argv[1]).resolve()
S = Path(sys.argv[2]).resolve()
OLDS = [Path(a).resolve() for a in sys.argv[3:]]
S.mkdir(parents=True, exist_ok=True)
assert not any(S.iterdir()), "scratch dir must be empty"
assert OLDS, "name at least one older memb.exe"
BASE_ENV = {k: v for k, v in os.environ.items() if not k.startswith("MEMB_")}


def env_for(data):
    return {**BASE_ENV, "MEMB_DATA_DIR": str(data), "MEMB_NO_FIRST_RUN": "1", "MEMB_NO_TASK_SETUP": "1", "MEMB_NO_TASK_START": "1",
            "MEMB_EMBED_DISABLE": "1", "MEMB_SCROLL_CAPTURE": "0", "MEMB_DAEMON_TASK_NAME": "MemberBerriesDaemon-test-pocketcompat"}


def version(exe):
    out = subprocess.run([str(exe), "--version"], capture_output=True, text=True, encoding="utf-8", timeout=30, env=env_for(S)).stdout.strip()
    return out.split()[-1]


def frames(tools):
    msgs = [{"id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "r", "version": "1"}}},
            {"method": "notifications/initialized"}] + \
           [{"id": i + 2, "method": "tools/call", "params": {"name": n, "arguments": a}} for i, (n, a) in enumerate(tools)]
    return "".join(json.dumps({"jsonrpc": "2.0", **m}) + "\n" for m in msgs)


def session(exe, data, tools):
    """One `memb mcp` session. Returns (returncode, [(is_error, text)], stderr). A server that cannot start
    (refused config) gives no replies."""
    p = subprocess.run([str(exe), "mcp"], input=frames(tools), capture_output=True, text=True, encoding="utf-8", timeout=120, env=env_for(data))
    replies = []
    for line in p.stdout.splitlines():
        try:
            r = json.loads(line)
        except ValueError:
            continue
        if r.get("id", 0) >= 2:
            res = r["result"]
            replies.append((bool(res.get("isError")), res["content"][0]["text"]))
    return p.returncode, replies, p.stderr


def ok(exe, data, tools):
    _, replies, err = session(exe, data, tools)
    assert len(replies) == len(tools), ("session gave", len(replies), "replies for", len(tools), err[-400:])
    for (is_err, text), (name, _) in zip(replies, tools):
        assert not is_err, (exe.name, name, text)
    return [t for _, t in replies]


def sha(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def node_id(text):
    body = json.loads(text)
    return (body.get("node") or body["note"])["id"]  # programs before 0.24.0 say "note"


def memory_file(data):
    return Path(data) / "memory.redb"


def build_base(root):
    root.mkdir(parents=True)
    t = ok(NEW, root, [("remember", {"title": "Quokka habitat", "desc": "islands off western australia", "form": "topic", "confirmed": True})])
    topic = node_id(t[0])
    f = ok(NEW, root, [("remember", {"title": "Quokkas live on Rottnest", "desc": "a large population", "form": "fact", "edges": [{"to": topic}], "confirmed": True})])
    fact = node_id(f[0])
    c = ok(NEW, root, [("remember", {"title": "Rottnest has no foxes", "desc": "so the colony thrives", "form": "claim", "edges": [{"to": fact}], "confirmed": True})])
    claim = node_id(c[0])
    ok(NEW, root, [
        ("define_form", {"definition": {"schema": 1, "name": "decision", "desc": {"mode": "optional", "max_bytes": 500},
                                        "fields": [{"name": "rationale", "type": "text", "required": True, "max_bytes": 500}], "edges": []}, "confirmed": True}),
        ("create_pocket", {"id": "project-x", "attach": ["decision"], "confirmed": True}),
        ("remember", {"pocket": "project-x", "form": "decision", "title": "Use redb", "desc": "d", "properties": {"rationale": "embedded"}, "confirmed": True}),
        ("create_pocket", {"id": "scratch", "confirmed": True}),
        ("delete_pocket", {"id": "scratch", "confirm_id": "scratch", "node_count": 0, "confirmed": True}),
    ])
    assert (root / "pockets" / "project-x").is_dir() and any((root / "pockets" / ".trash").iterdir())
    return topic, fact, claim


def old_args(ver, title, desc, form, parent):
    minor = int(ver.split(".")[1])
    args = {"title": title, "desc": desc, "parents": [parent], "confirmed": True}
    args["kind" if minor < 23 else "form"] = form
    return args


base = S / "base"
topic, fact, claim = build_base(base)
rows = []
for old in OLDS:
    ver = version(old)
    tag = ver.replace(".", "_")
    print(f"== older program {ver}")

    # 2. the older program reads the Memory Pocket and writes to it
    copy = S / f"memory-{tag}"
    shutil.copytree(base, copy)
    found = ok(old, copy, [("search", {"query": "quokkas rottnest"}), ("inspect", {"id": fact}), ("inspect", {"id": claim})])
    assert "Quokkas live on Rottnest" in found[0], found[0]
    assert "Quokkas live on Rottnest" in found[1] and "Rottnest has no foxes" in found[2], found[1:]
    wrote = ok(old, copy, [("remember", old_args(ver, "Rottnest has no cats", "feral cats were removed", "claim", fact))])
    old_claim = node_id(wrote[0])
    back = ok(NEW, copy, [("inspect", {"id": old_claim})])
    assert "Rottnest has no cats" in back[0], back[0]
    reads = "reads and writes the Memory Pocket"

    # 3. the older program and a [pockets] table in config.toml
    cfg = S / f"config-{tag}"
    shutil.copytree(base, cfg)
    before = sha(memory_file(cfg))
    toml = cfg / "config.toml"
    toml.write_text("[pockets]\nenabled = true\n", encoding="utf-8")
    rc, replies, err = session(old, cfg, [("search", {"query": "quokkas"})])
    refused = rc != 0 or not replies or replies[0][0] or "Quokka" not in replies[0][1]
    assert sha(memory_file(cfg)) == before, "the store changed under a refused config"
    shown = subprocess.run([str(old), "config", "list"], capture_output=True, text=True, encoding="utf-8", timeout=60, env=env_for(cfg))
    cfg_refused = shown.returncode != 0 or "pockets" in (shown.stderr + shown.stdout).lower()
    toml.write_text("# [pockets]\n# enabled = true\n", encoding="utf-8")
    again = ok(old, cfg, [("search", {"query": "quokkas rottnest"})])
    assert "Quokkas live on Rottnest" in again[0], again[0]
    config_row = "refuses `[pockets]`" if refused else "ignores `[pockets]`"
    print(f"   config with [pockets]: older program {'refused it' if refused else 'did not refuse it'} (config list: {'refused' if cfg_refused else 'ok'}); commented out: read again")

    # 3b. positive controls: the config the NEW program writes (`memb setup config`) and the shipped example. Both carry active keys
    #     that older programs refuse (`storage.max_nodes` since 0.24.0; `retrieval.edge_boost`, `edge_fill`, `edge_text`
    #     since 0.26.0); that is not a pocket matter, so it is reported and the controls strip those lines.
    #     A table the older program knows is accepted (the refusal above is about [pockets], nothing else).
    gen = S / f"genconfig-{tag}"
    gen.mkdir()
    made = subprocess.run([str(NEW), "setup", "config"], capture_output=True, text=True, encoding="utf-8", timeout=60, env=env_for(gen))
    assert made.returncode == 0 and (gen / "config.toml").is_file(), (made.stdout, made.stderr)
    edge_keys = ("edge_boost", "edge_fill", "edge_text", "max_nodes")
    minor = int(ver.split(".")[1])
    findings = []
    for label, text in (("generated", (gen / "config.toml").read_text(encoding="utf-8")),
                        ("example", (Path(__file__).resolve().parents[1] / "config.example.toml").read_text(encoding="utf-8")),
                        ("known table", "[retrieval]\ntop_k = 5\n")):
        stripped = "".join(l for l in text.splitlines(True) if not l.lstrip().startswith(edge_keys))
        for variant, body in (("whole", text), ("without edge_*", stripped)):
            ctl = S / f"ctl-{tag}-{label.replace(' ', '')}-{variant.split()[0]}"
            ctl.mkdir()
            (ctl / "config.toml").write_text(body, encoding="utf-8")
            listed = subprocess.run([str(old), "config", "list"], capture_output=True, text=True, encoding="utf-8", timeout=60, env=env_for(ctl))
            if variant == "whole" and label != "known table":
                if minor >= 26:
                    assert listed.returncode == 0, (label, listed.stderr[-300:])
                else:
                    assert listed.returncode != 0 and "unknown field" in listed.stderr, (label, listed.stdout[-200:], listed.stderr[-300:])
                    findings.append(f"{label} config refused: unknown field (renamed or added keys since 0.24.0 and 0.26.0, not a pocket matter)")
            else:
                assert listed.returncode == 0, (label, variant, listed.stdout[-300:], listed.stderr[-300:])
    print("   config written by the new program, the shipped example and a known table: read by the older program" + (" (whole files refused before 0.26.0: unknown keys max_nodes / edge_*)" if minor < 26 else ""))

    # 4. the older program on the custom pocket's folder (inside a copy of the whole data folder)
    full = S / f"pocket-{tag}"
    shutil.copytree(base, full)
    pocket_dir = full / "pockets" / "project-x"
    expected = ok(NEW, base, [("inspect", {"pocket": "project-x", "id": 1})])[0]
    rc, replies, err = session(old, pocket_dir, [("inspect", {"id": 1}), ("search", {"query": "redb"}), ("inspect", {"id": 1})])
    assert len(replies) == 3, ("the server stopped answering", rc, err[-300:])
    assert all(is_err for is_err, _ in replies), replies
    assert all("Use redb" not in text and "rationale" not in text for _, text in replies), "a refusal echoed the node"
    # the bytes of the file may change (an older program opens its own tables), the node must not
    after = ok(NEW, full, [("inspect", {"pocket": "project-x", "id": 1})])[0]
    assert after == expected, ("the custom-form node changed under the older program", expected, after)
    print("   custom-form node: refused by the older program, no echo, node unchanged (read back by the new program)")
    rows.append((ver, reads, config_row, "reads it" if minor >= 26 else "refuses it (keys added since: max_nodes 0.24.0, edge_* 0.26.0)", "refuses (error reply, no echo, node unchanged)"))

print()
print("| older program | Memory Pocket nodes written by the new program | config.toml with `[pockets]` | config.toml the new program writes | node of a custom form (pocket folder opened as a data folder) |")
print("|---|---|---|---|---|")
for r in rows:
    print("| " + " | ".join(r) + " |")
print("PASS")
