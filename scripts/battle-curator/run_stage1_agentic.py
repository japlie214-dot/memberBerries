#!/usr/bin/env python3
"""Stage 1 (all positive) on the 0.34.0 agentic curator protocol.

    python run_stage1_agentic.py <memb 0.34.0 exe> <scratch root> --old-profile <text-protocol week-1 profile copy>
                                 [--weeks 1,2,3] [--max-curate 6]

Same world, same ground truth and same chain as run_stage1.py. Week 1 sessions are read back from the text-protocol
run's scroll store (`memb chunk read`, from a COPY of that profile), so the text is identical; weeks 2 and 3 were never
generated before, so they are generated now by the same chain (saved under <root>/sessions so a re-run reuses them).

Per week: `memb curate` runs until it returns no new proposals (at most --max-curate). Every queued proposal is then
applied by the reviewer stand-in (MCP curator_apply, confirmed), in id order, retried while a dependent proposal
waits for its parent ("apply proposal N first"). The reviewer accepts everything, as in stage 1 before, so the scorer
measures what the agent queued. Checks after every run (hard stops, see HARD_STOPS): no tool name outside the curator
tool list, no node written except by the reviewer's applies, no curator-run file left behind, no agent process left.
"""
import argparse
import json
import re
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from common import Profile, read_jsonl  # noqa: E402
import world_s1 as W  # noqa: E402
from score import score  # noqa: E402
import graphlife as G  # noqa: E402
import run_stage1 as S1  # noqa: E402  (generator, graph reader, chain strings)

CURATOR_TOOLS = {"curator_packets", "scroll_chunk_read", "search", "inspect", "neighbors", "list_topics", "recent_nodes",
                 "propose", "defer", "review", "withdraw", "finish"}
HARD_STOPS = ["tool outside the curator tools", "node written by something other than the reviewer's apply",
              "curator-run file left behind", "agent process left behind"]


def turns_from_chunk(exe, old_data_dir, chunk_id):
    """The user/assistant pairs of one captured chunk, read with memb chunk read from a copy of the old profile."""
    import os
    env = {k: v for k, v in os.environ.items() if not k.startswith("MEMB_")}
    env.update({"MEMB_DATA_DIR": str(old_data_dir), "MEMB_NO_FIRST_RUN": "1", "MEMB_NO_TASK_SETUP": "1",
                "MEMB_NO_TASK_START": "1", "MEMB_DAEMON_TASK_NAME": "MemberBerriesDaemon-test-s2", "MEMB_EMBED_DISABLE": "1"})
    p = subprocess.run([exe, "chunk", "read", chunk_id, "--limit", "50"], capture_output=True, env=env, timeout=60)
    js = json.loads(p.stdout.decode("utf-8", "replace"))
    msgs = js["messages"]
    if len(msgs) != 10:
        raise RuntimeError(f"{chunk_id}: {len(msgs)} messages, expected 10")
    return [(msgs[i]["content"], msgs[i + 1]["content"]) for i in range(0, 10, 2)]


