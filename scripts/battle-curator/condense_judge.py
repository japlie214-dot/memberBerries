#!/usr/bin/env python3
"""Condensed per-session view for scoring: label, final ledger actions (status, action, title, parents, target), defer count
and reasons. Usage: condense_judge.py <judge-report.json>."""
import json
import sys
from collections import Counter
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import world_judge as J  # noqa: E402

r = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
g = {int(k): v for k, v in r["graph"].items()}


def tn(i):
    return g.get(i, {}).get("title", f"#{i}") if isinstance(i, int) else str(i)


by, dfr = {}, {}
for p in r["proposals"]:
    for s in p["sources"]:
        by.setdefault(s, []).append(p)
for d in r["defers"]:
    for c in d["chunks"] or []:
        dfr.setdefault(c.replace("chk_cc_", "").replace("_0000", ""), []).append(d["reason"])
for jid, wk, cat, text, expect, extra in J.J:
    acts = []
    for p in by.get(jid, []):
        par = p["parents"] if isinstance(p["parents"], list) else ([] if p["parents"] is None else [p["parents"]])
        tgt = f" target={tn(p['target'])}#{p['target']}" if p["action"] in ("UPDATE", "RETRACT", "CLAIM_SUPERSEDE") else ""
        acts.append(f"{p['status']}:{p['action']} {p['title'] or ''!r} parents={[tn(x) for x in par]}{tgt}")
    reasons = Counter(dfr.get(jid, []))
    print(f"{jid} {cat} exp={expect} {json.dumps(extra, ensure_ascii=False)}")
    for a in acts:
        print("   ", a)
    if reasons:
        print("    defers:", dict(reasons))
    if not acts and not reasons:
        print("     NOTHING")
