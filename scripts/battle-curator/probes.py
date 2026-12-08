#!/usr/bin/env python3
"""Stage 0 code probes (plan section 5.3), run against a real memb program and a scratch profile, with a fake model.

    python probes.py <memb.exe> <empty scratch dir>

P1  catalog order and cap: 300 active nodes, then a curation prompt is dumped; which node ids does the model see?
P2  one lone chunk with no directive and nothing related: does it ever reach the model?
P3  packet selection under the 96 KiB limit: how many packets fit, what is left staged, does the same one starve?
P4  per-run caps: chunks per run, summaries per run, proposals per run (read from the program's own constants).
Results are printed as JSON and written to <scratch>/probes.json.
"""
import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from common import Profile  # noqa: E402

exe, scratch = sys.argv[1], sys.argv[2]
P = Profile(exe, scratch)
dump = P.root / "dump"
fake = f"{sys.executable} {Path(__file__).parent / 'fake_model.py'} {dump}"
assert " " not in str(Path(__file__).parent / "fake_model.py") and " " not in str(dump), "paths must have no spaces"
P.config("curator.cli_command", fake)
P.config("curator.fallback_command", fake)
P.config("scroll.retain_tail", "2")
P.config("scroll.max_messages", "10")
res = {}

# ---- P1: 300 active nodes, 12 topics, facts about them, ids 1..300
m = P.mcp()
topics = [m.remember("topic", f"Topic {i:02d} area") for i in range(12)]
ids = list(topics)
for k in range(300 - 12):
    ids.append(m.remember("fact", f"Fact {k:03d} about thing {k}", f"Description {k}.", edges=[{"to": topics[k % 12]}]))
m.close()
assert ids == list(range(1, 301)), ids[:5]

# a session whose first prompt is a standing directive, so a packet forms with no embeddings (rule 3)
turns = [("From now on, always run the release gate before tagging a release. This is a team rule.", "Understood, I will run the release gate before every tag.")]
turns += [(f"synthetic question {i} about the release gate and tags", f"synthetic answer {i}") for i in range(1, 6)]
P.session("p1", turns)
rc, o, e, dt = P.cli("curate")
res["P1_curate_rc"] = rc
res["P1_curate_stderr"] = e[-600:]
cur = sorted(dump.glob("prompt-*-curate.txt"))
res["P1_curation_prompts"] = len(cur)
if cur:
    text = cur[-1].read_text(encoding="utf-8")
    listed = [int(x) for x in re.findall(r"^(\d+) (?:topic|fact|claim) ", text, re.M)]
    res["P1_nodes_active"] = 300
    res["P1_nodes_listed"] = len(listed)
    res["P1_first_id_listed"] = min(listed) if listed else None
    res["P1_last_id_listed"] = max(listed) if listed else None
    res["P1_newest_100_listed"] = sum(1 for i in listed if i > 200)
    res["P1_listed_are_the_oldest"] = listed == list(range(1, len(listed) + 1))
    res["P1_prompt_bytes"] = len(text.encode("utf-8"))
    (P.root / "p1-prompt-300-nodes.txt").write_text(text, encoding="utf-8")
else:
    res["P1_remark"] = "no curation prompt was dumped (no packet formed): see P2"

# ---- P2: a lone chunk, no directive, no related node (no embeddings): never judged?
before = len(list(dump.glob("prompt-*-curate.txt")))
P.session("p2", [(f"Our invoice export job runs at 02:00 UTC every night, turn {i}.", f"Noted, turn {i}.") for i in range(6)])
rc2, o2, e2, _ = P.cli("curate", "--dry-run")
res["P2_dry_run"] = (o2 + e2)[-500:]
rc3, o3, e3, _ = P.cli("curate")
after = len(list(dump.glob("prompt-*-curate.txt")))
res["P2_curation_prompts_after_lone_chunk"] = after - before
res["P2_stderr"] = e3[-500:]

# ---- P3: many directive-bearing sessions: how many fit one prompt, what is left?
for s in range(40):
    big = "x" * 9000
    P.session(f"p3s{s}", [(f"From now on, always rule number {s} applies to every release. {big}", "ok")] + [(f"filler {i}", "ok") for i in range(1, 6)])
rc4, o4, e4, _ = P.cli("curate")
res["P3_stderr"] = e4[-700:]
cur = sorted(dump.glob("prompt-*-curate.txt"))
if cur:
    t = cur[-1].read_text(encoding="utf-8")
    res["P3_prompt_bytes"] = len(t.encode("utf-8"))
    res["P3_packets_in_prompt"] = len(re.findall(r"^=== packet \d+", t, re.M))
rc5, o5, e5, _ = P.cli("curate", "--dry-run")
res["P3_dry_run_after"] = (o5 + e5)[-500:]

# ---- P4: the constants
src = Path(__file__).resolve().parents[2] / "crates"
consts = {}
for f, names in ((src / "memb-curator/src/backend.rs", ["MAX_PROPOSALS_PER_RUN", "MAX_PROMPT_BYTES", "MAX_NODE_LINES"]),
                 (src / "memb/src/curate.rs", ["MAX_CHUNKS_PER_RUN", "MAX_SUMMARIES_PER_RUN"]),
                 (src / "memb-curator/src/packets.rs", ["MAX_CHUNKS_PER_PACKET", "MAX_RELATED_NODES", "MAX_NODE_DESC_CHARS"])):
    txt = f.read_text(encoding="utf-8")
    for n in names:
        mm = re.search(rf"const {n}: \w+ = ([^;]+);", txt)
        consts[n] = mm.group(1) if mm else None
res["P4_constants"] = consts
(P.root / "probes.json").write_text(json.dumps(res, indent=2), encoding="utf-8")
print(json.dumps(res, indent=2))
