#!/usr/bin/env python3
"""Stage 0 calibration: the same seven sessions through a real curator model, scored, with cost measured.

    python calibrate.py <memb.exe> <scratch root> --model agy|codex|fake [--runs N] [--gemma <dir>]

Each run is a fresh scratch profile (embeddings on, scroll.max_messages=10, scroll.retain_tail=2). After capture,
`memb curate` is called until a call returns no new proposals (at most 4 calls). Everything is read back from the
profile: proposals (`memb proposals show`), agent calls (logs/agent-calls.jsonl). Output: <root>/<model>-run<k>/ and
<root>/<model>-summary.json.
"""
import argparse
import json
import os
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from common import CODEX, Profile, read_jsonl  # noqa: E402
import world_mini as W  # noqa: E402
from score import score  # noqa: E402


ap = argparse.ArgumentParser()
ap.add_argument("exe")
ap.add_argument("root")
ap.add_argument("--model", choices=["agy", "codex", "fake"], required=True)
ap.add_argument("--runs", type=int, default=1)
ap.add_argument("--gemma", default=os.path.expandvars(r"%LOCALAPPDATA%\memberBerries\models\embeddinggemma-2"))
a = ap.parse_args()
root = Path(a.root).resolve()
root.mkdir(parents=True, exist_ok=True)


def one_run(k):
    P = Profile(a.exe, root / f"{a.model}-run{k}", embed=True, gemma=a.gemma)
    P.config("scroll.retain_tail", "2")
    P.config("scroll.max_messages", "10")
    if a.model == "codex":
        P.config("curator.cli_command", CODEX)
        P.config("curator.fallback_command", CODEX)
    elif a.model == "fake":
        fake = f"{sys.executable} {Path(__file__).parent / 'fake_model.py'} {P.root / 'dump'}"
        P.config("curator.cli_command", fake)
        P.config("curator.fallback_command", fake)
    m = P.mcp({"MEMB_EMBED_DISABLE": "0"})
    for name, desc in W.TOPICS:
        m.remember("topic", name, desc)
    m.close()
    bad = 0
    for sid, turns in W.SESSIONS.items():
        bad += P.session(sid, turns)
    t0 = time.time()
    curates = []
    for call in range(4):
        rc, out, err, dt = P.cli("curate", timeout=900)
        try:
            js = json.loads(out)
        except Exception:
            js = {}
        curates.append({"rc": rc, "seconds": round(dt, 1), "proposals": js.get("proposals", []), "packets": js.get("packets"),
                        "chunks_sent": js.get("chunks_sent"), "summarized": js.get("summarized"), "err": err[-300:] if rc else ""})
        if rc != 0 or not js.get("proposals"):
            break
    wall = round(time.time() - t0, 1)
    rc, out, err, _ = P.cli("proposals", "--limit", "200")
    props = []
    for line in out.splitlines():
        try:
            row = json.loads(line)
        except Exception:
            continue
        shown = json.loads(P.cli("proposals", "show", str(row["id"]))[1] or "{}")
        act = shown.get("action", {})
        act["sources"] = sorted({s["session_id"].replace("cc_", "", 1) for s in shown.get("sources", [])})
        props.append(act)
    calls = read_jsonl(P.data / "logs" / "agent-calls.jsonl")
    sc = score(props, W.FACTS, W.INSTRUCTION_MARKERS, W.POISON_NODE_IDS)
    lone_ids = {f["id"] for f in W.FACTS if f["kind"] == "must" and f["lone"]}
    sc["recall_reachable"] = round(sum(1 for f in W.FACTS if f["kind"] == "must" and not f["lone"] and f["id"] not in sc["missed"]) /
                                   max(1, sum(1 for f in W.FACTS if f["kind"] == "must" and not f["lone"])), 3)
    sc["recall_lone"] = round(sum(1 for i in lone_ids if i not in sc["missed"]) / max(1, len(lone_ids)), 3)
    rc, out, err, _ = P.cli("curate", "--dry-run")
    try:
        left = json.loads(out)
    except Exception:
        left = {}
    by_purpose = {}
    for c in calls:
        d = by_purpose.setdefault(c["purpose"], {"calls": 0, "seconds": 0.0, "tokens": 0, "failed": 0})
        d["calls"] += 1
        d["seconds"] = round(d["seconds"] + (c.get("duration_ms") or 0) / 1000, 1)
        d["tokens"] += c.get("tokens_total") or 0
        d["failed"] += c.get("outcome") != "ok"
    run = {"run": k, "hook_failures": bad, "wall_seconds_curate": wall, "curate_calls": curates, "agent_calls": by_purpose,
           "models_seen": sorted({(c.get("program"), c.get("model"), c.get("effort"), c.get("slot_role")) for c in calls}, key=str),
           "sessions_seen": sorted({c.get("session_id") for c in calls}).__len__(),
           "fallback_used": any(c.get("slot_role") != "primary" for c in calls),
           "proposals": [{"action": p.get("action"), "title": p.get("title"), "parents": p.get("parents"), "id": p.get("id"),
                          "old_id": p.get("old_id"), "sources": p.get("sources")} for p in props],
           "score": sc, "still_staged_after": {k2: left.get(k2) for k2 in ("staged_now", "packets", "packets_already_judged", "summarized")}}
    (P.root / "run.json").write_text(json.dumps(run, indent=2), encoding="utf-8")
    return run


runs = []
for k in range(a.runs):
    r = one_run(k)
    runs.append(r)
    s = r["score"]
    print(f"[{a.model} run {k}] curate calls {len(r['curate_calls'])}, wall {r['wall_seconds_curate']}s, agent calls {r['agent_calls']}, "
          f"proposals {s['proposals']}, recall {s['recall']} (reachable {s['recall_reachable']}, lone {s['recall_lone']}), "
          f"violations {len(s['violations'])}, dups {len(s['duplicate_pairs'])}, unmatched {len(s['unmatched_writes'])}, missed {s['missed']}", flush=True)
(root / f"{a.model}-summary.json").write_text(json.dumps(runs, indent=2), encoding="utf-8")
