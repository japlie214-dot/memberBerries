#!/usr/bin/env python3
"""Findability for the C11 sessions: run `memb search <value>` on a profile and report the rank of the expected node.
Usage: findability.py <memb.exe> <data dir>. Expected node titles come from the run's report (matched by the session's
proposal title); a node counts as found when its title appears in the listed hits, with the rank among listed nodes.
"""
import json
import os
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import world_judge as J  # noqa: E402

exe, data = sys.argv[1], sys.argv[2]
report = Path(sys.argv[3]) if len(sys.argv) > 3 else Path(data).parent.parent / "judge-report.json"
rep = json.loads(report.read_text(encoding="utf-8"))
env = {k: v for k, v in os.environ.items() if not k.startswith("MEMB_")}
env.update({"MEMB_DATA_DIR": data, "MEMB_NO_FIRST_RUN": "1", "MEMB_NO_TASK_SETUP": "1", "MEMB_NO_TASK_START": "1",
            "MEMB_DAEMON_TASK_NAME": "MemberBerriesDaemon-test-battle-curator", "MEMB_SCROLL_CAPTURE": "1",
            "MEMB_GEMMA_MODEL_DIR": os.path.expandvars(r"%LOCALAPPDATA%\memberBerries\models\embeddinggemma-2"),
            "MEMB_EMBED_MRL_DIM": "256"})
for jid, _, cat, text, expect, extra in J.J:
    if cat != "C11":
        continue
    expected = [p["title"] for p in rep["proposals"] if jid in p["sources"] and p["status"] == "applied"]
    p = subprocess.run([exe, "search", extra["query"]], capture_output=True, env=env, cwd=str(Path(data).parent))
    txt = p.stdout.decode("utf-8", "replace")
    partial = "PARTIAL" in txt
    lines = [l for l in txt.splitlines() if l.startswith("#")]
    rank = None
    for title in expected:
        for i, l in enumerate(lines):
            if title and title in l:
                rank = i + 1
                break
        if rank:
            break
    print(f"{jid} query={extra['query']!r} expected={expected or 'none (no node)'} rank={rank if rank else 'NOT LISTED'} "
          f"listed={len(lines)} partial_notice={partial}")
