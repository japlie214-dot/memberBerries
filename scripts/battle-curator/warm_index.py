#!/usr/bin/env python3
"""Warm the vector index of a scratch profile: keep one memb mcp server alive and issue searches for a few minutes.
The doctor reports that the index is built by a running memb mcp in the background, and only while it runs.
Usage: warm_index.py <memb.exe> <profile root> [minutes]
"""
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from common import Profile  # noqa: E402

exe, root = sys.argv[1], Path(sys.argv[2]).resolve()
minutes = float(sys.argv[3]) if len(sys.argv) > 3 else 4.0
P = Profile(exe, root, embed=True)
m = P.mcp({"MEMB_EMBED_DISABLE": "0"})
end = time.time() + minutes * 60
n = 0
while time.time() < end:
    m.tool("search", {"query": "database read replica sizing vCPU"})
    m.tool("search", {"query": "nightly export retention"})
    n += 2
    time.sleep(10)
m.close()
print("warm done, searches", n, flush=True)
