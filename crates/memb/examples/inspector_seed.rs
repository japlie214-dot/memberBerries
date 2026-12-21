//! Fills an empty folder with invented memories, scrolls, proposals and curator runs, so the
//! Inspector can be looked at without a real store:
//! `cargo run -p memb --example inspector_seed -- <empty folder>`.
use memb_core::{edges_to, Draft, Form, NodePatch};
use memb_curator::ledger;
use memb_scroll::Role;
use memb_store::{Store, NODES_TABLE, REVISIONS_TABLE};
use redb::ReadableTable;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;

const HOUR: u64 = 3_600_000;
const DAY: u64 = 24 * HOUR;

const TOPICS: [(&str, &str); 7] = [
    (
        "Tidewater routing engine",
        "The service that plans ferry and van routes for the Tidewater island grocer.",
    ),
    (
        "Release habits",
        "How this team ships: what must be true before a tag, and who decides.",
    ),
    (
        "Harbour data feed",
        "Tide heights and berth times, read from the harbour office every ten minutes.",
    ),
    (
        "Owner preferences",
        "How the owner likes answers, reviews and commits.",
    ),
    (
        "Driver handheld",
        "The small app that drivers carry. It must work without a signal.",
    ),
    (
        "Cold chain",
        "Rules for chilled crates between the depot and the pier.",
    ),
    (
        "Build and test machines",
        "Where things build, and what breaks there.",
    ),
];

/// (topic, title, text)
const FACTS: [(usize, &str, &str); 26] = [
    (0, "Routes are planned in half-hour slots", "The planner rounds every departure to a half-hour slot. Anything finer made the ferry crews ignore the plan."),
    (0, "A route may never cross two low tides", "The shallow pier at Gull Point closes around low tide, so a plan that spans two of them is refused, not repaired."),
    (0, "Planner falls back to yesterday's plan", "If solving takes more than 40 seconds the planner publishes yesterday's plan and marks it stale."),
    (0, "Van capacity is counted in crates", "Weight was tried and dropped. Crates are what the loaders count."),
    (0, "The solver seed is fixed per day", "Two runs on the same day give the same plan, which keeps reviews and reruns comparable."),
    (0, "Sunday has a separate timetable", "Sunday sailings come from their own table and are not a variant of Saturday."),
    (1, "Tags need a green smoke test", "A version tag is only made after the packaged build has passed the smoke test on a clean machine."),
    (1, "Changelog before version bump", "The changelog entry is written first; the version bump commit refers to it."),
    (1, "No releases after Thursday noon", "A bad Friday release once left the Saturday ferries without a plan."),
    (2, "The harbour feed uses local time", "Times arrive without an offset. They are local time, including in summer."),
    (2, "Tide heights are in decimetres", "Easy to misread as centimetres. The importer converts once, at the edge."),
    (2, "The feed repeats old berths", "A cancelled berth stays in the feed for a day with an empty vessel name."),
    (2, "Feed outages last about six minutes", "Most gaps end within six minutes, so the alert waits for twelve."),
    (3, "Prefers the plain answer first", "Lead with the result, then the reasoning. Skip the recap of the question."),
    (3, "Wants to approve anything that leaves the machine", "Pushes, releases and messages are confirmed first, each time."),
    (3, "Small commits, one idea each", "Reviews commit by commit and asks for a split when a commit does two things."),
    (4, "The handheld syncs on the ferry", "The only dependable signal is the ferry's own network, so the sync is planned around boarding."),
    (4, "Signatures are stored before upload", "A delivery signature is written to disk first. An upload that fails never loses it."),
    (4, "Text size follows the sunlight setting", "Outdoor mode raises contrast and type size together."),
    (4, "Old handhelds stop at Android 11", "Nine of the thirty-one devices cannot go further."),
    (5, "Chilled crates leave last", "They are loaded last and unloaded first, which overrides the shortest route."),
    (5, "Four hours is the limit outside the fridge", "Counted from the depot door, not from departure."),
    (5, "Probe readings arrive in pairs", "The second reading of a pair is the one to trust."),
    (6, "Windows builds need long paths on", "The vendored solver has a deep folder tree that fails without long path support."),
    (6, "The solver test is flaky under load", "It passes alone. With eight jobs running it misses its own time limit."),
    (6, "Cold builds take eleven minutes", "Warm builds take under one, so the cache key must not include the date."),
];

