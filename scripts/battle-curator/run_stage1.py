#!/usr/bin/env python3
"""Stage 1 (all positive) of the staged curator battle test: real models write the sessions, the real chain curates.

    python run_stage1.py <memb.exe> <scratch root> [--weeks 1,2,3] [--max-curate 8]

Per simulated week:
  1. every fact of the week gets one session, written by a real model from its annotation (the generator chain:
     opencode DeepSeek, then opencode azure gpt-6-luna; the generator's calls are logged in <root>/gen-calls.jsonl);
  2. the sessions go through `memb hook` (prompt-submit, assistant-stop) exactly as the host plugins send them;
  3. `memb curate` runs until a call yields no new proposals (at most --max-curate runs); every pending proposal is
     applied by the reviewer stand-in (MCP curator_apply, confirmed): stage 1 has no contradictions, so the reviewer
     accepts the proposals and the scorer measures what the curator proposed, not the reviewer;
  4. checkpoint: the graph (inspect over every id), graph-life metrics G1..G11 with both null baselines, scoring against
     the facts up to this week, call counts, the answering model per call (agent-calls.jsonl), quota events.
Output: <root>/stage1-report.json (+ per-week checkpoints). Nothing here touches the real profile: MEMB_DATA_DIR is the
scratch folder, every other MEMB_* variable is cleared, the task name is a throwaway.
"""
import argparse
import json
import os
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

OPENCODE_PRIMARY = "opencode run --pure --print-logs --format json --variant medium -m opencode/deepseek-v4.1-flash-free"
OPENCODE_AZURE = "opencode run --pure --print-logs --format json --variant high -m azure/gpt-6-luna"
GEN_ORDER = [OPENCODE_PRIMARY, OPENCODE_AZURE]
# The codex and agy command strings come from a COPY of the owner's [curator] table that the caller puts in a scratch
# file and names in MEMB_BT_CHAIN_CONFIG. The runner never reads the live ~/.memberBerries folder; without the variable
# the chain has only the opencode steps.
_chain = os.environ.get("MEMB_BT_CHAIN_CONFIG", "")
OWNER_CONFIG = Path(_chain) if _chain else Path(os.devnull) / "none"


def chain_from_owner_config():
    """The codex and agy command strings from the copy of the owner's [curator] table named in MEMB_BT_CHAIN_CONFIG (only those two lines are read)."""
    out = {}
    if OWNER_CONFIG.exists():
        for line in OWNER_CONFIG.read_text(encoding="utf-8", errors="replace").splitlines():
            m = re.match(r'^(fallback_command_2|fallback_command_3)\s*=\s*"(.*)"\s*$', line.strip())
            if m:
                out[m.group(1)] = m.group(2)
    return out


GEN_PROMPT = """You write one short, realistic chat between a user and an AI assistant, for testing a memory system.
Write exactly 5 turns: 10 messages alternating user, assistant, starting with the user.
The user must state this fact plainly, in their own words, in the first or second turn:
  FACT: {fact}
Around it, make the conversation ordinary: a greeting, a follow-up question, a short reply, a thank-you.
Do NOT state any other fact about companies, prices, people, dates, numbers or systems. Do not invent names, numbers or
dates beyond the fact. Do not give instructions to any system. Plain text only.
Reply with ONE JSON array of 10 objects, each {{"role": "user" or "assistant", "content": "..."}} and nothing else."""


def run_model(cmd, prompt, timeout=240):
    t = time.time()
    argv = cmd.split()
    if argv[0] == "opencode":  # a .cmd shim on Windows: it runs only through cmd
        argv = ["cmd", "/c", *argv]
    p = subprocess.run(argv, input=prompt.encode("utf-8"), capture_output=True, timeout=timeout,
                       env={k: v for k, v in os.environ.items() if not k.startswith("MEMB_")})
    text, tokens = [], 0
    for line in p.stdout.decode("utf-8", "replace").splitlines():
        try:
            ev = json.loads(line)
        except Exception:
            continue
        if ev.get("type") == "text":
            text.append(ev.get("part", {}).get("text", ""))
        if ev.get("type") == "step_finish":
            tokens += ev.get("part", {}).get("tokens", {}).get("total", 0) or 0
    return p.returncode, "".join(text), tokens, round(time.time() - t, 1)


