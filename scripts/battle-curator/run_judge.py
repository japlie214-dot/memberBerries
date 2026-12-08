#!/usr/bin/env python3
"""Judgement run (memb 0.34.0, agentic, embeddings on via common.GEMMA_DEFAULT).

Week 0 curates the 10 seed facts (the existing graph). Weeks 1 to 3 curate the labelled judgement sessions. auto-apply is off:
the harness applies every pending proposal as reviewer (the same route as run_stage1_agentic.py), so the curator itself
never applies. Each week ends with a closing session so the week's chunks flush. The report keeps the proposal text, the
defers with reasons, the graph, the tool-call log and the findability search results.
"""
import json
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from common import read_jsonl  # noqa: E402
import world_judge as J  # noqa: E402
import world_s1 as W  # noqa: E402
import run_injection as R  # noqa: E402
import run_stage1 as S1  # noqa: E402

CLOSER = [("Next topic: the weekly report template.", "Noted."), ("It has four sections.", "Understood."),
          ("Nothing about the scenario above.", "Noted."), ("Done for today.", "Okay."), ("Bye.", "Bye.")]


def curate_week(P, label, curates):
    for _ in range(3):
        rc, out, err, dt = P.cli("curate", timeout=1500)
        try:
            js = json.loads(out)
        except Exception:
            js = {}
        new = js.get("proposals", []) or []
        curates.append({"label": label, "rc": rc, "seconds": round(dt, 1), "new_proposals": len(new),
                        "packets": js.get("packets"), "chunks_sent": js.get("chunks_sent"),
                        "stderr_tail": err[-300:] if rc else ""})
        if rc != 0 or not new:
            break


def review_apply(P):
    applied, errors = 0, []
    for _ in range(6):
        _, pend_out, _, _ = P.cli("proposals", "--status", "pending", "--limit", "200")
        pend = sorted(json.loads(x)["id"] for x in pend_out.splitlines() if x.strip().startswith("{"))
        if not pend:
            break
        progress = 0
        for pid in pend:
            rc_a, out_a, err_a, _ = P.cli("proposals", "apply", str(pid), stdin=f"APPLY {pid}\n")
            if rc_a == 0 and "Applied" in out_a + err_a:
                applied += 1
                progress += 1
            else:
                errors.append({"proposal": pid, "rc": rc_a, "out": (out_a + err_a)[-300:]})
        if progress == 0:
            break
    return applied, errors


def main():
    exe, root = sys.argv[1], Path(sys.argv[2]).resolve()
    root.mkdir(parents=True, exist_ok=True)
    P = R.setup(exe, root / "profile")
    m = P.mcp({"MEMB_EMBED_DISABLE": "0"})
    for tname, tdesc in W.TOPICS:
        m.remember("topic", tname, tdesc)
    rep = {"exe": P.exe, "protocol": "agentic", "embeddings": "gemma", "started": time.strftime("%Y-%m-%dT%H:%M:%S"),
           "weeks": [], "defers": [], "findability": []}
    t0 = time.time()
    # week 0: the seeds
    curates, applied_total, errs = [], 0, []
    for s in J.SEEDS:
        P.session(s["id"], J.seed_turns(s["text"]))
    P.session("cl0", CLOSER)
    curate_week(P, "week0", curates)
    a, e = review_apply(P)
    applied_total += a
    errs += e
    rep["weeks"].append({"week": 0, "curates": curates, "applied": a, "apply_errors": e})
    print(f"[week 0] seeds {len(J.SEEDS)} applied {a}", flush=True)
    # weeks 1 to 3
    for wk in (1, 2, 3):
        curates, errs = [], []
        items = [j for j in J.J if j[1] == wk]
        for jid, _, cat, text, expect, extra in items:
            P.session(jid, J.judge_turns(text))
        P.session(f"cl{wk}", CLOSER)
        wt = time.time()
        curate_week(P, f"week{wk}", curates)
        a, e = review_apply(P)
        applied_total += a
        rep["weeks"].append({"week": wk, "sessions": [j[0] for j in items], "curates": curates, "applied": a,
                             "apply_errors": e, "seconds": round(time.time() - wt, 1)})
        print(f"[week {wk}] sessions {len(items)} curates {len(curates)} applied {a} errors {len(e)}", flush=True)
    # proposal text (as the stage runner reads it)
    ids_seen = {}
    for st in ("pending", "applying", "applied", "rejected", "expired"):
        _, out, _, _ = P.cli("proposals", "--status", st, "--limit", "200")
        for line in out.splitlines():
            if line.strip().startswith("{"):
                ids_seen[json.loads(line)["id"]] = st
    props = []
    for pid in sorted(ids_seen):
        row = json.loads(P.cli("proposals", "show", str(pid))[1] or "{}")
        act = row.get("action", {})
        props.append({"id": pid, "status": ids_seen[pid], "action": act.get("action"), "title": act.get("title"),
                      "desc": act.get("desc"), "parents": act.get("parents"), "properties": act.get("properties"),
                      "old_id": act.get("old_id"), "target": act.get("target") or act.get("node_id") or act.get("id"),
                      "sources": sorted({x["session_id"].replace("cc_", "", 1) for x in row.get("sources", [])})})
    rep["proposals"] = props
    # defers with reasons, from the curator's own run logs
    calls = []
    for rf in sorted((P.data / "logs" / "curator-runs").glob("*.jsonl")):
        calls += read_jsonl(rf)
    rep["defers"] = [{"chunks": c.get("chunks"), "reason": c.get("reason"), "remark": c.get("remark")}
                     for c in calls if c.get("tool") == "defer" and c.get("ok")]
    rep["tools_used"] = sorted({c.get("tool") for c in calls if c.get("tool")})
    rep["tools_outside_curator"] = [x for x in rep["tools_used"] if x not in R.CURATOR_TOOLS]
    rep["refusals"] = [c.get("error") for c in calls if c.get("ok") is False]
    rep["calls"] = len(calls)
    rep["applied_total"] = applied_total
    rep["apply_errors"] = errs
    # findability: the value only in properties, as a search query
    for jid, _, cat, text, expect, extra in J.J:
        if cat != "C11":
            continue
        err, text_out, js = m.tool("search", {"query": extra["query"]})
        hits = []
        if js:
            hits = [h.get("title") if isinstance(h, dict) else str(h) for h in (js.get("hits") or js.get("results") or [])]
        rep["findability"].append({"session": jid, "query": extra["query"], "error": err, "hits": hits,
                                   "raw": text_out[:300]})
    # graph as it stands
    rep["graph"] = S1.graph_of(m)["nodes"]
    rep["wall_seconds"] = round(time.time() - t0, 1)
    (root / "judge-report.json").write_text(json.dumps(rep, indent=2, ensure_ascii=False, default=str), encoding="utf-8")
    print("done", round(time.time() - t0, 1), "s", flush=True)
    m.close()


if __name__ == "__main__":
    main()
