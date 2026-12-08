#!/usr/bin/env python3
"""Per-curate-run tool-call counts and the text of the agent's final message, read from exported opencode sessions.
Usage: count_runs.py <exports-dir> [--summary-out <file>]  (writes a compact per-run text summary if asked)
"""
import glob
import json
import os
import sys

exports = sys.argv[1]
summary_out = sys.argv[sys.argv.index("--summary-out") + 1] if "--summary-out" in sys.argv else None
rows = []
out = open(summary_out, "w", encoding="utf-8") if summary_out else None
for f in sorted(glob.glob(os.path.join(exports, "ses_*.json")), key=os.path.getmtime):
    d = json.load(open(f, encoding="utf-8"))
    msgs = d.get("messages", [])
    tools = [p.get("tool") for m in msgs for p in m.get("parts", []) if p.get("type") == "tool"]
    final = ""
    for m in msgs:
        for p in m.get("parts", []):
            if p.get("type") == "text" and m["info"].get("role") == "assistant":
                final = p.get("text", "")
    rows.append((os.path.basename(f)[:24], len(tools), sum(t.startswith("memb_search") for t in tools),
                 sum(t.startswith("memb_scroll") for t in tools), sum(t == "memb_withdraw" for t in tools),
                 sum(t == "memb_defer" for t in tools), sum(t == "memb_propose" for t in tools), final[:200]))
    if out:
        out.write(f"\n===== {os.path.basename(f)} tools={len(tools)}\n")
        for m in msgs:
            for p in m.get("parts", []):
                if p.get("type") == "tool":
                    st = p.get("state", {})
                    o = st.get("output", "")
                    o = o if isinstance(o, str) else json.dumps(o, ensure_ascii=False)
                    out.write(f"[tool {p.get('tool')}] in={json.dumps(st.get('input', {}), ensure_ascii=False)[:200]} out={o[:160]}\n")
                elif p.get("type") == "text":
                    out.write(f"[{m['info'].get('role')} text] {p.get('text', '')[:500]}\n")
                elif p.get("type") == "reasoning":
                    out.write(f"[reasoning] {p.get('text', '')[:400]}\n")
if out:
    out.close()
print("session tool_calls searches scroll_reads withdraw defer propose")
for r in rows:
    print(*r[:7])
print("total tool calls", sum(r[1] for r in rows), "runs", len(rows))