/// (facts, title, text)
const CLAIMS: [(&[usize], &str, &str); 21] = [
    (&[0, 4], "Keep the half-hour slots", "Decided after the spring trial. Revisit only if the ferry operator changes its boarding rules."),
    (&[1], "Refuse, do not repair, a two-tide plan", "A repaired plan looked valid and stranded a van. An explicit refusal is safer."),
    (&[2], "Show the stale mark on the handheld", "Drivers asked for it twice. They would rather know the plan is old."),
    (&[3, 20], "Chilled crates count as one and a half", "A chilled crate takes the space of about one and a half plain crates."),
    (&[5], "Generate the Sunday table by hand", "It changes twice a year. An importer is not worth its upkeep."),
    (&[6, 24], "Run the smoke test without parallel jobs", "The solver test only fails under load, so the release check runs it alone."),
    (&[7], "Link each changelog line to its ticket", "Asked for in the last two release reviews."),
    (&[8], "Freeze starts on Thursday at noon", "Covers the planner and the handheld. The website may still ship."),
    (&[9], "Convert feed times at the importer only", "Two places converted them once and the plan was an hour off."),
    (&[10], "Name the unit in every tide field", "tide_dm, never tide. Adopted after the August misreading."),
    (&[12], "Raise the feed alert to twelve minutes", "Cut false alarms from nine a week to one."),
    (&[13], "Start replies with the outcome", "One sentence, then details only where they change a decision."),
    (&[14, 8], "Ask again before every push", "Approval for one push does not cover the next."),
    (&[15], "Split mixed commits before review", "Formatting goes in its own commit."),
    (&[16, 17], "Queue signatures until boarding", "Uploading on the pier drained batteries without getting through."),
    (&[18], "Outdoor mode is on by default", "Most deliveries happen in daylight."),
    (&[19], "Keep Android 11 support through next year", "Replacing nine devices is not in this year's budget."),
    (&[21], "Warn the driver at three and a half hours", "Leaves time to reach the nearest cold store."),
    (&[22], "Drop the first probe reading", "It still carries the temperature of the previous crate."),
    (&[23], "Turn on long paths in the setup script", "New machines failed on their first build without it."),
    (&[25], "Cache key uses the lockfile hash", "The date in the old key made every morning a cold build."),
];

const TALK: [(&str, &str); 9] = [
    ("The plan for tomorrow has van 3 crossing two low tides at Gull Point. Why was that not refused?",
     "It was planned before the new tide table arrived. The check ran against the old table, where only one low tide fell inside the route.\n\nI re-ran it with today's table and the planner refuses it, as it should:\n\n```\nroute 3  REFUSED  crosses low tide 05:40 and 17:55 at Gull Point\nroute 4  ok       2 stops, 31 crates\n```\n\nThe gap is that a new tide table does not trigger a new check of plans that are already published."),
    ("Then it should. When a table arrives, check every published plan again.",
     "Agreed. I will add that to the importer, after the conversion step, so it uses local time and decimetres that are already corrected.\n\nOne question I can settle myself: a plan that fails the second check is marked refused and the previous plan stays published as stale."),
    ("Yes, and the driver must see the stale mark.",
     "The handheld already shows it for slow solves. I will reuse the same mark and add the reason under it."),
    ("How long would the check take for all plans?",
     "About 80 milliseconds for the 14 plans of a normal day. The slow part is the solver, and this does not call it."),
    ("Good. Write the test first.",
     "The test is in place and fails for the right reason:\n\n```rust\n#[test]\nfn a_new_tide_table_rechecks_published_plans() {\n    let day = Day::with_plan(route(\"Gull Point\", 4..19));\n    day.import(table(&[low(\"05:40\"), low(\"17:55\")]));\n    assert_eq!(day.published().state, State::Stale);\n}\n```"),
    ("And chilled crates?",
     "Unchanged. They are still loaded last. The check only looks at times and piers."),
    ("Please keep commits small for this one.",
     "Three commits: the test, the importer change, and the text on the handheld."),
    ("Do not push yet, I want to read it first.",
     "Nothing is pushed. The three commits are on the branch, ready to read in order."),
    ("What is left?",
     "Only the text on the handheld. Proposed wording: \"Yesterday's plan. Tide times changed.\""),
];

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

