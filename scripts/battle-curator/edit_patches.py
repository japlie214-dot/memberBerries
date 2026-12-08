#!/usr/bin/env python3
"""Raw UPDATE / RETRACT / CLAIM_SUPERSEDE patches per run (applied or withdrawn), with the session that sourced them.
Usage: edit_patches.py <memb.exe> <profile root> <judge-report.json>"""
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from common import Profile  # noqa: E402

exe, root, report = sys.argv[1], Path(sys.argv[2]).resolve(), Path(sys.argv[3])
P = Profile(exe, root, embed=True)
r = json.loads(report.read_text(encoding="utf-8"))
for p in r["proposals"]:
    if p["action"] in ("UPDATE", "RETRACT", "CLAIM_SUPERSEDE"):
        _, out, _, _ = P.cli("proposals", "show", str(p["id"]))
        a = json.loads(out).get("action", {})
        patch = a.get("patch", {})
        print(p["id"], p["status"], ",".join(p["sources"]), "node", a.get("id"),
              "desc=" + str(patch.get("desc", ""))[:110] if patch else "RETRACT",
              "props=" + json.dumps(patch.get("properties", {}), ensure_ascii=False)[:120] if patch else "")
