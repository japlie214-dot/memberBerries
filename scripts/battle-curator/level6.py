#!/usr/bin/env python3
"""Level 6: curate the waiting evidence of a COPY of a real data folder and print what the agent did.

    python level6.py <memb exe> <copied data folder> <fresh work folder> <gemma dir>

The copy is copied once more, so the same evidence can be curated again by another build. It sends the waiting
conversation text to the model chain of the copied config.toml, as the daemon would.
"""
import json
import re
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from common import BASE, TASK  # noqa: E402

exe, source, work, gemma = sys.argv[1:5]
work = Path(work).resolve()
assert ".memberberries" not in str(work).lower() and ".memberberries" not in str(Path(source).resolve()).lower()
shutil.copytree(source, work)
env = dict(BASE)
env.update({"MEMB_DATA_DIR": str(work), "MEMB_NO_FIRST_RUN": "1", "MEMB_NO_TASK_SETUP": "1", "MEMB_NO_TASK_START": "1",
            "MEMB_DAEMON_TASK_NAME": TASK, "MEMB_SCROLL_CAPTURE": "1", "MEMB_GEMMA_MODEL_DIR": gemma, "MEMB_EMBED_MRL_DIM": "256"})
p = subprocess.run([exe, "curate"], env=env, capture_output=True, timeout=1500)
print("exit", p.returncode, p.stdout.decode("utf-8", "replace")[:600])
if p.returncode:
    print(p.stderr.decode("utf-8", "replace")[-1500:])
log = (work / "logs" / "agent-calls.jsonl").read_text(encoding="utf-8")
session = re.findall(r"opencode export (ses_\w+)", log)[-1]
tool = shutil.which("opencode")
text = subprocess.run(["cmd", "/c", tool, "export", session], capture_output=True, timeout=90).stdout.decode("utf-8", "replace")
for i, m in enumerate(json.loads(text[text.index("{"):])["messages"]):
    for part in m["parts"]:
        if part.get("type") != "tool":
            continue
        s, name = part["state"], part["tool"].replace("memb_", "")
        out = str(s.get("output") or s.get("error") or "")
        given = json.dumps(s["input"], ensure_ascii=False)
        if name in ("propose", "defer", "finish"):
            print(i, name, given[:650], "=>", out[:170])
        else:
            rest = re.search(r'"next_offset":\w+', out)
            print(i, name, given[:130], len(out), rest.group(0) if rest else "")
