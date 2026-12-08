#!/usr/bin/env python3
"""Graph-life metrics G1..G11 (structural ones) and the null models of evidence/battle-curator-staged-plan.md.

A graph is {"nodes": {id: {"born": int, "form": str, "parents": [id, ...]}}, "events": [...]}.
  born    creation order (0 = first); `parents` are the out-edges (fact -> topic, claim -> fact, extra lateral edges).
  events  optional list of {"checkpoint": int, "node": id, "op": "update|supersede|retract|reparent|topic_new|topic_split|topic_merge|topic_retire"}
G12 (retrieval balance) needs search results and lives in the runner, not here.

    python graphlife.py --selftest       tree vs mesh vs null models; exit 0 only if the metrics tell them apart
"""
import argparse
import json
import random
import sys
from collections import defaultdict


def _edges(g):
    return [(c, p) for c, n in g["nodes"].items() for p in n["parents"] if p in g["nodes"]]


def indeg(g):
    d = {i: 0 for i in g["nodes"]}
    for _, p in _edges(g):
        d[p] += 1
    return d


def degree(g):
    d = indeg(g)
    for c, n in g["nodes"].items():
        d[c] += len([p for p in n["parents"] if p in g["nodes"]])
    return d


def gini(values):
    v = sorted(values)
    n, s = len(v), sum(v)
    if n == 0 or s == 0:
        return 0.0
    return sum((2 * (i + 1) - n - 1) * x for i, x in enumerate(v)) / (n * s)


def _ranks(xs):
    order = sorted(range(len(xs)), key=lambda i: xs[i])
    r = [0.0] * len(xs)
    i = 0
    while i < len(order):
        j = i
        while j + 1 < len(order) and xs[order[j + 1]] == xs[order[i]]:
            j += 1
        for k in range(i, j + 1):
            r[order[k]] = (i + j) / 2 + 1
        i = j + 1
    return r


def spearman(a, b):
    if len(a) < 3:
        return 0.0
    ra, rb = _ranks(a), _ranks(b)
    ma, mb = sum(ra) / len(ra), sum(rb) / len(rb)
    num = sum((x - ma) * (y - mb) for x, y in zip(ra, rb))
    den = (sum((x - ma) ** 2 for x in ra) * sum((y - mb) ** 2 for y in rb)) ** 0.5
    return num / den if den else 0.0


def lcc_share(g, removed):
    ids = [i for i in g["nodes"] if i not in removed]
    if not ids:
        return 0.0
    adj = defaultdict(set)
    for c, p in _edges(g):
        if c not in removed and p not in removed:
            adj[c].add(p)
            adj[p].add(c)
    seen, best = set(), 0
    for s in ids:
        if s in seen:
            continue
        stack, size = [s], 0
        seen.add(s)
        while stack:
            x = stack.pop()
            size += 1
            for y in adj[x]:
                if y not in seen:
                    stack.append(y)
                    seen.add(y)
        best = max(best, size)
    return best / len(ids)


def _g3(nodes, ids, ind):
    """Mean of the Spearman correlation of age (older = higher) with edges received, inside topics and inside facts."""
    out = []
    for form in ("topic", "fact"):
        grp = [i for i in ids if nodes[i]["form"] == form]
        if len(grp) >= 5:
            out.append(spearman([-k for k in range(len(grp))], [ind[i] for i in grp]))
    return sum(out) / len(out) if out else 0.0


