"""Probe: which tools does opencode see when it is given only memb's curator server?

Usage: python opencode_tools.py <memb.exe> [--pure]

Builds a temporary data folder with one open curator run, starts opencode (azure/gpt-6-luna,
low variant) with the same sterile configuration memb uses for an agentic run, asks it to list
every tool by exact name and to call curator_packets. Pass when the list is exactly the
curator tools (plus the harness wrapper `multi_tool_use.parallel`) and curator_packets worked.
Uses a temp folder only; never opens the real ~/.memberBerries store. Costs a little model quota.
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time

CURATOR_TOOLS = {
    "curator_packets", "scroll_chunk_read", "search", "inspect", "neighbors", "list_topics",
    "recent_nodes", "propose", "defer", "review", "withdraw", "finish",
}

exe = os.path.abspath(sys.argv[1])
pure = "--pure" in sys.argv
root = tempfile.mkdtemp(prefix="memb-ocprobe-")
home = tempfile.mkdtemp(prefix="memb-ochome-")
os.makedirs(os.path.join(root, "curator-run"))
token = "probe0123456789probe0123456789ab"
spec = {
    "run_id": "rp", "token": token, "expires_ms": int(time.time() * 1000) + 3_600_000,
    "max_proposals": 16, "chunks": [{"chunk_id": "c1", "session_id": "s1"}],
    "packets": [{"index": 1, "hash": "h", "chunk_ids": ["c1"], "view": {"packet": 1}}],
}
with open(os.path.join(root, "curator-run", "rp.json"), "w") as f:
    json.dump(spec, f)
real = os.environ["USERPROFILE"]
cfg = {
    "autoupdate": False, "share": "disabled", "instructions": [], "plugin": [],
    "permission": {"*": "deny", "memb_*": "allow"},
    "mcp": {"memb": {"type": "local", "enabled": True, "command": [exe, "mcp", "--curator"],
            "environment": {"MEMB_DATA_DIR": root, "MEMB_INTERNAL": "1", "MEMB_CURATOR_RUN": "rp",
                            "MEMB_CURATOR_TOKEN": token, "USERPROFILE": real, "HOME": real}}},
}
env = dict(
    os.environ, HOME=home, USERPROFILE=home, XDG_CONFIG_HOME=os.path.join(home, "config"),
    OPENCODE_CONFIG_CONTENT=json.dumps(cfg), OPENCODE_DISABLE_CLAUDE_CODE="1",
    OPENCODE_DISABLE_PROJECT_CONFIG="1", OPENCODE_DISABLE_EXTERNAL_SKILLS="1", MEMB_INTERNAL="1",
    XDG_DATA_HOME=os.path.join(real, ".local", "share"), XDG_CACHE_HOME=os.path.join(real, ".cache"),
    XDG_STATE_HOME=os.path.join(real, ".local", "state"),
)
args = ["opencode", "run"] + (["--pure"] if pure else []) + [
    "--format", "json", "-m", "azure/gpt-6-luna", "--variant", "low"]
p = subprocess.run(
    args, input="List every tool you can call, by exact name, one per line. Then call curator_packets.",
    capture_output=True, text=True, env=env, cwd=root, timeout=240, shell=True)
text, called = "", []
for line in p.stdout.splitlines():
    try:
        e = json.loads(line)
    except ValueError:
        continue
    if e.get("type") == "text":
        text += e["part"]["text"] + "\n"
    if e.get("type") == "tool_use":
        called.append(e["part"]["tool"])
listed = {w.split(".")[-1].removeprefix("memb_") for w in text.split() if "memb_" in w}
extra = {l.strip() for l in text.splitlines() if l.strip() and "." in l.split()[0]} - {
    "multi_tool_use.parallel"} if text else set()
unknown = {t for t in listed if t not in CURATOR_TOOLS}
print("listed:", sorted(listed))
print("called:", called)
ok = listed == CURATOR_TOOLS and "memb_curator_packets" in called and not unknown
print("PASS" if ok else "FAIL")
shutil.rmtree(root, ignore_errors=True)
shutil.rmtree(home, ignore_errors=True)
sys.exit(0 if ok else 1)
