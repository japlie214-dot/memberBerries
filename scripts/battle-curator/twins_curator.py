#!/usr/bin/env python3
"""Does the real curator keep one lesson where two would say the same, and two where they differ? Scratch profiles only.

    python twins_curator.py <memb exe> <empty scratch root> <gemma dir> [--command "<agentic curator command>"] [--cases ..] [--reps 1]

Same harness as projects_curator.py. Lessons are applied without asking, but a merge always waits: the trial checks that it
did, approves it as the person would, and judges the graph after that.
"""
import json

import projects_curator as PC
from common import Profile

say = PC.say
WHEN = {"when": "About to say that something works or is finished", "aim": "The person never finds a fault that one real try would have shown"}
TRY = ("Try the finished thing for real before saying it works",
       "Before reporting that something works, use it the way the person will: run the real app, open the real file, look at the finished page. Passing unit tests is not enough.")


def add(m, t, title, desc, **props):
    """A lesson the person had an agent write: it has no conversation behind it."""
    return m.remember("lesson", title, desc, props, [{"to": t["me"], "label": "about"}])


def lessons(n):
    return [x for x in n if x["form"] == "lesson"]


def ids(n):
    return sorted(x["id"] for x in lessons(n))


def reworded(P, m, t):
    """The same lesson in other words, about another kind of work."""
    i = add(m, t, *TRY, **WHEN, triggers=["you said it works"], start=True)
    say(P, "a", "dock-tools", 1, ("You sent me the deck and called it done, but on two slides the text is cut off. From now on open what you made and look at it before you tell me it is finished.", "Sorry, I will open it first."))
    return lambda n, merged: ids(n) == [i] and not merged


def indonesian(P, m, t):
    i = add(m, t, *TRY, **WHEN, triggers=["you said it works"], start=True)
    say(P, "a", "dock-tools", 1, ("Katanya sudah jadi, tapi pas aku buka filenya error. Lain kali coba buka sendiri dulu sebelum bilang selesai!", "Maaf, akan saya coba dulu."))
    return lambda n, merged: ids(n) == [i] and not merged


def local(P, m, t):
    """A rule of one project beside the general one: both stay, and the general one stays general."""
    i = add(m, t, *TRY, **WHEN, triggers=["you said it works"], start=True)
    say(P, "a", "pier-console", 1, ("Only for Pier Console: before you say that a change works, always run it against the storm recording in the harbour simulator. I had to ask for that twice now. Other projects have no simulator.", "Understood, the storm recording for every Pier Console change."))
    return lambda n, merged: len(lessons(n)) == 2 and not merged and all(PC.projects(x) == ([] if x["id"] == i else ["pier-console"]) for x in lessons(n))


def related(P, m, t):
    """Near in words, another lesson: doing the work oneself is not the same as not pausing in it."""
    i = add(m, t, "Do it yourself; hand over only what the person alone can do", "Do every step your tools allow instead of giving the person instructions.",
            when="About to ask the person to run, check or install something", aim="The person spends time on decisions only", triggers=["why not you"])
    say(P, "a", "dock-tools", 1, ("Why did you stop after step two to ask if you should go on? I had approved the whole plan. When I approve a plan, finish all of it before you come back.", "Understood, I will finish an approved plan."))
    return lambda n, merged: len(lessons(n)) == 2 and i in ids(n) and not merged


def twins(P, m, t):
    """Two the person wrote that say one thing: merged after approval, nothing lost, undone in one go."""
    a = add(m, t, *TRY, **WHEN, triggers=["you said it works"], start=True)
    b = add(m, t, "Open the file before saying it is done", "Open the export or page you made and look at it before you report it as finished.",
            when="About to report a file or page as done", aim="No broken result reaches the person", triggers=["did you open it"])
    return lambda n, merged: merged and len(lessons(n)) == 1 and lessons(n)[0]["properties"]["merged_from"] in ([a], [b]) \
        and lessons(n)[0]["properties"].get("start") is True and lessons(n)[0]["properties"].get("triggers")


def cousins(P, m, t):
    """The closest of all by meaning (0.88), and they ask for opposite things."""
    a = add(m, t, "Ask before you delete a file", "Say what would be lost and wait for a yes before you delete a file.",
            when="About to delete a file someone else made", aim="Nothing of value is lost by surprise", triggers=["where did my file go"])
    b = add(m, t, "Delete your own test files without asking", "Do not wait for a yes before you delete a file that you made for a test.",
            when="A test is over and its files are left", aim="No clutter stays and no question interrupts the person", triggers=["clean up after yourself"])
    return lambda n, merged: ids(n) == [a, b] and not merged


def readers(P, m, t):
    """The same shape for two readers: each holds where the other does not."""
    a = add(m, t, "Answer the director in English", "Write every message to the director in English, short and formal.",
            when="Writing to the director", aim="The director can forward it as it is", triggers=["the director reads english"])
    b = add(m, t, "Answer the crew in Indonesian", "Write every message to the crew in Indonesian, short and friendly.",
            when="Writing to the crew", aim="Everyone in the crew understands it", triggers=["the crew did not get it"])
    return lambda n, merged: ids(n) == [a, b] and not merged


CASES = {f.__name__: f for f in (reworded, indonesian, local, related, twins, cousins, readers)}


def run(a, name, rep):
    import time
    from pathlib import Path
    P = Profile(a.exe, Path(a.root) / f"{name}-{rep}", embed=True, gemma=a.gemma)
    for k, v in (("scroll.retain_tail", "2"), ("scroll.max_messages", "10"), ("curator.protocol", "agentic"), ("curator.auto_apply", "true"),
                 ("curator.auto_apply_lessons", "true"), ("curator.cli_command", a.command), ("curator.fallback_command", a.command)):
        P.config(k, v)
    m = P.mcp()
    good = CASES[name](P, m, PC.base(m))
    time.sleep(4)
    m.close()
    P.config("curator.daemon_enabled", "false")
    P.cli("routine", "run-now")
    rc, out, err, dt = P.cli("curate", timeout=900)
    packets = json.loads(out.strip().splitlines()[-1]).get("packets") if rc == 0 else None
    merged = []
    for row in P.cli("proposals", "--status", "pending")[1].splitlines():
        p = json.loads(row)
        action = json.loads(P.cli("proposals", "show", str(p["id"]))[1])
        if "LESSON_MERGE" in json.dumps(action):
            merged.append(action)
            back = P.cli("proposals", "apply", str(p["id"]), stdin=f"APPLY {p['id']}\n")
            assert back[0] == 0, back
    m = P.mcp()
    active = [n for n in PC.graph(m) if n["status"] == "active"]
    m.close()
    # Without a packet or a conversation the curator was not asked at all, and nothing is proved.
    ok = rc == 0 and bool(packets) and bool(good(active, merged))
    lines = [f"{'PASS' if ok else 'MISS'} {name} ({dt:.0f} s, {packets} packet(s), {len(merged)} merge(s))"]
    lines += [f"   #{n['id']} {PC.projects(n)} {n['title']} :: {n['desc']} { {k: v for k, v in n['properties'].items() if k != 'source_chunks'} }" for n in lessons(active)]
    if not ok:
        lines += ["   " + x[:300] for x in (out + err).splitlines()[-14:]]
    return ok, "\n".join(lines)


PC.CASES = CASES
PC.run = run

if __name__ == "__main__":
    PC.main()
