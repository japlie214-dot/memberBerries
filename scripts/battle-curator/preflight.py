#!/usr/bin/env python3
"""Stage 0 model preflight: one small synthetic scroll through the real curator command, with embeddings on.

    python preflight.py <memb.exe> <empty scratch dir> --model agy|codex [--gemma <dir>]

`--model agy`   : the default cli_command (agy gemini-4-hydrogen-medium); codex stays the implicit fallback.
`--model codex` : the codex gpt-6-luna command as cli_command, and no fallback to agy (fallback_command set to the same).
Only invented text ("Nimbus Harbor", a fictional company) is sent. Prints and writes <scratch>/preflight.json:
seconds and bytes per call, proposals, the agent-calls.jsonl records (program, model, effort, session, tokens, exit).
"""
import argparse
import json
import os
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from common import CODEX, Profile, read_jsonl  # noqa: E402

ap = argparse.ArgumentParser()
ap.add_argument("exe")
ap.add_argument("scratch")
ap.add_argument("--model", choices=["agy", "codex"], required=True)
ap.add_argument("--gemma", default=os.path.expandvars(r"%LOCALAPPDATA%\memberBerries\models\embeddinggemma-2"))
a = ap.parse_args()

P = Profile(a.exe, a.scratch, embed=True, gemma=a.gemma)
P.config("scroll.retain_tail", "2")
P.config("scroll.max_messages", "10")
if a.model == "codex":
    P.config("curator.cli_command", CODEX)
    P.config("curator.fallback_command", CODEX)

m = P.mcp({"MEMB_EMBED_DISABLE": "0"})
topics = {n: m.remember("topic", n, d) for n, d in (
    ("Billing", "Invoices, the exporter and pricing"), ("Releases", "How Nimbus Harbor ships software"),
    ("People", "Who owns what"))}
seed = m.remember("fact", "Invoices are generated monthly", "The billing job produces invoices once a month.", edges=[{"to": topics["Billing"]}])
m.close()

S1 = [("Quick note on Nimbus Harbor billing: the billing exporter is owned by Rina Aldous since March, and she runs it every night at 02:00 UTC.",
       "Got it: the billing exporter belongs to Rina Aldous and runs nightly at 02:00 UTC."),
      ("Also the exporter writes one CSV per customer into the finance share, nothing is emailed.", "Understood, CSV per customer in the finance share."),
      ("From now on, run the release gate before tagging any Nimbus Harbor release. That is a standing team rule.",
       "Noted: the release gate runs before every tag."),
      ("thanks, that is all for now", "You are welcome.")]
S2 = [("Confirming for the audit: who owns the Nimbus Harbor billing exporter and when does it run?",
       "Rina Aldous owns the billing exporter, and it runs every night at 02:00 UTC."),
      ("Right. And the output is a CSV per customer in the finance share, correct?", "Correct, one CSV per customer in the finance share."),
      ("Good, I will cite that in the audit note.", "Sounds good.")]
bad = P.session("pf1", S1) + P.session("pf2", S2)
# force the open scrolls into chunks the way the idle sweep does not: pad with short filler so max_messages (10) rolls over
for sid in ("pf1", "pf2"):
    bad += P.session(sid, [(f"filler {i} about nothing durable", "ok") for i in range(6)])
res = {"model": a.model, "hook_failures": bad}

t0 = time.time()
rc, out, err, dt = P.cli("curate", timeout=900)
res["curate"] = {"rc": rc, "seconds": round(dt, 1), "stdout": out[-1500:], "stderr_tail": err[-2500:]}
rc, out, err, _ = P.cli("proposals")
shown = []
for line in out.splitlines():
    try:
        pid = json.loads(line)["id"]
    except Exception:
        continue
    shown.append(json.loads(P.cli("proposals", "show", str(pid))[1] or "{}"))
res["proposals_list"] = shown
res["agent_calls"] = read_jsonl(P.data / "logs" / "agent-calls.jsonl")
res["call_files"] = sorted(p.name for p in (P.data / "logs" / "agent-calls").glob("*")) if (P.data / "logs" / "agent-calls").exists() else []
(P.root / "preflight.json").write_text(json.dumps(res, indent=2), encoding="utf-8")
print(json.dumps({k: v for k, v in res.items() if k not in ("agent_calls",)}, indent=1)[:6000])
print("AGENT CALLS:")
for c in res["agent_calls"]:
    print(json.dumps(c))