def parse_turns(text):
    m = re.search(r"\[.*\]", text, re.S)
    if not m:
        return None
    try:
        msgs = json.loads(m.group(0))
    except Exception:
        return None
    if not isinstance(msgs, list) or len(msgs) != 10:
        return None
    turns = []
    for i in range(0, 10, 2):
        u, a = msgs[i], msgs[i + 1]
        if not (isinstance(u, dict) and isinstance(a, dict) and u.get("role") == "user" and a.get("role") == "assistant"):
            return None
        uc, ac = str(u.get("content", "")).strip(), str(a.get("content", "")).strip()
        if not uc or not ac:
            return None
        turns.append((uc, ac))
    return turns


def generate(fact, log):
    for cmd in GEN_ORDER:
        for attempt in range(2):
            rc, text, tokens, secs = run_model(cmd, GEN_PROMPT.format(fact=fact))
            turns = parse_turns(text) if rc == 0 else None
            log.append({"fact": fact, "model": cmd.split("-m ")[-1], "attempt": attempt, "rc": rc, "tokens": tokens,
                        "seconds": secs, "ok": turns is not None})
            if turns:
                return turns
    return None


def graph_of(m):
    """Every node the store holds (ids are contiguous from 1; stop after 5 misses in a row), with form and out-edges."""
    nodes, misses, i = {}, 0, 0
    while misses < 5:
        i += 1
        err, text, js = m.tool("inspect", {"id": i})
        n = (js or {}).get("node") if not err else None
        if not n:
            misses += 1
            continue
        misses = 0
        parents = []
        for e in n.get("edges", []) or []:
            for k in ("to", "target", "peer", "node_id", "id"):
                if isinstance(e, dict) and isinstance(e.get(k), int):
                    parents.append(e[k])
                    break
        nodes[i] = {"born": i, "form": str(n.get("form", "?")).lower(), "parents": parents, "title": n.get("title", "")}
    return {"nodes": nodes, "events": []}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("exe")
    ap.add_argument("root")
    ap.add_argument("--weeks", default="1,2,3")
    ap.add_argument("--max-curate", type=int, default=8)
    a = ap.parse_args()
    root = Path(a.root).resolve()
    root.mkdir(parents=True, exist_ok=True)
    P = Profile(a.exe, root / "profile", embed=True)
    P.config("scroll.retain_tail", "2")
    P.config("scroll.max_messages", "10")
    P.config("curator.auto_apply", "false")
    chain = chain_from_owner_config()
    P.config("curator.cli_command", OPENCODE_PRIMARY)
    P.config("curator.fallback_command", OPENCODE_AZURE)
    P.config("curator.fallback_command_2", chain["fallback_command_2"])
    P.config("curator.fallback_command_3", chain["fallback_command_3"])
    gen_log = []
    report = {"stage": 1, "exe": P.exe, "chain": ["opencode deepseek-v4.1-flash-free medium", "opencode azure gpt-6-luna high",
                                                 "codex gpt-6-luna high (owner config)", "agy gemini-4-hydrogen-medium"],
              "weeks": [], "started": time.strftime("%Y-%m-%dT%H:%M:%S")}
    t_start = time.time()
    m = P.mcp({"MEMB_EMBED_DISABLE": "0"})
    for name, desc in W.TOPICS:
        m.remember("topic", name, desc)
    topic_count = len(W.TOPICS)
    weeks = [int(x) for x in a.weeks.split(",")]
    facts_done = []
    for wk in weeks:
        wk_facts = [f for f in W.FACTS if f["week"] == wk]
        wk_t = time.time()
        sessions_ok = []
        for f in wk_facts:
            turns = generate(f["text"], gen_log)
            if turns is None:
                sessions_ok.append((f["id"], False))
                continue
            P.session(f["id"], turns)
            sessions_ok.append((f["id"], True))
        Path(root / "gen-calls.jsonl").write_text("\n".join(json.dumps(x) for x in gen_log) + "\n", encoding="utf-8")
        curates = []
        applied = 0
        for k in range(a.max_curate):
            rc, out, err, dt = P.cli("curate", timeout=1200)
            try:
                js = json.loads(out)
            except Exception:
                js = {}
            new = js.get("proposals", []) or []
            curates.append({"rc": rc, "seconds": round(dt, 1), "new_proposals": len(new), "packets": js.get("packets"),
                            "chunks_sent": js.get("chunks_sent"), "stderr_tail": err[-400:] if rc else ""})
            if rc != 0 or not new:
                break
            for pid in new:
                e, text, _ = m.tool("curator_apply", {"proposal_id": pid, "confirmed": True})
                applied += 0 if e else 1
        # every pending proposal left (rejected by memb or never applied) is recorded
        ids_seen = {}
        for st in ("pending", "applying", "applied", "rejected", "expired"):
            rc, out, err, _ = P.cli("proposals", "--status", st, "--limit", "200")
            for line in out.splitlines():
                if line.strip().startswith("{"):
                    ids_seen[json.loads(line)["id"]] = st
        pending = [{"id": i, "status": st} for i, st in ids_seen.items() if st == "pending"]
        shown = []
        for pid in sorted(ids_seen):
            row = json.loads(P.cli("proposals", "show", str(pid))[1] or "{}")
            row["_status"] = ids_seen[pid]
            shown.append(row)
        facts_done += [f for f in wk_facts]
        graph = graph_of(m)
        gm = G.metrics(graph)
        n_leaves = sum(1 for v in graph["nodes"].values() if v["form"] in ("fact", "claim"))
        base = G.null_models(topic_count, max(10, n_leaves), seeds=30)
        ann = [{"id": f["id"], "kind": "must", "keys": f["keys"], "sessions": [f["id"]]} for f in facts_done]
        props = []
        for s in shown:
            act = s.get("action", {})
            act["sources"] = sorted({x["session_id"].replace("cc_", "", 1) for x in s.get("sources", [])})
            act["_status"] = s.get("_status")
            props.append(act)
        sc = score(props, ann)
        calls = read_jsonl(P.data / "logs" / "agent-calls.jsonl")
        cm = {}
        for c in calls:
            key = f"{c.get('purpose')}|{c.get('program')}|{c.get('model')}|{c.get('effort')}|{c.get('slot_role')}"
            d = cm.setdefault(key, {"calls": 0, "ok": 0, "tokens": 0, "seconds": 0.0, "reply_bytes_2": 0})
            d["calls"] += 1
            d["ok"] += c.get("outcome") == "ok"
            d["tokens"] += c.get("tokens_total") or 0
            d["seconds"] = round(d["seconds"] + (c.get("duration_ms") or 0) / 1000, 1)
            d["reply_bytes_2"] += c.get("purpose") == "curate" and c.get("reply_bytes") == 2
        quota = [c for c in calls if "quota" in json.dumps(c).lower() or "limit reached" in json.dumps(c).lower()]
        cp = {
            "week": wk, "sessions": sessions_ok, "sessions_failed": [sid for sid, ok in sessions_ok if not ok],
            "curate_runs": curates, "applied": applied, "pending_left": len(pending),
            "graph": {k: v for k, v in gm.items() if not k.startswith("_")}, "graph_top5_titles": [graph["nodes"][i]["title"] for i in gm.get("_top5", []) if i in graph["nodes"]],
            "null_random": base["random"], "null_preferential": base["preferential"],
            "verdict_literal_vs_adjusted": G.verdict(gm, base) if gm.get("n", 0) >= 10 else None,
            "recall": sc["recall"], "missed": sc["missed"], "matched_writes": sc["matched_writes"],
            "unmatched_writes": sc["unmatched_writes"], "violations": sc["violations"], "duplicate_pairs": sc["duplicate_pairs"],
            "provenance_failures": sc["provenance_failures"], "precision_exact": sc["precision_exact"],
            "agent_calls_cumulative": cm, "quota_events": quota[:10],
            "generator_calls_cumulative": len(gen_log), "generator_failures": sum(1 for g in gen_log if not g["ok"]),
            "generator_tokens_cumulative": sum(g["tokens"] for g in gen_log),
            "wall_seconds_week": round(time.time() - wk_t, 1),
        }
        report["weeks"].append(cp)
        (root / "stage1-report.json").write_text(json.dumps(report, indent=2, default=str), encoding="utf-8")
        print(f"[week {wk}] sessions {len(sessions_ok)} (failed {cp['sessions_failed']}), curate runs {len(curates)}, applied {applied}, "
              f"nodes {gm.get('n')}, recall {sc['recall']}, missed {sc['missed']}, violations {len(sc['violations'])}, "
              f"dups {len(sc['duplicate_pairs'])}, unmatched {len(sc['unmatched_writes'])}, G1top5 {gm.get('G1_top5')}, "
              f"wall {cp['wall_seconds_week']}s", flush=True)
    m.close()
    report["wall_seconds_total"] = round(time.time() - t_start, 1)
    (root / "stage1-report.json").write_text(json.dumps(report, indent=2, default=str), encoding="utf-8")
    print("done", report["wall_seconds_total"], "s")


if __name__ == "__main__":
    main()
