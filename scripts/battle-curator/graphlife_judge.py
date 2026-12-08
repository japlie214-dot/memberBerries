#!/usr/bin/env python3
"""Graph-life readings for the judgement run's final graph, against the same null models the stage runner uses.
Reads judge-report.json (the graph from graph_of). Prints measured values, both nulls, closeness, and both verdicts.
"""
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import graphlife as G  # noqa: E402

report = Path(sys.argv[1])
r = json.loads(report.read_text(encoding="utf-8"))
nodes = {int(k): v for k, v in r["graph"].items()}
graph = {"nodes": nodes, "events": []}
n_topics = sum(1 for v in nodes.values() if v.get("form") == "topic")
n_leaves = len(nodes) - n_topics
gm = G.metrics(graph)
base = G.null_models(n_topics, max(10, n_leaves), seeds=30)
v = G.verdict(gm, base)
print(f"nodes {len(nodes)} topics {n_topics} leaves {n_leaves}")
print("measured n", gm.get("n"), "edges", gm.get("edges"))
for k in G.RULE_METRICS:
    print(f"{k}: measured={gm.get(k)} random={base['random'].get(k)} preferential={base['preferential'].get(k)} "
          f"sd={base['sd'].get(k)} verdict={v['metrics'].get(k)}")
print("literal fails question 2:", v["failed_question_2_literal"])
print("discriminating metrics:", v["discriminating_metrics"], "adjusted fails question 2:", v["failed_question_2_adjusted"])
for k in ("G8_multi_parent_facts", "G10_lcc_minus_topics", "G11_orphans", "G4_parent_oldness", "G3_age_vs_indeg"):
    print(k, "measured", gm.get(k), "random", base["random"].get(k), "preferential", base["preferential"].get(k))