/// Rewrites the JSON rows of a table, so that invented data can have a past.
macro_rules! backdate {
    ($db:expr, $table:expr, $key:ty, $as:ident, $f:expr) => {{
        let w = $db.begin_write().map_err(|e| e.to_string())?;
        {
            let mut t = w.open_table($table).map_err(|e| e.to_string())?;
            let mut rows: Vec<($key, Value)> = Vec::new();
            for row in t.iter().map_err(|e| e.to_string())? {
                let (k, v) = row.map_err(|e| e.to_string())?;
                let mut value: Value =
                    serde_json::from_slice(v.value()).map_err(|e| e.to_string())?;
                $f(&mut value);
                rows.push((k.value().into(), value));
            }
            for (k, v) in &rows {
                let bytes = serde_json::to_vec(v).map_err(|e| e.to_string())?;
                t.insert(k.$as(), bytes.as_slice())
                    .map_err(|e| e.to_string())?;
            }
        }
        w.commit().map_err(|e| e.to_string())?;
    }};
}

/// How long ago node `id` was made: the first ones two weeks ago, the last ones today.
fn age(id: u64) -> u64 {
    let step = [13, 13, 12, 11, 11, 9, 8, 8, 6, 5, 4, 4, 2, 1, 0];
    step[((id.saturating_sub(1)) * step.len() as u64 / 56).min(14) as usize] * DAY
        + (id * 37 % 11) * HOUR / 3
}