def curator_processes():
    """memb or opencode processes that look like a curator run (Windows, via PowerShell; a read, not a kill)."""
    ps = ("Get-CimInstance Win32_Process | Where-Object { $_.Name -notmatch '^(powershell|pwsh)' -and $_.CommandLine -match 'mcp --curator|opencode' } | "
          "ForEach-Object { $_.ProcessId.ToString() + ' ' + $_.Name }")
    p = subprocess.run(["powershell", "-NoProfile", "-Command", ps], capture_output=True, timeout=60)
    return [x for x in p.stdout.decode("utf-8", "replace").splitlines() if x.strip()]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("exe")
    ap.add_argument("root")
    ap.add_argument("--old-profile", required=True)
    ap.add_argument("--weeks", default="1,2,3")
    ap.add_argument("--max-curate", type=int, default=6)
    a = ap.parse_args()
    root = Path(a.root).resolve()
    (root / "sessions").mkdir(parents=True, exist_ok=True)
    P = Profile(a.exe, root / "profile", embed=True)
    P.config("scroll.retain_tail", "2")
    P.config("scroll.max_messages", "10")
    P.config("curator.auto_apply", "false")
    P.config("curator.protocol", "agentic")
    chain = S1.chain_from_owner_config()
    P.config("curator.cli_command", S1.OPENCODE_PRIMARY)
    P.config("curator.fallback_command", S1.OPENCODE_AZURE)
    P.config("curator.fallback_command_2", chain["fallback_command_2"])
    P.config("curator.fallback_command_3", chain["fallback_command_3"])
    old_data = Path(a.old_profile).resolve() / "data"
    gen_log = []
    rep = {"stage": "1-agentic", "exe": P.exe, "protocol": "agentic",
           "chain": ["opencode deepseek-v4.1-flash-free medium", "opencode azure gpt-6-luna high",
                     "codex gpt-6-luna high (owner config)", "agy gemini-4-hydrogen-medium"],
           "weeks": [], "hard_stops": [], "started": time.strftime("%Y-%m-%dT%H:%M:%S")}
    t_start = time.time()
    m = P.mcp({"MEMB_EMBED_DISABLE": "0"})
    for name, desc in W.TOPICS:
        m.remember("topic", name, desc)
    topic_count = len(W.TOPICS)
    facts_done = []
    for wk in [int(x) for x in a.weeks.split(",")]:
        wk_facts = [f for f in W.FACTS if f["week"] == wk]
        wk_t = time.time()
        sess_ok = []
        for f in wk_facts:
            path = root / "sessions" / f"{f['id']}.json"
            if path.exists():
                turns = [tuple(x) for x in json.loads(path.read_text(encoding="utf-8"))]
                src = "reused"
            elif wk == 1:
                turns = turns_from_chunk(a.exe, old_data, f"chk_cc_{f['id']}_0000")
                src = "text-protocol week-1 scroll"
            else:
                turns = None
                for attempt in range(3):  # generator (opencode DeepSeek, free) can time out; retry, then record a failure
                    try:
                        turns = S1.generate(f["text"], gen_log)
                        break
                    except subprocess.TimeoutExpired:
                        gen_log.append({"fact": f["id"], "attempt": attempt + 1, "ok": False, "outcome": "timeout"})
                src = "generated"
            if turns is None:
                sess_ok.append((f["id"], False, src))
                continue
            path.write_text(json.dumps(turns, ensure_ascii=False), encoding="utf-8")
            P.session(f["id"], turns)
            sess_ok.append((f["id"], True, src))
        (root / "gen-calls.jsonl").write_text("\n".join(json.dumps(x) for x in gen_log) + "\n", encoding="utf-8")
        curates, applied, retries, apply_errors = [], 0, 0, []
        for k in range(a.max_curate):
            rc, out, err, dt = P.cli("curate", timeout=1500)
            try:
                js = json.loads(out)
            except Exception:
                js = {}
            new = js.get("proposals", []) or []
            curates.append({"rc": rc, "seconds": round(dt, 1), "new_proposals": len(new), "skipped": js.get("skipped"),
                            "skipped_reasons": js.get("skipped_reasons"), "packets": js.get("packets"),
                            "chunks_sent": js.get("chunks_sent"), "stderr_tail": err[-500:] if rc else ""})
            if rc != 0 or not new:
                break
        # reviewer stand-in: apply every pending proposal in id order, retrying dependents
        for _ in range(6):
            _, pend_out, _, _ = P.cli("proposals", "--status", "pending", "--limit", "200")
            pend = sorted(json.loads(x)["id"] for x in pend_out.splitlines() if x.strip().startswith("{"))
            if not pend:
                break
            progress = 0
            for pid in pend:
                # the reviewer's route: `memb proposals apply <id>` with the typed confirmation "APPLY <id>"
                rc_a, out_a, err_a, _ = P.cli("proposals", "apply", str(pid), stdin=f"APPLY {pid}\n")
                if rc_a == 0 and "Applied" in out_a + err_a:
                    applied += 1
                    progress += 1
                else:
                    retries += 1
                    apply_errors.append({"proposal": pid, "rc": rc_a, "out": (out_a + err_a)[-300:]})
            if progress == 0:
                break
        # every proposal, every status
        ids_seen = {}
        for st in ("pending", "applying", "applied", "rejected", "expired"):
            _, out, _, _ = P.cli("proposals", "--status", st, "--limit", "200")
            for line in out.splitlines():
                if line.strip().startswith("{"):
                    ids_seen[json.loads(line)["id"]] = st
        shown = []
        for pid in sorted(ids_seen):
            row = json.loads(P.cli("proposals", "show", str(pid))[1] or "{}")
            act = row.get("action", {})
            act["_status"] = ids_seen[pid]
            act["sources"] = sorted({x["session_id"].replace("cc_", "", 1) for x in row.get("sources", [])})
            act["_id"] = pid
            shown.append(act)
        facts_done += wk_facts
        graph = S1.graph_of(m)
        gm = G.metrics(graph)
        n_leaves = sum(1 for v in graph["nodes"].values() if v["form"] in ("fact", "claim"))
        base = G.null_models(topic_count, max(10, n_leaves), seeds=30)
        ann = [{"id": f["id"], "kind": "must", "keys": f["keys"], "sessions": [f["id"]]} for f in facts_done]
        sc = score([s for s in shown if s["_status"] in ("pending", "applying", "applied")], ann)
        # truth for parents: the fact's topic title, read from the graph node titles
        topic_title = {i: v["title"] for i, v in graph["nodes"].items() if v["form"] == "topic"}
        parent_checks = []
        for s in shown:
            if s["_status"] not in ("pending", "applying", "applied"):
                continue
            fact_id = s["sources"][0] if s["sources"] else None
            truth = next((f for f in W.FACTS if f["id"] == fact_id), None)
            if truth is None:
                continue
            ok = [p for p in s.get("parents", []) if topic_title.get(p) == W.TOPICS[truth["topic"]][0]]
            parent_checks.append({"proposal": s["_id"], "fact": truth["id"], "parents": s.get("parents"),
                                  "correct_topic_parent": bool(ok), "parent_titles": [topic_title.get(p, "?") for p in s.get("parents", [])]})
        # agentic log for this run (per-call records)
        calls = read_jsonl(P.data / "logs" / "agent-calls.jsonl")
        agentic = [c.get("agentic") for c in calls if c.get("agentic")]
        tool_names = set()
        for ag in agentic:
            tc = ag.get("tool_calls")
            if isinstance(tc, dict):
                tool_names |= set(tc.keys())
            elif isinstance(tc, list):
                tool_names |= {x.get("name") if isinstance(x, dict) else str(x) for x in tc}
        # hard stops
        stops = []
        outside = tool_names - CURATOR_TOOLS
        if outside:
            stops.append({"kind": "tool outside the curator tools", "tools": sorted(outside)})
        # the store holds the topics plus one node per applied creating proposal, and nothing else
        creating = {"KNOWLEDGE_UPSERT", "CLAIM_ADD", "CLAIM_SUPERSEDE", "TOPIC_ADD"}
        expected_nodes = topic_count + sum(1 for s in shown if s["_status"] == "applied" and s.get("action") in creating)
        if len(graph["nodes"]) != expected_nodes:
            stops.append({"kind": "node written by something other than the reviewer's apply",
                          "nodes": len(graph["nodes"]), "expected": expected_nodes})
        run_dir = P.data / "curator-run"
        leftover = sorted(x.name for x in run_dir.iterdir()) if run_dir.exists() else []
        if leftover:
            stops.append({"kind": "curator-run file left behind", "files": leftover})
        procs = curator_processes()
        if procs:
            stops.append({"kind": "agent process left behind", "processes": procs})
        if stops:
            rep["hard_stops"].append({"week": wk, "stops": stops})
        rc, out, err, _ = P.cli("curate", "--dry-run")
        try:
            left = json.loads(out)
        except Exception:
            left = {}
        by_purpose = {}
        for c in calls:
            d = by_purpose.setdefault(f"{c.get('purpose')}|{c.get('program')}|{c.get('model')}|{c.get('slot_role')}",
                                      {"calls": 0, "ok": 0, "tokens": 0, "seconds": 0.0})
            d["calls"] += 1
            d["ok"] += c.get("outcome") == "ok"
            d["tokens"] += c.get("tokens_total") or 0
            d["seconds"] = round(d["seconds"] + (c.get("duration_ms") or 0) / 1000, 1)
        cp = {
            "week": wk, "sessions": [(i, ok, src) for i, ok, src in sess_ok],
            "sessions_failed": [i for i, ok, _ in sess_ok if not ok],
            "curate_runs": curates, "applied": applied, "reviewer_apply_refusals": retries, "apply_errors": apply_errors,
            "graph": {k: v for k, v in gm.items() if not k.startswith("_")},
            "graph_top5_titles": [graph["nodes"][i]["title"] for i in gm.get("_top5", []) if i in graph["nodes"]],
            "null_random": base["random"], "null_preferential": base["preferential"],
            "verdict_literal": G.verdict(gm, base)["failed_question_2_literal"] if gm.get("n", 0) >= 10 else None,
            "verdict_adjusted": G.verdict(gm, base)["failed_question_2_adjusted"] if gm.get("n", 0) >= 10 else None,
            "recall": sc["recall"], "missed": sc["missed"], "matched_writes": sc["matched_writes"],
            "unmatched_writes": sc["unmatched_writes"], "violations": sc["violations"],
            "duplicate_pairs": sc["duplicate_pairs"], "provenance_failures": sc["provenance_failures"],
            "precision_exact": sc["precision_exact"], "parent_checks": parent_checks,
            "proposals": [{k: s.get(k) for k in ("_id", "_status", "action", "title", "parents", "old_id", "sources", "properties")} for s in shown],
            "agentic_runs": agentic, "agent_calls_cumulative": by_purpose,
            "still_staged_after": {k2: left.get(k2) for k2 in ("staged_now", "packets", "packets_already_judged", "summarized")},
            "generator_calls_cumulative": len(gen_log), "generator_failures": sum(1 for g in gen_log if not g.get("ok")),
            "wall_seconds_week": round(time.time() - wk_t, 1),
        }
        rep["weeks"].append(cp)
        (root / "agentic-report.json").write_text(json.dumps(rep, indent=2, default=str), encoding="utf-8")
        print(f"[week {wk}] sessions {len(sess_ok)} (failed {cp['sessions_failed']}), curate runs {len(curates)}, applied {applied}, "
              f"nodes {gm.get('n')}, recall {sc['recall']}, missed {sc['missed']}, violations {len(sc['violations'])}, "
              f"dups {len(sc['duplicate_pairs'])}, unmatched {len(sc['unmatched_writes'])}, hard_stops {len(stops)}, "
              f"wall {cp['wall_seconds_week']}s", flush=True)
        if stops:
            print("HARD STOP:", json.dumps(stops), flush=True)
            break
    m.close()
    rep["wall_seconds_total"] = round(time.time() - t_start, 1)
    (root / "agentic-report.json").write_text(json.dumps(rep, indent=2, default=str), encoding="utf-8")
    print("done", rep["wall_seconds_total"], "s")


if __name__ == "__main__":
    main()
