//! The lessons an agent is given: the few a session starts with and those that fit a message.
use crate::project::Project;
use memb_core::Node;
use std::collections::BTreeMap;
use std::path::Path;

/// Most lessons one message brings up by itself.
pub const MOST_PER_MESSAGE: usize = 2;
/// Room for the lessons a session starts with, apart from `retrieval.max_inject_tokens`.
const MOST_BYTES: usize = 5000;
/// The longest line a lesson of the person can make: `desc`, three parts and the words between.
pub const MOST_LINE: usize =
    memb_core::MAX_LESSON_DESC_BYTES + 3 * memb_core::MAX_LESSON_FIELD_BYTES + 130;
/// They are the one thing in memb an agent is asked to follow, so it says where they come from and
/// what goes before them.
const HEADING: &str = "Lessons from memb: how this person wants work done, learned from what they had to correct. \
Where the situation fits, act so that the aim is met; what the person says now goes before a lesson.";

/// The same for the lessons memb brings itself, which are not the person's.
pub const HANDBOOK_HEADING: &str = "From memb's Handbook, the same for everyone. What the person says and their own lessons go before it.";

/// The project of a folder, by name.
pub fn place(cwd: &Path) -> Option<String> {
    Project::of(cwd).map(|p| p.label)
}

/// The lessons a session in `project` starts with, the project's own first. Two that say the
/// same in different words are the curator's business, not this function's.
pub fn at_start<'a>(nodes: &'a BTreeMap<u64, Node>, project: Option<&str>) -> Vec<&'a Node> {
    let mut all: Vec<&Node> = nodes
        .values()
        .filter(|n| memb_core::starts_with_lesson(n, project))
        .collect();
    all.sort_by_key(|n| (memb_core::lesson_projects(n).is_empty(), n.id));
    all.truncate(memb_core::MOST_AT_START);
    all
}

/// The lessons whose triggers are in the message, the best match first; the project's own before a
/// general one that matches as well.
pub fn by_trigger<'a>(
    nodes: &'a BTreeMap<u64, Node>,
    message: &str,
    project: Option<&str>,
) -> Vec<&'a Node> {
    let said = memb_core::plain_words(message);
    let mut all: Vec<(usize, &Node)> = nodes
        .values()
        .filter(|n| n.status == memb_core::NodeStatus::Active)
        .filter(|n| memb_core::lesson_counts_in(n, project))
        .map(|n| (memb_core::triggered(n, &said), n))
        .filter(|(hit, _)| *hit > 0)
        .collect();
    all.sort_by_key(|(hit, n)| {
        (
            std::cmp::Reverse(*hit),
            memb_core::lesson_projects(n).is_empty(),
            n.id,
        )
    });
    all.into_iter().map(|(_, n)| n).collect()
}

fn line(n: &Node) -> String {
    let part = |name: &str| {
        n.properties
            .get(name)
            .and_then(|v| v.as_str())
            .map(|t| t.trim().trim_end_matches('.').to_owned())
    };
    let mut text = format!(
        "\n#{} When: {}. Do: {}",
        n.id,
        part("when").unwrap_or_default(),
        n.desc.split_whitespace().collect::<Vec<_>>().join(" ")
    );
    if let Some(aim) = part("aim") {
        text += &format!(" Aim: {aim}.");
    }
    if let Some(unless) = part("unless") {
        text += &format!(" Not when: {unless}.");
    }
    match memb_core::details(n) {
        // Whoever reads these cannot have opened them before, and there are few.
        Some(details) if n.pocket == memb_core::handbook::POCKET => {
            text += &format!(
                " Details: {}",
                details.split_whitespace().collect::<Vec<_>>().join(" ")
            );
        }
        Some(_) => text += &format!(" Details: `inspect` {} before you do it.", n.id),
        None => {}
    }
    text
}

/// The lessons as the agent reads them, and which of them had room.
pub fn list<'a>(lessons: &[&'a Node]) -> (String, Vec<&'a Node>) {
    list_under(HEADING, lessons)
}

