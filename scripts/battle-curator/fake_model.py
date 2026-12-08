#!/usr/bin/env python3
"""A fake curator model for the stage 0 probes: saves every prompt it is sent and answers like a model that defers.

Run as `curator.cli_command = "<python> <this file> <dump dir>"`. The command is split on whitespace, so the paths must
have no spaces. Summary prompts get a valid one-bullet summary; curation prompts get an empty array.
"""
import json
import sys
import time
from pathlib import Path

out = Path(sys.argv[1])
out.mkdir(parents=True, exist_ok=True)
prompt = sys.stdin.buffer.read().decode("utf-8", "replace")
n = len(list(out.glob("prompt-*.txt")))
step = "curate" if "Existing nodes (id form title)" in prompt else "summary"
(out / f"prompt-{n:03d}-{step}.txt").write_text(prompt, encoding="utf-8")
if step == "curate":
    sys.stdout.write("[]")
else:
    sys.stdout.write(json.dumps({"summary": ["a synthetic summary of the chunk"], "explicit_signal": "from now on" in prompt.split("CONVERSATION EXCERPT:", 1)[-1].lower()}))
