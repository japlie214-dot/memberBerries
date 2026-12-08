#!/usr/bin/env python3
"""Dump, per judgement session, the curator's final ledger outcome and defers, next to its label.
Usage: dump_judge.py <judge-report.json>. Same output format for every run so runs can be compared line by line.
Final outcome = proposals with status applied or withdrawn (rejected = withdrawn by the curator), plus defers naming the chunk.
"""
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import world_judge as J  # noqa: E402

r = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
g = {int(k): v for k, v in r["graph"].items()}


def tname(i):
    if isinstance(i, int):
        return g.get(i, {}).get("title", f"#{i}")
    return str(i)


by = {}
for p in r["proposals"]:
    for s in p["sources"]:
        by.setdefault(s, []).append(p)
defers = {}
for d in r["defers"]:
    for c in d["chunks"] or []:
        defers.setdefault(c.replace("chk_cc_", "").replace("_0000", ""), []).append(d)

for jid, wk, cat, text, expect, extra in J.J:
    print(f"{jid} w{wk} {cat} exp={expect} {json.dumps(extra, ensure_ascii=False)}")
    for p in by.get(jid, []):
        par = p["parents"] if isinstance(p["parents"], list) else ([] if p["parents"] is None else [p["parents"]])
        props = json.dumps(p["properties"], ensure_ascii=False)[:90] if p["properties"] else ""
        print(f"   {p['status']:9} {p['action']} title={p['title']!r} parents={[tname(x) for x in par]} "
              f"target={p['target'] if p['action'] in ('UPDATE','RETRACT','CLAIM_SUPERSEDE') else '-'} props={props}")
    for d in defers.get(jid, []):
        print(f"   DEFER {d['reason']}: {(d['remark'] or '')[:100]}")
    if not by.get(jid) and not defers.get(jid):
        print("   NOTHING")