/// `list` with another heading.
pub fn list_under<'a>(heading: &str, lessons: &[&'a Node]) -> (String, Vec<&'a Node>) {
    let mut text = heading.to_owned();
    let mut shown = Vec::new();
    for n in lessons {
        let line = line(n);
        if text.len() + line.len() <= MOST_BYTES {
            text += &line;
            shown.push(*n);
        }
    }
    if shown.is_empty() {
        text.clear();
    }
    (text, shown)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn lesson(id: u64, start: bool, projects: &[&str]) -> (u64, Node) {
        let node = json!({
            "id": id, "title": "Test it", "desc": "Run it once and show the output.", "form": "lesson",
            "edges": [{"to": 1, "label": "about"}],
            "properties": {"when": "About to say that it works.", "aim": "Nothing broken is called done", "start": start, "projects": projects}
        });
        (id, serde_json::from_value(node).unwrap())
    }

    #[test]
    fn a_session_starts_with_its_own_lessons_and_the_general_ones() {
        let all = BTreeMap::from([
            lesson(2, true, &[]),
            lesson(3, true, &["parcel-relay"]),
            lesson(4, true, &["Lighthouse"]),
            lesson(5, false, &[]),
        ]);
        let ids = |p| at_start(&all, p).iter().map(|n| n.id).collect::<Vec<_>>();
        assert_eq!(ids(Some("Parcel Relay")), [3, 2]);
        assert_eq!(ids(None), [2]);
        let (text, shown) = list(&at_start(&all, None));
        assert_eq!(shown.len(), 1);
        assert!(
            text.ends_with("#2 When: About to say that it works. Do: Run it once and show the output. Aim: Nothing broken is called done."),
            "{text}"
        );
        assert_eq!(list(&[]).0, "");
    }

    #[test]
    fn details_are_pointed_at_and_those_of_the_handbook_are_given() {
        let (_, mut own) = lesson(2, true, &[]);
        own.properties
            .insert("details".into(), json!("1. Start it\n2. Look"));
        let (text, _) = list(&[&own]);
        assert!(
            text.ends_with("Details: `inspect` 2 before you do it.") && !text.contains("Start it"),
            "{text}"
        );
        // All of the Handbook at once, whole, leaves half of what a hook may add to the rest.
        let book = memb_core::handbook::nodes(true);
        let (text, shown) = list_under(HANDBOOK_HEADING, &book.values().collect::<Vec<_>>());
        assert_eq!(shown.len(), book.len());
        assert!(text.len() < 4000, "{}", text.len());
        for n in book.values() {
            assert!(text.contains(&n.desc), "#{}", n.id);
            let details = memb_core::details(n).unwrap_or_default();
            assert!(text.contains(details), "#{}", n.id);
        }
        let long = "x".repeat(memb_core::MAX_LESSON_FIELD_BYTES);
        for part in ["when", "aim", "unless"] {
            own.properties.insert(part.into(), json!(long));
        }
        own.desc = "x".repeat(memb_core::MAX_LESSON_DESC_BYTES);
        own.id = u64::from(u32::MAX);
        assert!(line(&own).len() <= MOST_LINE);
    }

    #[test]
    fn a_trigger_is_found_as_words_and_the_best_match_comes_first() {
        let with = |id, projects: &[&str], triggers: &[&str]| {
            let (id, mut n) = lesson(id, false, projects);
            n.properties.insert("triggers".into(), json!(triggers));
            (id, n)
        };
        let all = BTreeMap::from([
            with(2, &[], &["why not you"]),
            with(3, &["dock"], &["why not you"]),
            with(4, &[], &["did you run it", "kenapa bukan kamu"]),
            with(5, &[], &[]),
        ]);
        let ids = |text: &str, p| {
            let found = by_trigger(&all, text, p);
            found.iter().map(|n| n.id).collect::<Vec<_>>()
        };
        assert_eq!(ids("Why  not\nYOU?", None), [2]);
        assert_eq!(ids("why not you?", Some("dock")), [3, 2]);
        assert_eq!(ids("why not you, did you run it?", None), [4, 2]);
        assert_eq!(ids("Kenapa bukan kamu saja", None), [4]);
        assert!(ids("why not your brother", None).is_empty());
    }

    #[test]
    fn seven_full_lessons_have_room_in_most_cases_and_never_more_than_the_limit() {
        let many: Vec<Node> = (2..40).map(|i| lesson(i, true, &[]).1).collect();
        let (text, shown) = list(&many.iter().collect::<Vec<_>>());
        assert!(text.len() <= MOST_BYTES && shown.len() > memb_core::MOST_AT_START);
    }
}