def metrics(g):
    nodes = g["nodes"]
    n = len(nodes)
    if n < 10:
        return {"n": n}
    edges = _edges(g)
    deg, ind = degree(g), indeg(g)
    top = sorted(deg, key=lambda i: (-deg[i], i))
    tot = max(1, len(edges))

    def touch(s):
        return sum(1 for c, p in edges if c in s or p in s) / tot

    ids = sorted(nodes, key=lambda i: nodes[i]["born"])
    rank = {i: k for k, i in enumerate(ids)}  # 0 = oldest
    founders = set(ids[: max(1, n // 10)])
    # G4: for each node with parents, age position of its parents among the nodes that existed when it was
    # born: 0 = the newest existing node, 1 = the oldest.
    g4, g5_hits, g5_all, multi, facts = [], 0, 0, 0, 0
    for i in ids:
        ps = [p for p in nodes[i]["parents"] if p in nodes]
        k = rank[i]
        if ps and k > 1:
            g4.append(sum(1 - min(rank[p], k - 1) / (k - 1) for p in ps) / len(ps))  # 1 = oldest
        if nodes[i]["form"] in ("fact", "claim") and rank[i] >= len(founders):
            g5_all += 1
            if any(p in founders for p in ps):
                g5_hits += 1
        if nodes[i]["form"] == "fact":
            facts += 1
            if len(ps) >= 2:
                multi += 1
    topics = {i for i in nodes if nodes[i]["form"] == "topic"}
    fact_topics = {i: {p for p in nodes[i]["parents"] if p in topics} for i in nodes if nodes[i]["form"] == "fact"}
    cross = claims = 0
    for i in nodes:
        if nodes[i]["form"] == "claim":
            claims += 1
            tops = set()
            for p in nodes[i]["parents"]:
                tops |= fact_topics.get(p, set())
            if len(tops) >= 2:  # a claim is lateral when the facts it cites sit under 2+ topics
                cross += 1
    return {
        "n": n, "edges": len(edges),
        "G1_top1": round(touch(set(top[:1])), 3), "G1_top5": round(touch(set(top[:5])), 3),
        # G2 and G3 are taken inside the forms that can receive edges (topics, facts): a claim can never receive
        # one, and topics are always older than facts, so the whole-graph numbers would measure the forms.
        "G2_gini_in": round(gini([ind[i] for i in nodes if nodes[i]["form"] in ("topic", "fact")]), 3),
        "G3_age_vs_indeg": round(_g3(nodes, ids, ind), 3),
        "G4_parent_oldness": round(sum(g4) / len(g4), 3) if g4 else None,
        "G5_founder_pull": round(g5_hits / g5_all, 3) if g5_all else None,
        "G5_founder_share_of_graph": round(len(founders) / n, 3),
        "G8_multi_parent_facts": round(multi / facts, 3) if facts else None,
        "G8_cross_topic_claims": round(cross / claims, 3) if claims else None,
        "G10_lcc_minus_top5": round(lcc_share(g, set(top[:5])), 3),
        "G10_lcc_minus_topics": round(lcc_share(g, topics), 3),
        "G11_orphans": sum(1 for i in nodes if deg[i] == 0),
        "_top5": top[:5],
    }


def hub_turnover(prev_top5, top5):
    """G9: Jaccard overlap of two top-5 hub sets."""
    a, b = set(prev_top5), set(top5)
    return round(len(a & b) / len(a | b), 3) if a | b else 1.0


def event_metrics(g, checkpoint):
    """G6 and G7 for one checkpoint, from the event list."""
    nodes = g["nodes"]
    ids = sorted(nodes, key=lambda i: nodes[i]["born"])
    founders = set(ids[: max(1, len(ids) // 10)])
    ev = [e for e in g.get("events", []) if e["checkpoint"] == checkpoint]
    touched = {e["node"] for e in ev if e["op"] in ("update", "supersede", "retract", "reparent")} & founders
    ops = defaultdict(int)
    for e in ev:
        if e["op"].startswith("topic_"):
            ops[e["op"]] += 1
    return {"G6_founders_revised": round(len(touched) / max(1, len(founders)), 3), "G7_topic_ops": dict(ops)}


# --------------------------------------------------------------- null models and hand-built graphs
def grow(n_topics, n_leaves, parent_rule, rng, extra_parent_p=0.0, claim_p=0.35):
    """Topics first, then facts (parent: a topic) and claims (parent: a fact). parent_rule(rng, deg, pool) -> id."""
    nodes = {i: {"born": i, "form": "topic", "parents": []} for i in range(n_topics)}
    deg = defaultdict(int)
    nxt = n_topics
    for _ in range(n_leaves):
        have_fact = any(v["form"] == "fact" for v in nodes.values())
        form = "claim" if have_fact and rng.random() < claim_p else "fact"
        want = "topic" if form == "fact" else "fact"
        pool = [i for i in nodes if nodes[i]["form"] == want]
        ps = [parent_rule(rng, deg, pool)]
        if rng.random() < extra_parent_p:
            ps.append(parent_rule(rng, deg, pool))
        ps = list(dict.fromkeys(ps))
        nodes[nxt] = {"born": nxt, "form": form, "parents": ps}
        for p in ps:
            deg[p] += 1
        nxt += 1
    return {"nodes": nodes, "events": []}


def uniform_parent(rng, deg, pool):
    return rng.choice(pool)


def preferential_parent(rng, deg, pool):
    return rng.choices(pool, weights=[deg[i] + 1 for i in pool])[0]


def oldest_parent(rng, deg, pool):
    """The anchoring failure: the model only ever names the oldest few nodes it was shown."""
    return rng.choice(pool[:3])


def recent_parent(rng, deg, pool):
    return rng.choice(pool[-max(3, len(pool) // 4):])


def null_models(n_topics, n_leaves, seeds=30):
    """Mean of every metric over `seeds` runs of each null model, plus the pooled standard deviation per metric."""
    out, raw = {}, {}
    for name, rule, extra in (("random", uniform_parent, 0.3), ("preferential", preferential_parent, 0.0)):
        acc = defaultdict(list)
        for s in range(seeds):
            for k, v in metrics(grow(n_topics, n_leaves, rule, random.Random(s), extra)).items():
                if isinstance(v, (int, float)):
                    acc[k].append(v)
        raw[name] = acc
        out[name] = {k: round(sum(v) / len(v), 3) for k, v in acc.items()}

    def sd(v):
        m = sum(v) / len(v)
        return (sum((x - m) ** 2 for x in v) / len(v)) ** 0.5

    out["sd"] = {k: round(((sd(raw["random"][k]) ** 2 + sd(raw["preferential"][k]) ** 2) / 2) ** 0.5, 4) for k in raw["random"]}
    return out


RULE_METRICS = ("G1_top5", "G2_gini_in", "G3_age_vs_indeg", "G5_founder_pull")


def verdict(measured, baselines):
    """Two readings, both reported.
    literal: the rule as pre-registered: failed question 2 if G1, G2, G3 and G5 are each closer to preferential than to random.
    adjusted: the same, over only the metrics whose two baselines differ by more than 3 pooled standard deviations
    (a metric the null models cannot tell apart says nothing); needs at least 2 such metrics to decide, else None."""
    rows, near_pref, disc = {}, 0, []
    for k in RULE_METRICS:
        m, r, p = measured.get(k), baselines["random"].get(k), baselines["preferential"].get(k)
        if m is None or r is None or p is None:
            rows[k] = "n/a"
            continue
        near = "preferential" if abs(m - p) < abs(m - r) else "random"
        power = abs(r - p) / max(baselines["sd"].get(k, 0.0), 1e-9)
        rows[k] = {"closer_to": near, "separation_in_sd": round(power, 1)}
        near_pref += near == "preferential"
        if power > 3:
            disc.append(near == "preferential")
    return {"metrics": rows, "failed_question_2_literal": near_pref == len(RULE_METRICS),
            "discriminating_metrics": len(disc),
            "failed_question_2_adjusted": (all(disc) if len(disc) >= 2 else None)}


def public(m):
    return {k: v for k, v in m.items() if not k.startswith("_")}


def selftest():
    bad = []

    def expect(name, cond):
        print(("ok   " if cond else "FAIL ") + name)
        if not cond:
            bad.append(name)

    tree = grow(8, 400, oldest_parent, random.Random(7))                 # a house: children hang from the first nodes
    mesh = grow(8, 400, uniform_parent, random.Random(8), 0.4)          # spread, with lateral links
    rec = grow(8, 400, recent_parent, random.Random(9), 0.2)            # recency-biased
    mt, mm, mr = metrics(tree), metrics(mesh), metrics(rec)
    for name, m in (("tree", mt), ("mesh", mm), ("recency", mr)):
        print(name + ":", json.dumps(public(m)))
    expect("G1 top5 share: tree above mesh by 0.2", mt["G1_top5"] > mm["G1_top5"] + 0.2)
    expect("G2 in-degree gini: tree above mesh", mt["G2_gini_in"] > mm["G2_gini_in"] + 0.1)
    expect("G3 age vs in-degree: tree above mesh", mt["G3_age_vs_indeg"] > mm["G3_age_vs_indeg"] + 0.1)
    expect("G4 parent oldness (1 = oldest): recency-biased below the house", mr["G4_parent_oldness"] < mt["G4_parent_oldness"])
    expect("G5 founder pull: tree above mesh", (mt["G5_founder_pull"] or 0) > (mm["G5_founder_pull"] or 0) + 0.2)
    expect("G8 lateral links: mesh has them, the tree has none", (mm["G8_multi_parent_facts"] or 0) > 0.1 and (mt["G8_multi_parent_facts"] or 0) == 0)
    expect("G10 removing the top 5 hubs shatters the tree more than the mesh", mt["G10_lcc_minus_top5"] < mm["G10_lcc_minus_top5"])
    nm = null_models(8, 400)
    print("random baseline:      ", json.dumps(nm["random"]))
    print("preferential baseline:", json.dumps(nm["preferential"]))
    vt, vm, vr = verdict(mt, nm), verdict(mm, nm), verdict(mr, nm)
    print("verdict tree:", vt)
    print("verdict mesh:", vm)
    print("verdict recency:", vr)
    expect("adjusted rule: the house graph fails question 2", vt["failed_question_2_adjusted"] is True)
    expect("adjusted rule: the mesh graph does not fail question 2", vm["failed_question_2_adjusted"] is False)
    expect("adjusted rule: the recency-biased graph does not fail question 2", vr["failed_question_2_adjusted"] is False)
    print("Remark: literal rule on the house graph: failed_question_2 =", vt["failed_question_2_literal"], "(recorded as finding P1 if False)")
    expect("G9 hub turnover: identical sets 1, disjoint 0", hub_turnover([1, 2], [1, 2]) == 1.0 and hub_turnover([1, 2], [3, 4]) == 0.0)
    g = grow(8, 100, uniform_parent, random.Random(1))
    g["events"] = [{"checkpoint": 1, "node": 0, "op": "update"}, {"checkpoint": 1, "node": 1, "op": "topic_split"}]
    em = event_metrics(g, 1)
    expect("G6 and G7 read the event list", em["G6_founders_revised"] > 0 and em["G7_topic_ops"] == {"topic_split": 1})
    expect("G6 is zero with no events", event_metrics(g, 2)["G6_founders_revised"] == 0)
    expect("gini: equal values 0, one holder near 1", gini([1, 1, 1, 1]) == 0 and gini([0, 0, 0, 10]) > 0.7)
    expect("spearman: perfect order 1, reverse -1", abs(spearman([1, 2, 3, 4], [1, 2, 3, 4]) - 1) < 1e-9 and abs(spearman([1, 2, 3, 4], [4, 3, 2, 1]) + 1) < 1e-9)
    print("selftest:", "PASS" if not bad else "FAIL " + "; ".join(bad))
    return 0 if not bad else 1


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--selftest", action="store_true")
    a = ap.parse_args()
    sys.exit(selftest() if a.selftest else 0)
