//! The Handbook pocket as the tools, the command line and the Inspector see it. The lessons are in
//! `memb_core::handbook`; here they are searched, listed and drawn like those of any other pocket.
use crate::search_view::View;
use memb_core::handbook::{nodes, DESCRIPTION, POCKET, TITLE};
use memb_core::Node;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Words that say nothing about what is looked for.
const COMMON: &[&str] = &[
    "the", "and", "for", "how", "what", "when", "with", "that", "this", "you", "are", "about",
    "lesson", "lessons", "handbook",
];

/// Two forms of one word: "commits" and "commit", but not "committee".
fn alike(a: &str, b: &str) -> bool {
    let (short, long) = if a.len() < b.len() { (a, b) } else { (b, a) };
    a == b || (short.len() >= 4 && long.len() - short.len() <= 2 && long.starts_with(short))
}

/// A search by words. There are few lessons and each says when it applies, so nothing is embedded; a
/// query for nothing but the lessons themselves ("handbook lessons") lists them all.
pub fn search(query: &str, filter: &memb_rag::Filter, long_chat: bool) -> View {
    let all = nodes(long_chat);
    let said = memb_core::plain_words(query);
    let wanted: BTreeSet<&str> = said
        .split(' ')
        .filter(|w| w.chars().count() >= 3 && !COMMON.contains(w))
        .collect();
    let list_all = wanted.is_empty()
        && said
            .split(' ')
            .any(|w| matches!(w, "lesson" | "lessons" | "handbook"));
    let mut trace = memb_rag::Trace::new();
    let mut found: Vec<Node> = Vec::new();
    for n in all.values().filter(|n| filter.matches(n)) {
        let text = memb_core::plain_words(&format!(
            "{} {} {}",
            n.title,
            n.desc,
            memb_core::lesson_hints(n)
        ));
        let hits = wanted
            .iter()
            .filter(|w| text.split(' ').any(|t| alike(t, w)))
            .count();
        if hits > 0 || list_all {
            trace.insert(
                n.id,
                memb_rag::HitTrace {
                    keyword: true,
                    meaning: false,
                    score: hits.max(1) as f64,
                },
            );
            found.push(n.clone());
        }
    }
    let mut view = View::build(&found, memb_rag::Signals::default(), &trace, &all);
    view.pocket = POCKET.to_owned();
    view
}

/// The row of `list_pockets`; `detail` adds what each lesson is called, since they are few.
pub fn row(long_chat: bool, detail: bool) -> Value {
    let all = nodes(long_chat);
    let shape = memb_store::shape_of(&all);
    let mut v = json!({
        "id": POCKET,
        "title": TITLE,
        "description": DESCRIPTION,
        "state": "on",
        "mode": "read-only",
        "built_in": true,
        "attached": ["lesson"],
        "nodes": all.len(),
        "active": all.len(),
        "by_status": {"active": all.len(), "retracted": 0, "superseded": 0},
        "by_form": {"lesson": all.len()},
        "edges": 0,
        "last_write_ms": shape.last_write_ms,
        "size": "under 1 MiB",
    });
    if detail {
        v["forms"] = json!([{"form": "lesson", "nodes": all.len()}]);
        v["shape"] = crate::pockets::shape_json(&shape);
        v["lessons"] = all
            .values()
            .map(|n| json!({"id": n.id, "title": n.title}))
            .collect();
    }
    v
}

/// The lessons a chat is given now: at its start those marked for it, then those whose triggers are in
/// the message (`most` of them), without the ones it was shown as they are.
pub fn for_chat(
    message: &str,
    seen: &BTreeMap<u64, u64>,
    long_chat: bool,
    most: usize,
) -> Vec<Node> {
    let all = nodes(long_chat);
    let is_new = |n: &&Node| seen.get(&n.id).is_none_or(|at| *at < n.updated_at_ms);
    let mut given = memb_rag::lesson::at_start(&all, None);
    given.retain(is_new);
    let named: Vec<&Node> = memb_rag::lesson::by_trigger(&all, message, None)
        .into_iter()
        .filter(|n| is_new(n) && !given.iter().any(|g| g.id == n.id))
        .take(most)
        .collect();
    given.extend(named);
    given.into_iter().cloned().collect()
}

/// One line that says there is more to look up; empty when a session was given all of it.
pub fn more(shown: usize, long_chat: bool) -> String {
    match nodes(long_chat).len().saturating_sub(shown) {
        0 => String::new(),
        1 => format!("memb's {TITLE} has 1 more lesson for agents: `search` pocket `{POCKET}`."),
        n => format!("memb's {TITLE} has {n} more lessons for agents: `search` pocket `{POCKET}` with a word of what you are about to do."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use memb_core::handbook::LONG_CHAT;

    #[test]
    fn it_is_searched_by_words_and_filters() {
        let ids = |q: &str, on: bool| -> Vec<u64> {
            search(q, &memb_rag::Filter::default(), on)
                .hits
                .iter()
                .map(|h| h.id)
                .collect()
        };
        assert_eq!(ids("git commits", true)[0], LONG_CHAT + 1);
        assert_eq!(ids("shell command description", true)[0], LONG_CHAT);
        assert!(!ids("shell command description", false).contains(&LONG_CHAT));
        assert_eq!(ids("handbook lessons", true).len(), nodes(true).len());
        for none in ["zebra", "committee", "is", "the"] {
            assert!(ids(none, true).is_empty(), "{none}");
        }
        let facts = memb_rag::Filter {
            form: Some("fact".into()),
            ..Default::default()
        };
        let none = search("commit", &facts, true);
        assert!(none.hits.is_empty() && none.text().contains("in pocket Handbook"));
    }

    #[test]
    fn a_chat_gets_each_lesson_once() {
        let none = BTreeMap::new();
        let ids = |message: &str, seen: &BTreeMap<u64, u64>, on: bool, most: usize| -> Vec<u64> {
            for_chat(message, seen, on, most)
                .iter()
                .map(|n| n.id)
                .collect()
        };
        assert_eq!(ids("", &none, true, 2), memb_core::handbook::WATCHED);
        assert!(ids("", &none, false, 2).is_empty());
        assert_eq!(
            ids("Please COMMIT, then stop", &none, false, 2),
            [LONG_CHAT + 1]
        );
        assert!(ids("commit", &none, false, 0).is_empty());
        assert!(ids("the committee meets", &none, false, 2).is_empty());
        let at = nodes(true)[&(LONG_CHAT + 1)].updated_at_ms;
        assert!(ids("commit", &BTreeMap::from([(LONG_CHAT + 1, at)]), false, 2).is_empty());
        assert_eq!(
            ids(
                "commit",
                &BTreeMap::from([(LONG_CHAT + 1, at - 1)]),
                false,
                2
            )
            .len(),
            1
        );
        assert!(
            more(nodes(true).len(), true).is_empty() && more(0, false).contains("1 more lesson ")
        );
    }
}
