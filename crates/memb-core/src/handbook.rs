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
/// About to commit. Its hook reads the commit from git (`attention commit`).
pub const COMMIT: u64 = FIRST + 2;
/// Do not block the chat; the numbers in its words and in the next one are those of `attention`.
pub const NO_WAIT: u64 = FIRST + 3;
/// Keep long output out of the chat.
pub const SHORT: u64 = FIRST + 4;
/// Do not hide whether a test or a build failed.
pub const FAILURES: u64 = FIRST + 5;
/// Given at the start in Claude Code, where the mod sees whether they are followed. They come and go
/// with the watch: without its hook a built-in lesson would be only words. Only `COMMIT` is also there
/// without it and in other assistants, given when a commit comes up, because it helps by itself.
pub const WATCHED: [u64; 4] = [COMMIT, NO_WAIT, SHORT, FAILURES];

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

/// An id is never used again for another lesson. 1000001 asked for a mark in every shell description
/// (0.64.0 to 0.70.0): it only tested the agent and was of no other use.
const LESSONS: &[Lesson] = &[
    Lesson {
        id: COMMIT,
        title: "Write commit messages that a reviewer can check the change against",
        text: "Give each commit one purpose. First line: what is different for the user, in plain words, not a list of files. Then, for anything beyond a trivial change: why it was needed; how to see that it works (the command or steps, and the expected result); any odd choice made on purpose; and what was not tested. Never claim a check that was not run.",
        when: "About to make a git commit.",
        aim: "An independent tester or a later reader can tell from the commit alone what was intended, how to check it and what is still unsure.",
        unless: "The repository has its own commit format; then keep that format and fit these points into it.",
        details: "Example: `Long messages keep their end`, then `Why: a pasted log lost the request that stood after it.`, `Check: cargo test long_message; it fails without the change.`, `On purpose: the middle is left out, and the text says so.`, `Not tested: Windows.` \
More than 20 changed lines are never trivial: such a commit has lines below its first one. \
Before writing: read the staged diff and leave out files that do not belong to the purpose. Two purposes are two commits. \
A repair names the fault as a person would notice it, and a limit you know of is said, not left for others to find. \
Weak: `Update parser.rs`, `Fix bug`, `Various improvements`, `All tests pass` without the command.",
        triggers: &["commit", "commits", "push it"],
        start: true,
        written_ms: 1_798_290_000_000,
    },
    Lesson {
        id: NO_WAIT,
        title: "Run a shell command that may take over two minutes in the background",
        text: "Start it with `run_in_background` and go on with other work, or end your turn: its result wakes you. A command that needs a limit (`timeout`) above 120000 ms is such a command.",
        when: "A shell command may take more than two minutes: a build, a test suite, a download, a wait.",
        aim: "The person can talk to you while it works.",
        unless: "",
        details: "",
        triggers: &[],
        start: true,
        written_ms: 1_798_290_000_000,
    },
    Lesson {
        id: SHORT,
        title: "Keep long output out of the chat",
        text: "Never let one command put more than 16,000 characters into the chat. When you do not know how much it prints, send it to a file, show the part you need and say what you left out. A long text that you must know whole you read in parts.",
        when: "Running a shell command that may print a lot.",
        aim: "The chat stays short, so it stays sharp and costs less.",
        unless: "",
        details: "",
        triggers: &[],
        start: true,
        written_ms: 1_798_290_000_000,
    },
    Lesson {
        id: FAILURES,
        title: "Do not hide whether a test or a build failed",
        text: "Never pipe a test, a build or a linter into another command without `set -o pipefail`: after `cargo test | tail` you are told whether `tail` worked, not the tests. Better: send it to a file, keep its exit code, show the part you need, and end with that code.",
        when: "Running tests, a build or a linter in a shell.",
        aim: "A failure is always seen as a failure.",
        unless: "",
        details: "Example: `cargo test > out.txt 2>&1; code=$?; tail -20 out.txt; exit $code`.",
        triggers: &[],
        start: true,
        written_ms: 1_798_290_000_000,
    },
];

/// Whether an id is one of the Handbook's, whichever pocket it was asked in.
pub fn is_ours(id: u64) -> bool {
    LESSONS.iter().any(|l| l.id == id)
}

/// The lessons as nodes. Without the watch over long chats its lessons are not there either, so they
/// can never disagree.
pub fn nodes(long_chat: bool) -> BTreeMap<u64, Node> {
    LESSONS
        .iter()
        .filter(|l| long_chat || l.id == COMMIT)
        .map(|l| {
            let mut properties = BTreeMap::from([
                ("when".to_owned(), json!(l.when)),
                ("aim".to_owned(), json!(l.aim)),
                ("start".to_owned(), json!(l.start && long_chat)),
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
        assert_eq!(nodes(false).into_keys().collect::<Vec<_>>(), [COMMIT]);
        // Whatever a session starts with is watched, and nothing else is.
        let start = all.values().filter(|n| crate::starts_with_lesson(n, None));
        assert_eq!(start.map(|n| n.id).collect::<Vec<_>>(), WATCHED);
        assert_eq!(nodes(false).keys().collect::<Vec<_>>(), [&COMMIT]);
    }
}
