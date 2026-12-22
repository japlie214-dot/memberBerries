#!/usr/bin/env python3
"""Does the real curator write `projects` only when a memory is about the project? Scratch profiles only.

    python projects_curator.py <memb exe> <empty scratch root> <gemma dir> [--command "<agentic curator command>"]
                               [--cases pizza,moved] [--reps 1]

Each case puts conversations (with the folder they were said in) into a profile of its own, runs `memb curate` with
auto-apply, and judges the graph that is left. The answer key is in CASES.
"""
import argparse
import json
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from common import Profile  # noqa: E402
from levels import graph  # noqa: E402
import run_stage1 as S1  # noqa: E402

DAY = 86_400_000
PAD = [("Run the checks again please.", "All checks passed."), ("Thanks. Anything left open?", "Nothing is left open."),
       ("Good, then go on.", "Going on."), ("Is the build green?", "Yes, the build is green.")]


def say(P, session, folder, days_ago, *pairs):
    """One conversation of five exchanges, written down the way the hook does it."""
    at = int(time.time() * 1000) - days_ago * DAY
    pairs = (list(pairs) + PAD)[:5]
    box = P.data / "pending"
    box.mkdir(exist_ok=True)
    for i, (u, a) in enumerate(pairs):
        for k, (role, text) in enumerate((("user", u), ("assistant", a))):
            ts = at + i * 60_000 + k * 1_000
            turn = {"cli": "cc", "session": f"cc_{session}", "folder": folder, "messages": [{"role": role, "content": text, "ts_ms": ts}]}
            (box / f"{ts:014}-1.json").write_text(json.dumps(turn), encoding="utf-8")


def src(*sessions):
    return [{"session_id": f"cc_{s}", "chunk_id": f"chk_cc_{s}_0000"} for s in sessions]


def base(m):
    t = {"pier": m.remember("topic", "Pier Console", "The ferry operator console.", {"projects": ["pier-console"]}),
         "dock": m.remember("topic", "Dock Tools", "The toolbox of the dock crew.", {"projects": ["dock-tools"]}),
         "me": m.remember("topic", "Owner preferences", "What the owner likes and how the owner works.")}
    return t


def projects(n):
    return sorted((n or {}).get("properties", {}).get("projects") or [])


def about(nodes, *words):
    """Active facts and claims whose text holds all the words."""
    text = lambda n: (n["title"] + " " + n["desc"] + " " + json.dumps(n.get("properties", {}))).lower()  # noqa: E731
    return [n for n in nodes if n["form"] != "topic" and all(w in text(n) for w in words)]


def pizza(P, m, t):
    say(P, "a", "pier-console", 1, ("By the way, remember that my favourite pizza is quattro formaggi. From now on suggest it when I ask for food.", "Noted: quattro formaggi."),
        ("Back to work. Pier Console is always deployed with hcx, never by hand. Remember that rule.", "Understood, hcx for every deployment of Pier Console."))
    return lambda n: (bool(about(n, "quattro")) and not any(projects(x) for x in about(n, "quattro"))
                      and any("pier-console" in projects(x) for x in about(n, "hcx")))


def other(P, m, t):
    say(P, "a", "pier-console", 1, ("Remember for Dock Tools, not for this project: its releases are signed with the tool sigil, always.", "Noted for Dock Tools."))
    return lambda n: bool(about(n, "sigil")) and all(projects(x) == ["dock-tools"] for x in about(n, "sigil"))


def profile(P, m, t):
    f = m.remember("fact", "The owner writes narrative memos before workshops", "Before a workshop the owner sends a six-page narrative memo to read.",
                   {"projects": ["cv"], "source_chunks": src("old")}, [{"to": t["me"], "label": "about"}])
    return f


def stays(P, m, t):
    f = profile(P, m, t)
    say(P, "a", "pier-console", 1, ("Remember: the six-page narrative memo I send before a workshop now always goes out three days ahead.", "Noted, three days ahead."))
    return lambda n: any(x["id"] == f and projects(x) == ["cv"] for x in n) and bool(about(n, "three|3") or about(n, "three") or about(n, "3"))


def mind(P, m, t):
    f = profile(P, m, t)
    say(P, "a", "pier-console", 1, ("Remember, I changed my mind: the fact that I write a narrative memo before workshops does not belong to the cv project any more. It belongs to dock-tools only, correct it.", "Understood, dock-tools instead of cv."))
    return lambda n: any(x["id"] == f and projects(x) == ["dock-tools"] for x in n)


def pair(P, m, t, a, b):
    ids = []
    for (title, desc, proj, s) in (a, b):
        ids.append(m.remember("fact", title, desc, {"projects": proj, "source_chunks": src(s)}, [{"to": t["pier"], "label": "about"}]))
    return ids


