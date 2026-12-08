#!/usr/bin/env python3
"""Stage 0: does the `claude` CLI run headless with the memb plugin, against a scratch profile only?

    python claude_headless.py <memb.exe> <empty scratch dir> [--model claude-haiku-5-5]

Builds <scratch>/plugin from packages/cowork plus server/memb.exe, seeds a scratch profile through `memb mcp`, runs
`claude -p --plugin-dir <plugin> --setting-sources project --allowedTools <read tools>` with MEMB_DATA_DIR pointing at
the scratch profile, in stream-json so the init message (plugins, MCP servers, tools) and every tool call are recorded.
It never gives the model a write tool. Checks: the plugin's MCP server connects, the model calls search, the answer
carries the seeded fact, the UserPromptSubmit/Stop hooks captured a scroll in the scratch store, the real profile is not
the data dir of any call. Writes <scratch>/claude-headless.json.
"""
import argparse
import json
import shutil
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from common import Profile  # noqa: E402

ap = argparse.ArgumentParser()
ap.add_argument("exe")
ap.add_argument("scratch")
ap.add_argument("--model", default="claude-haiku-5-5")
a = ap.parse_args()

P = Profile(a.exe, a.scratch)
repo = Path(__file__).resolve().parents[2]
plugin = P.root / "plugin"
shutil.copytree(repo / "packages" / "cowork", plugin)
(plugin / "server").mkdir()
shutil.copy2(P.exe, plugin / "server" / "memb.exe")

m = P.mcp()
t = m.remember("topic", "Billing", "Invoices and the exporter")
m.remember("fact", "The billing exporter is owned by Rina Aldous", "Rina Aldous owns the Nimbus Harbor billing exporter; it runs nightly at 02:00 UTC.",
           props=None, edges=[{"to": t}])
m.close()

env = P.env()
env["MEMB_SCROLL_CAPTURE"] = "1"
question = ("Using only your memb memory search tool, find out who owns the Nimbus Harbor billing exporter and when it runs. "
            "Answer in one sentence, or say 'not in memory' if the search finds nothing.")
cmd = ["claude", "-p", question, "--model", a.model, "--plugin-dir", str(plugin), "--setting-sources", "project",
       "--allowedTools", "mcp__plugin_memb_memb__search,mcp__plugin_memb_memb__inspect,mcp__plugin_memb_memb__list_pockets",
       "--output-format", "stream-json", "--verbose", "--no-session-persistence", "--max-turns", "8"]
res = {"cmd": cmd[:3] + ["..."] + cmd[4:]}
t0 = time.time()
p = subprocess.run(cmd, capture_output=True, env=env, cwd=str(P.work), timeout=300)
res["seconds"] = round(time.time() - t0, 1)
res["rc"] = p.returncode
out = p.stdout.decode("utf-8", "replace")
res["stderr"] = p.stderr.decode("utf-8", "replace")[-800:]
events = []
for line in out.splitlines():
    try:
        events.append(json.loads(line))
    except Exception:
        pass
init = next((e for e in events if e.get("type") == "system" and e.get("subtype") == "init"), {})
res["init"] = {k: init.get(k) for k in ("model", "mcp_servers", "plugins", "permissionMode", "cwd")}
res["memb_tools_offered"] = sorted(x for x in init.get("tools", []) if "memb" in x)
calls = []
for e in events:
    if e.get("type") == "assistant":
        for c in e.get("message", {}).get("content", []):
            if c.get("type") == "tool_use":
                calls.append({"tool": c["name"], "input": c.get("input")})
res["tool_calls"] = calls
final = next((e for e in reversed(events) if e.get("type") == "result"), {})
res["result"] = {k: final.get(k) for k in ("subtype", "is_error", "result", "num_turns", "duration_ms", "total_cost_usd", "usage")}
rc, o, e, _ = P.cli("inspect", "session", "cc_" + str(init.get("session_id", "")))
res["scroll_for_session"] = {"rc": rc, "stdout_head": o[:400], "stderr": e[:200]}
rc, o, e, _ = P.cli("doctor")
res["doctor_head"] = (o + e)[:600]
# any session captured at all (hooks fired under -p)?
store_files = sorted(str(x.relative_to(P.data)) for x in P.data.rglob("*") if x.is_file())[:40]
res["scratch_files"] = store_files
(P.root / "claude-headless.json").write_text(json.dumps(res, indent=2), encoding="utf-8")
print(json.dumps(res, indent=1)[:7000])