fn main() -> Result<(), String> {
    let root = std::env::args()
        .nth(1)
        .ok_or("usage: inspector_seed <empty folder>")?;
    let root = Path::new(&root);
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    if std::fs::read_dir(root)
        .map_err(|e| e.to_string())?
        .next()
        .is_some()
    {
        return Err("the folder is not empty; this only fills a new one".into());
    }
    std::env::set_var("MEMB_EMBED_DISABLE", "1");
    let store = Store::open(root)?;
    let now = now();

    let add = |title: &str, desc: &str, form: Form, to: &[u64], props: &[(&str, Value)]| {
        store
            .remember(Draft {
                title: title.into(),
                desc: desc.into(),
                form,
                edges: edges_to(to),
                properties: props
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.clone()))
                    .collect(),
            })
            .map(|n| n.id)
    };
    let mut topics = Vec::new();
    for (t, d) in TOPICS {
        topics.push(add(t, d, Form::Topic, &[], &[])?);
    }
    let mut facts = Vec::new();
    for (i, (topic, t, d)) in FACTS.iter().enumerate() {
        let mut to = vec![topics[*topic]];
        if i % 7 == 3 {
            to.push(topics[(*topic + 5) % topics.len()]);
        }
        facts.push(add(
            t,
            d,
            Form::Fact,
            &to,
            &[("confidence", json!("observed"))],
        )?);
    }
    let mut claims = Vec::new();
    for (on, t, d) in CLAIMS {
        let to: Vec<u64> = on.iter().map(|i| facts[*i]).collect();
        claims.push(add(
            t,
            d,
            Form::Claim,
            &to,
            &[("status", json!("accepted")), ("owner", json!("crew"))],
        )?);
    }
    for (id, text) in [
        (
            facts[12],
            "Most gaps end within six minutes. The alert waits for twelve since the August change.",
        ),
        (
            claims[10],
            "Cut false alarms from nine a week to one. Checked again in November.",
        ),
        (
            topics[3],
            "How the owner likes answers, reviews and commits. Read this before the first reply.",
        ),
    ] {
        store.update(
            id,
            NodePatch {
                title: None,
                desc: Some(text.into()),
                edges: None,
                properties: None,
            },
        )?;
    }

    // Two memories that no longer count: one withdrawn, one replaced by a newer one.
    store.retract(claims[14], None, false)?;
    store.supersede(
        claims[16],
        Draft {
            title: "Keep Android 11 support until June".into(),
            desc: "The replacement budget was approved, so support ends with the old devices."
                .into(),
            form: Form::Claim,
            edges: edges_to(&[facts[19]]),
            properties: BTreeMap::new(),
        },
    )?;

    Store::create_pocket(
        root,
        "pier-atlas",
        "Pier atlas",
        "Every pier on the islands: depth, crane, and who holds the key.",
        &["topic", "fact"],
    )?;
    let (atlas, _) = Store::open_pocket(root, "pier-atlas")?;
    for (area, piers) in [
        (
            "North islands",
            ["Gull Point", "Old Salt Quay", "Heron Steps"],
        ),
        (
            "South islands",
            ["Lantern Pier", "Cooper's Landing", "The Shingle"],
        ),
    ] {
        let draft = |t: &str, form, to: &[u64]| Draft {
            title: t.into(),
            desc: format!("{t}, from the harbour office list."),
            form,
            edges: edges_to(to),
            properties: BTreeMap::new(),
        };
        let a = atlas.remember(draft(area, Form::Topic, &[]))?.id;
        for p in piers {
            atlas.remember(draft(p, Form::Fact, &[a]))?;
        }
    }

    let sessions = [
        (
            "cc_5f0c2a71-9b1e-4c58-8d20-3f6a1be90c14",
            "cc",
            470usize,
            0u64,
        ),
        (
            "oc_c81e77d4-2f35-4d0b-a9a4-70be2d51c6f2",
            "opencode",
            106,
            5 * HOUR,
        ),
        ("cc_19ab30e6-77cd-4f12-b3a8-5e9d04c2778b", "cc", 118, DAY),
        ("cc_e2d4906f-0b6a-4e83-92c7-a4416df08e35", "cc", 14, 2 * DAY),
        (
            "cx_7be19f05-64d2-4a39-8f1c-d20c9ab3e648",
            "codex",
            312,
            3 * DAY,
        ),
        ("cc_40cf8b12-ea97-4650-b5d3-8c7f12a6d9e0", "cc", 62, 6 * DAY),
    ];
    let summaries = [
        "Rechecking published ferry plans when a new tide table arrives, and what the driver sees",
        "Cutting false alarms from the harbour feed",
        "Why the solver test fails only on busy machines",
        "",
        "Moving the signature upload to boarding time",
        "Setting up a new Windows build machine",
    ];
    store.with_db(|db| {
        for (n, (id, cli, count, _)) in sessions.iter().enumerate() {
            for i in 0..*count {
                let (ask, reply) = TALK[(i / 2 + n * 2) % TALK.len()];
                let (role, text) = if i % 2 == 0 { (Role::User, ask) } else { (Role::Assistant, reply) };
                memb_scroll::append_message(db, id, cli, role, text.into(), true)?;
            }
        }
        let mut chunks = memb_scroll::list_uncurated_chunks(db, 100)?;
        chunks.sort_by(|a, b| a.chunk_id.cmp(&b.chunk_id));
        for c in &chunks {
            let n = sessions.iter().position(|s| s.0 == c.session_id).unwrap();
            if !summaries[n].is_empty() {
                memb_scroll::set_chunk_summary(db, &c.chunk_id, summaries[n], c.chunk_index == 1)?;
            }
            if n >= 2 || (n == 0 && c.chunk_index == 0) {
                memb_scroll::stage_chunk_evidence(db, &c.chunk_id)?;
                memb_scroll::mark_chunks_curated(db, std::slice::from_ref(&c.chunk_id))?;
            } else if n == 0 && c.chunk_index == 1 {
                memb_scroll::stage_chunk_evidence(db, &c.chunk_id)?;
            }
        }
        let src = |i: usize| vec![(chunks[i % chunks.len()].session_id.clone(), chunks[i % chunks.len()].chunk_id.clone())];
        let run = |i: u64| Some(format!("r{}-0-seed{i:04}", now - (i + 1) * 9 * HOUR));
        for i in 0..14u64 {
            let (_, t, d) = CLAIMS[i as usize];
            let action = json!({"action": "remember", "form": "claim", "title": t, "desc": d, "edges": [{"to": facts[i as usize], "label": "cites"}]});
            let id = ledger::add_run(db, now - (20 - i) * 9 * HOUR, action, src(i as usize), vec![], run(i / 4))?;
            if i % 5 == 4 {
                ledger::reject(db, id, now - i * HOUR)?;
            } else {
                ledger::claim(db, id, now - i * HOUR)?;
                ledger::finish_recorded(db, id, now - i * HOUR, Some(claims[i as usize]), vec![facts.len() as u64 + 8 + i], true)?;
            }
        }
        for (t, d) in [
            ("Recheck published plans when a tide table arrives", "A new tide table triggers a check of every published plan. A plan that fails is refused and the previous one stays up, marked stale."),
            ("Tell the driver why a plan is stale", "The stale mark on the handheld carries one line with the reason."),
        ] {
            ledger::add_run(db, now - 2 * HOUR, json!({"action": "remember", "form": "claim", "title": t, "desc": d, "edges": [{"to": facts[1], "label": "cites"}], "properties": {"status": "proposed"}}), src(0), vec![], run(0))?;
        }

        backdate!(db, NODES_TABLE, u64, to_owned, |v: &mut Value| {
            let id = v["id"].as_u64().unwrap_or(1);
            v["created_at_ms"] = json!(now - age(id));
            v["updated_at_ms"] = json!(now - age(id) + if id.is_multiple_of(9) { HOUR / 2 } else { 0 });
        });
        backdate!(db, REVISIONS_TABLE, u64, to_owned, |v: &mut Value| {
            let id = v["note_id"].as_u64().or(v["node_id"].as_u64()).unwrap_or(1);
            let late = if v["op"] == "update" { HOUR } else { age(id) };
            v["ts_ms"] = json!(now - late);
        });
        let shift = |v: &mut Value, key: &str| {
            let by = sessions.iter().find(|s| v["session_id"] == s.0).map_or(0, |s| s.3);
            let count = v["messages"].as_array().map_or(0, Vec::len) as u64;
            let idx = v["chunk_index"].as_u64().map_or(0, |i| 6 - i.min(5));
            for (i, m) in v["messages"].as_array_mut().into_iter().flatten().enumerate() {
                m["ts_ms"] = json!(now - by - idx * HOUR / 2 - (count - i as u64) * 60_000);
            }
            v[key] = json!(now - by - idx * HOUR / 2);
        };
        backdate!(db, memb_scroll::CHUNKS_TABLE, String, as_str, |v: &mut Value| shift(v, "created_at_ms"));
        backdate!(db, memb_scroll::SCROLLS_TABLE, String, as_str, |v: &mut Value| shift(v, "updated_at_ms"));
        // The session records carry no id, so they are written by name.
        let w = db.begin_write().map_err(|e| e.to_string())?;
        {
            let mut t = w.open_table(memb_scroll::SESSION_META_TABLE).map_err(|e| e.to_string())?;
            for (id, _, _, by) in &sessions {
                let chunks_made = chunks.iter().filter(|c| c.session_id == *id).count();
                let meta = json!({"total_chunks": chunks_made, "last_active_ms": now - by});
                t.insert(*id, serde_json::to_vec(&meta).unwrap().as_slice()).map_err(|e| e.to_string())?;
            }
        }
        w.commit().map_err(|e| e.to_string())?;
        // By the final times: what the first open message of the person brought up.
        for (n, (id, ..)) in sessions.iter().enumerate() {
            let said = memb_scroll::read_scroll(db, id)?.map(|s| s.messages).unwrap_or_default();
            if let Some(m) = said.iter().find(|m| m.role == Role::User) {
                memb_scroll::record_recall(db, id, m.ts_ms, &[(facts[n], 0), (claims[n], 0)], 7)?;
            }
        }
        Ok(())
    })?;

    let logs = root.join("logs").join("curator-runs");
    std::fs::create_dir_all(&logs).map_err(|e| e.to_string())?;
    let mut calls = String::new();
    for i in (0..9u64).rev() {
        let ts = now - (i + 1) * 9 * HOUR;
        let id = format!("r{ts}-0-seed{i:04}");
        let good = i != 5;
        let first = i * 4 + 1;
        let made: Vec<u64> = (first..first + 4).filter(|p| *p <= 14).collect();
        let secs = [74, 131, 52, 208, 95, 300, 61, 118, 87][i as usize];
        calls += &(json!({"ts_ms": ts, "time_utc": ts, "purpose": "curate", "program": "opencode", "model": "gpt-6-luna",
            "outcome": if good { "ok" } else { "timed out" }, "duration_ms": secs * 1000, "tokens_total": 41_000 + i * 1700,
            "agentic": {"terminal": if good { "finished" } else { "timed out" }, "tool_calls": 9 + i * 2, "tool_errors": i % 3, "packets": 3, "settled": 3, "proposals": made, "run_id": id}})
            .to_string() + "\n");
        let mut log = String::new();
        let mut at = ts;
        let mut line = |mut v: Value| {
            at += 6_500;
            v["ts_ms"] = json!(at);
            log += &(v.to_string() + "\n");
        };
        line(json!({"tool": "packet_read", "ok": true}));
        line(json!({"tool": "search", "ok": true}));
        line(
            json!({"tool": "propose", "ok": false, "error": "a claim needs at least one fact to cite"}),
        );
        for p in &made {
            line(
                json!({"tool": "propose", "ok": true, "proposal": p, "kind": "remember", "chunks": [format!("chk_{}_0000", sessions[0].0)]}),
            );
        }
        line(
            json!({"tool": "defer", "ok": true, "reason": "not_durable", "chunks": [format!("chk_{}_0001", sessions[4].0)]}),
        );
        if good {
            line(
                json!({"tool": "finish", "ok": true, "remark": "Two packets repeated known facts."}),
            );
        }
        std::fs::write(logs.join(format!("{id}.jsonl")), log).map_err(|e| e.to_string())?;
    }
    std::fs::write(root.join("logs").join("agent-calls.jsonl"), calls)
        .map_err(|e| e.to_string())?;
    let secs = now / 1000;
    let mut hooks = String::new();
    for i in (0..240u64).rev() {
        let at = secs - i * 1_900 - i * i % 700;
        let host = ["cc", "cc", "codex", "opencode"][(i / 9 % 4) as usize];
        let injected = 1 + i % 5;
        let (event, outcome, stage, n) = match i % 8 {
            3 if i == 43 => ("prompt-submit", "failed", "store", 0),
            3 => ("assistant-stop", "duplicate", "capture", 0),
            1 | 5 | 7 => ("assistant-stop", "captured", "capture", 0),
            2 => ("prompt-submit", "recall-skipped", "capture", 0),
            6 if i % 3 == 0 => ("prompt-submit", "recall-empty", "recall", 0),
            _ => ("prompt-submit", "recall-injected", "recall", injected),
        };
        hooks += &format!(
            "{at} host={host} event={event} outcome={outcome} stage={stage} captured=1 matched={} injected={n} elapsed_ms={}\n",
            n * 2,
            60 + i * 37 % 190
        );
    }
    for (name, text) in [
        ("hooks.log", hooks),
        ("daemon.log", "2026-12-15 08:45:10Z memb: routine done; swept 3, staged 2, pruned 1 thin scroll(s), proposed 0 merge(s)\n2026-12-16 08:45:08Z memb: routine failed at mirror: could not write the snapshot; retrying in 15 minutes\n2026-12-16 09:00:11Z memb: routine done; swept 2, staged 4, pruned 0 thin scroll(s), proposed 1 merge(s)\n".into()),
        ("memb.log", format!("{} search busy the store is in use by another process\n", secs - 70_000)),
    ] {
        std::fs::write(root.join(name), text).map_err(|e| e.to_string())?;
    }
    println!("seeded {}", root.display());
    Ok(())
}