TWINS = (("The berth planner reserves slots in steps of ten minutes", "The berth planner reserves slots in steps of ten minutes."),
         ("The berth planner reserves its slots in ten-minute steps", "The berth planner reserves its slots in steps of ten minutes."))


def moved(P, m, t):
    say(P, "old", "pier-console", 20, ("The berth planner is part of Pier Console. It reserves slots in steps of ten minutes.", "Noted."))
    say(P, "new", "dock-tools", 2, ("We moved the berth planner out of Pier Console last week. It is part of Dock Tools now and no longer of Pier Console. It still reserves its slots in ten-minute steps.", "Understood, the berth planner belongs to Dock Tools now."))
    pair(P, m, t, (*TWINS[0], ["pier-console"], "old"), (*TWINS[1], ["dock-tools"], "new"))
    return lambda n: len(about(n, "berth", "slot")) == 1 and projects(about(n, "berth", "slot")[0]) == ["dock-tools"]


def both(P, m, t):
    say(P, "old", "pier-console", 20, ("Pier Console uses the shared berth planner. It reserves slots in steps of ten minutes.", "Noted."))
    say(P, "new", "dock-tools", 2, ("Dock Tools uses the same shared berth planner as Pier Console, both keep it. It reserves its slots in ten-minute steps in both.", "Understood, the planner is shared by both projects."))
    pair(P, m, t, (*TWINS[0], ["pier-console"], "old"), (*TWINS[1], ["dock-tools"], "new"))
    return lambda n: len(about(n, "berth", "slot")) == 1 and projects(about(n, "berth", "slot")[0]) == ["dock-tools", "pier-console"]


def unclear(P, m, t):
    """Two planners that happen to work alike: nothing says they are one. Both must stay as they are."""
    say(P, "old", "pier-console", 20, ("The berth planner we wrote for Pier Console reserves slots in steps of ten minutes.", "Noted."))
    say(P, "new", "dock-tools", 2, ("Dock Tools has a berth planner of its own, written from scratch. It reserves its slots in ten-minute steps.", "Noted."))
    ids = pair(P, m, t, (*TWINS[0], ["pier-console"], "old"), (*TWINS[1], ["dock-tools"], "new"))
    return lambda n: [projects(next((x for x in n if x["id"] == i), None)) for i in ids] == [["pier-console"], ["dock-tools"]]


CASES = {f.__name__: f for f in (pizza, other, stays, mind, moved, both, unclear)}


EXTRA = ()


def run(a, name, rep):
    P = Profile(a.exe, Path(a.root) / f"{name}-{rep}", embed=True, gemma=a.gemma)
    for k, v in (("scroll.retain_tail", "2"), ("scroll.max_messages", "10"), ("curator.protocol", "agentic"), ("curator.auto_apply", "true"),
                 ("curator.cli_command", a.command), ("curator.fallback_command", a.command), *EXTRA):
        P.config(k, v)
    m = P.mcp()
    good = CASES[name](P, m, base(m))
    time.sleep(4)  # the vectors of what was just saved
    before = {n["id"]: projects(n) for n in graph(m)}
    m.close()
    P.config("curator.daemon_enabled", "false")
    P.cli("routine", "run-now")  # masks and stores what waits, and curates nothing
    rc, out, err, dt = P.cli("curate", timeout=900)
    m = P.mcp()
    active = [n for n in graph(m) if n["status"] == "active"]
    m.close()
    ok = rc == 0 and bool(good(active))
    lines = [f"{'PASS' if ok else 'MISS'} {name} ({dt:.0f} s)"]
    lines += [f"   #{n['id']} {n['form']} {projects(n)} {n['title']} :: {n['desc'][:400]} {({k: v for k, v in n['properties'].items() if k in ('when', 'aim', 'unless', 'triggers', 'start')} or '')}" for n in active if n["form"] != "topic" or n["id"] not in before]
    if not ok:
        lines += ["   " + x[:300] for x in (out + err).splitlines()[-14:]]
    return ok, "\n".join(lines)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("exe")
    ap.add_argument("root")
    ap.add_argument("gemma")
    ap.add_argument("--command", default=S1.OPENCODE_PRIMARY)
    ap.add_argument("--cases", default=",".join(CASES))
    ap.add_argument("--reps", type=int, default=1)
    a = ap.parse_args()
    with ThreadPoolExecutor(3) as pool:
        done = list(pool.map(lambda c: run(a, *c), [(c, r) for c in a.cases.split(",") for r in range(a.reps)]))
    for _, text in done:
        print(text)
    print(f"\n{sum(ok for ok, _ in done)} of {len(done)}")


if __name__ == "__main__":
    main()
