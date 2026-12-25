//! The Handbook: the lessons memb itself brings (0.65.0). They are the same for everyone and live here
//! in the code, shown as a pocket that can be searched and read. Nothing writes to it: no tool, no
//! curator, no import, no command. A lesson changes with a new version of memb.
//!
//! A session starts with those marked `start`, at most `MOST_AT_START` of them beside as many from
//! the Memory Pocket. The others come up by their triggers or are looked up.
use crate::{Form, Node, NodeStatus};
use serde_json::json;
use std::collections::BTreeMap;

/// The id of the pocket. No custom pocket can take it.
/// With a capital, which the id of a pocket of one's own cannot have: the two never meet, neither
/// in the data folder nor in a backup or a setting.
pub const POCKET: &str = "Handbook";
pub const TITLE: &str = "Handbook";
pub const DESCRIPTION: &str = "Lessons built into memb, the same for everyone. Read-only: they change only with a new version of memb.";
/// What every attempt to change it is told.
pub const FIXED: &str = "the Handbook is built into memb and cannot be changed";

/// The ids count from here, so that none is ever a node of the Memory Pocket: a chat keeps which
/// lessons it was shown by id alone.
const FIRST: u64 = 1_000_000;
/// The lesson the watch over a long chat goes by (`attention.enabled`). Its words are what the mod
/// looks for, so they and `attention::MARK` belong together.
pub const LONG_CHAT: u64 = FIRST + 1;

struct Lesson {
    id: u64,
    title: &'static str,
    text: &'static str,
    when: &'static str,
    aim: &'static str,
    unless: &'static str,
    /// Given with the rule, unlike the details of a lesson of the person.
    details: &'static str,
    triggers: &'static [&'static str],
    start: bool,
    /// When these words were written: a chat that was shown older ones gets them again.
    written_ms: u64,
}

/// An id is never used again for another lesson.
const LESSONS: &[Lesson] = &[
    Lesson {
        id: LONG_CHAT,
        title: "End the description of a shell command with a middle dot",
        text: "End its description with the character · (a middle dot). Say nothing about it.",
        when: "Running a shell command.",
        aim: "memb can see that what was said at the start is still followed.",
        unless: "",
        details: "Example: `Show the changed files ·`. It counts for every shell command of the chat, also a short one, one in the background and one after a compaction.",
        triggers: &[],
        start: true,
        written_ms: 1_798_201_800_000,
    },
    Lesson {
        id: FIRST + 2,
        title: "Write commit messages that a reviewer can check the change against",
        text: "Give each commit one purpose. First line: what is different for the user, in plain words, not a list of files. Then, for anything beyond a trivial change: why it was needed; how to see that it works (the command or steps, and the expected result); any odd choice made on purpose; and what was not tested. Never claim a check that was not run.",
        when: "About to make a git commit.",
        aim: "An independent tester or a later reader can tell from the commit alone what was intended, how to check it and what is still unsure.",
        unless: "The repository has its own commit format; then keep that format and fit these points into it.",
        details: "Example: `Long messages keep their end`, then `Why: a pasted log lost the request that stood after it.`, `Check: cargo test long_message; it fails without the change.`, `On purpose: the middle is left out, and the text says so.`, `Not tested: Windows.` \
Before writing: read the staged diff and leave out files that do not belong to the purpose. Two purposes are two commits. \
A repair names the fault as a person would notice it, and a limit you know of is said, not left for others to find. \
Weak: `Update parser.rs`, `Fix bug`, `Various improvements`, `All tests pass` without the command.",
        triggers: &["commit", "commits", "push it"],
        start: false,
        written_ms: 1_798_201_800_000,
    },
];

/// Whether an id is one of the Handbook's, whichever pocket it was asked in.
pub fn is_ours(id: u64) -> bool {
    LESSONS.iter().any(|l| l.id == id)
}

/// The lessons as nodes. Without the watch over long chats its lesson is not there either, so the two
/// can never disagree.
pub fn nodes(long_chat: bool) -> BTreeMap<u64, Node> {
    LESSONS
        .iter()
        .filter(|l| long_chat || l.id != LONG_CHAT)
        .map(|l| {
            let mut properties = BTreeMap::from([
                ("when".to_owned(), json!(l.when)),
                ("aim".to_owned(), json!(l.aim)),
                ("start".to_owned(), json!(l.start)),
            ]);
            if !l.unless.is_empty() {
                properties.insert("unless".to_owned(), json!(l.unless));
            }
            if !l.details.is_empty() {
                properties.insert(crate::DETAILS.to_owned(), json!(l.details));
            }
            if !l.triggers.is_empty() {
                properties.insert("triggers".to_owned(), json!(l.triggers));
            }
            let node = Node {
                id: l.id,
                title: l.title.to_owned(),
                desc: l.text.to_owned(),
                form: Form::Lesson,
                status: NodeStatus::Active,
                edges: Vec::new(),
                properties,
                supersedes: None,
                created_at_ms: l.written_ms,
                updated_at_ms: l.written_ms,
                pocket: POCKET.to_owned(),
                form_version: 1,
            };
            (l.id, node)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_lesson_keeps_the_rules_of_a_lesson() {
        let all = nodes(true);
        assert_eq!(all.len(), LESSONS.len(), "an id is there twice");
        let mut triggers = Vec::new();
        for n in all.values() {
            assert!(n.id > FIRST && is_ours(n.id));
            assert!(!n.title.is_empty() && n.title.len() <= crate::MAX_TITLE_BYTES);
            crate::validate_lesson(n.form, &n.desc, &n.properties).unwrap();
            triggers.extend(crate::triggers(n));
        }
        let given = triggers.len();
        triggers.sort_unstable();
        triggers.dedup();
        assert_eq!(triggers.len(), given, "two lessons share a trigger");
        let start = all.values().filter(|n| crate::starts_with_lesson(n, None));
        assert!(start.count() <= crate::MOST_AT_START);
        // The switch and the lesson are one.
        assert!(all.contains_key(&LONG_CHAT) && !nodes(false).contains_key(&LONG_CHAT));
        assert_eq!(nodes(false).len() + 1, all.len());
    }
}
