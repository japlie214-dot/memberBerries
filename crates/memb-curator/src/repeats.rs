//! What the person keeps answering. "Yes, paint it" looks like something of one day in every chat
//! that holds it, so an agent that reads one chat passes it over. memb counts such short answers over
//! all kept chats, without a model, and puts those that keep coming before the curator.
use crate::agentic::RunChunk;
use memb_scroll::Said;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Longer answers are hardly ever given twice in the same words.
const MOST_WORDS: usize = 8;
/// And no more than this many characters, as signs and some scripts have length without words.
const MOST_CHARS: usize = 80;
/// So often in all, on more than one day, or on so many days.
const TIMES: usize = 4;
const DAYS: usize = 3;
/// Shown to one run, the most frequent first.
const MOST: usize = 5;
/// Places kept of each, from as many days as there are.
const PLACES: usize = 8;
/// Words that change nothing about what was wanted.
const EMPTY: &[&str] = &[
    "a", "agree", "agreed", "alright", "and", "approve", "approved", "do", "go", "good", "great",
    "it", "just", "let", "lets", "ok", "okay", "please", "s", "so", "sure", "thank", "thanks",
    "that", "the", "them", "this", "to", "yes", "yep", "yup",
];
/// Words that change what was wanted, so they keep two answers apart: a refusal, a question, who,
/// when, how much. Of these alone nobody can tell what it was about.
const TURNS: &[&str] = &[
    "?", "all", "both", "continue", "done", "i", "next", "no", "nope", "not", "now", "on", "test",
    "then", "we", "you",
];

/// How the app marks which part of a message the person answers.
const REPLY: &str = "<!-- reply";
const OPENS: &str = "<system-reminder>";
const CLOSES: &str = "</system-reminder>";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Repeat {
    /// Under which memb remembers that the curator has judged it. It changes when the answer has come
    /// twice as often, and then it is asked about again.
    pub key: String,
    /// The newest wording.
    pub said: String,
    pub times: usize,
    pub days: usize,
    /// How often in which project folder.
    pub folders: BTreeMap<String, usize>,
    /// The newest places: day, folder, chunk and the end of what the assistant had written.
    pub places: Vec<Value>,
    pub chunks: Vec<RunChunk>,
}

impl Repeat {
    /// Whether these sources show that it was seen as a repeat: they name two of its places.
    pub fn is_answered_by<'a>(&self, sources: impl IntoIterator<Item = &'a String>) -> bool {
        let named: BTreeSet<&String> = sources.into_iter().collect();
        let ours = self.chunks.iter().filter(|c| named.contains(&c.chunk_id));
        ours.count() >= 2
    }
}

/// The words that carry a short answer, or nothing for a longer message. Lines the person quoted and
/// marks of the host are left out.
fn gist(text: &str) -> Option<(String, BTreeSet<String>)> {
    // The host puts reminders before and after what was typed.
    let mut typed = text.to_owned();
    while let Some(from) = typed.find(OPENS) {
        let Some(to) = typed[from..].find(CLOSES) else {
            break;
        };
        typed.replace_range(from..from + to + CLOSES.len(), "\n");
    }
    // All of it counts: a short line before a long text is no short answer.
    let own = typed
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('>') && !l.starts_with(REPLY))
        .collect::<Vec<_>>()
        .join(" ");
    if own.chars().count() > MOST_CHARS {
        return None;
    }
    let words: Vec<String> = own
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    if words.len() > MOST_WORDS {
        return None;
    }
    let mut kept: BTreeSet<String> = words
        .into_iter()
        .filter(|w| !EMPTY.contains(&w.as_str()) && !w.starts_with(char::is_numeric))
        .collect();
    if own.contains('?') {
        kept.insert("?".into());
    }
    let tells = kept.iter().any(|w| !TURNS.contains(&w.as_str()));
    tells.then_some((own, kept))
}

/// The answers in the chunks of this run that came before often enough. `all`: everything the person
/// wrote, the newest first; `judged`: whether the curator has dealt with this key.
pub fn find(
    all: &[Said],
    folders: &BTreeMap<String, String>,
    run: &[RunChunk],
    judged: impl Fn(&str) -> bool,
) -> Vec<Repeat> {
    let mut groups: BTreeMap<BTreeSet<String>, Vec<(&Said, String)>> = BTreeMap::new();
    for s in all {
        if let Some((own, words)) = gist(&s.text) {
            groups.entry(words).or_default().push((s, own));
        }
    }
    let day = |s: &Said| {
        let at = memb_store::utc_stamp(s.ts_ms);
        format!("{}-{}-{}", &at[..4], &at[4..6], &at[6..8])
    };
    let of_run = |id: &str| run.iter().any(|c| c.chunk_id == id);
    let mut found: Vec<Repeat> = Vec::new();
    for (words, said) in groups {
        let days: BTreeSet<String> = said.iter().map(|(s, _)| day(s)).collect();
        let often = days.len() >= DAYS || (days.len() >= 2 && said.len() >= TIMES);
        if !often || !said.iter().any(|(s, _)| of_run(&s.chunk_id)) {
            continue;
        }
        let words: Vec<String> = words.into_iter().collect();
        let key = format!("repeat:{}:{}", words.join(" "), said.len().ilog2());
        if judged(&key) {
            continue;
        }
        // Those of this run, then one of each other day, then the rest.
        let (mut order, others): (Vec<_>, Vec<_>) =
            said.iter().partition(|(s, _)| of_run(&s.chunk_id));
        let mut seen: BTreeSet<String> = order.iter().map(|(s, _)| day(s)).collect();
        let (new_day, rest): (Vec<_>, Vec<_>) =
            others.into_iter().partition(|(s, _)| seen.insert(day(s)));
        order.extend(new_day);
        order.extend(rest);
        let mut chunks: Vec<RunChunk> = Vec::new();
        let mut places = Vec::new();
        for (s, own) in order {
            if chunks.len() == PLACES || chunks.iter().any(|c| c.chunk_id == s.chunk_id) {
                continue;
            }
            chunks.push(RunChunk {
                chunk_id: s.chunk_id.clone(),
                session_id: s.session_id.clone(),
            });
            let before = s.before.split_whitespace().collect::<Vec<_>>().join(" ");
            places.push(json!({"day": day(s), "folder": folders.get(&s.session_id),
                "chunk_id": s.chunk_id, "assistant_before": before, "person": own}));
        }
        let mut by_folder = BTreeMap::new();
        for (s, _) in &said {
            if let Some(f) = folders.get(&s.session_id) {
                *by_folder.entry(f.clone()).or_insert(0) += 1;
            }
        }
        let repeat = Repeat {
            key,
            said: said[0].1.clone(),
            times: said.len(),
            days: days.len(),
            folders: by_folder,
            places,
            chunks,
        };
        // In one chunk alone it is one conversation.
        if repeat.chunks.len() >= 2 {
            found.push(repeat);
        }
    }
    found.sort_by_key(|r| std::cmp::Reverse((r.times, r.days)));
    found.truncate(MOST);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 86_400_000;

    fn said(day: u64, chat: &str, text: &str) -> Said {
        Said {
            chunk_id: format!("chk_{chat}_{day}"),
            session_id: chat.into(),
            ts_ms: day * DAY + 1,
            before: "Shall I paint it?".into(),
            text: text.into(),
        }
    }

    fn run(chat: &str, day: u64) -> Vec<RunChunk> {
        let s = said(day, chat, "");
        vec![RunChunk {
            chunk_id: s.chunk_id,
            session_id: s.session_id,
        }]
    }

    #[test]
    fn a_short_answer_that_keeps_coming_is_found_whatever_stands_around_it() {
        let all = [
            said(9, "b", "<!-- reply 1 -->\n> Paint 0.3?\nYes, paint it"),
            said(8, "b", "<system-reminder>\nThe pull request was merged.\n</system-reminder>\npaint it please"),
            said(5, "a", "Paint"),
            said(5, "a", "Yes"),
            said(
                4,
                "a",
                "paint the letter to my aunt only when the rope is dry again",
            ),
        ];
        let folders = BTreeMap::from([("b".into(), "harbour".into())]);
        let found = find(&all, &folders, &run("b", 9), |_| false);
        assert_eq!(found.len(), 1);
        let r = &found[0];
        assert_eq!((r.said.as_str(), r.times, r.days), ("Yes, paint it", 3, 3));
        assert_eq!(r.folders, BTreeMap::from([("harbour".into(), 2)]));
        assert_eq!(r.places[0]["day"], "1970-01-10");
        assert_eq!(r.chunks[0].chunk_id, "chk_b_9", "the one of this run first");
        // Nothing of it was said in the chunks of another run.
        assert!(find(&all, &folders, &run("c", 9), |_| false).is_empty());
    }

    #[test]
    fn a_day_with_many_answers_leaves_room_for_the_other_days() {
        let mut all = vec![said(9, "run", "paint it")];
        for (day, chat) in [(8, "b"), (7, "c")] {
            all.push(said(day, chat, "paint it"));
        }
        // Each in a chat, and so in a chunk, of its own.
        all.extend((0..12).map(|i| said(6, &format!("busy{i}"), "paint it")));
        let found = find(&all, &none_of(), &run("run", 9), |_| false);
        let days: Vec<&str> = found[0]
            .places
            .iter()
            .filter_map(|p| p["day"].as_str())
            .collect();
        assert_eq!(days.len(), PLACES);
        assert_eq!(
            days[..4],
            ["1970-01-10", "1970-01-09", "1970-01-08", "1970-01-07"]
        );
    }

    #[test]
    fn a_long_message_is_no_repeat_of_its_first_line() {
        let log = "the mast creaks in the wind\n".repeat(200);
        let counted: Vec<String> = [
            log.clone(),
            "but only the left side, and not before the varnish is dry".into(),
            "-".repeat(3000),
            "█░ ".repeat(40),
            "帆柱".repeat(60),
            "<p>the mast creaks in the wind</p>\n".repeat(5),
            format!("<system-reminder>\n{log}"),
        ]
        .into_iter()
        .filter(|more| {
            let all: Vec<Said> = [(9, "b"), (8, "b"), (5, "a")]
                .map(|(day, chat)| said(day, chat, &format!("paint it\n\n{more}")))
                .into();
            !find(&all, &none_of(), &run("b", 9), |_| false).is_empty()
        })
        .map(|more| more.chars().take(20).collect())
        .collect();
        assert_eq!(counted, Vec::<String>::new());
        // Two short lines are one short answer.
        assert_eq!(gist("Yes\npaint it").unwrap().0, "Yes paint it");
    }

    #[test]
    fn what_changes_the_meaning_is_another_answer() {
        let plain = gist("Yes, paint the hull").unwrap().1;
        for same in [
            "paint the hull",
            "OK, please paint the hull.",
            "Great! Paint the hull",
        ] {
            assert_eq!(gist(same).unwrap().1, plain, "{same}");
        }
        let mixed: Vec<&str> = [
            "No, paint the hull",
            "Nope, paint the hull",
            "Do not paint the hull",
            "Don't paint the hull",
            "Never paint the hull",
            "Paint the hull?",
            "I paint the hull",
            "The hull paint is done",
            "Test the hull paint",
            "Paint the hull next",
            "Paint the hull now",
            "Then paint the hull",
            "Paint all the hull",
        ]
        .into_iter()
        .filter(|other| gist(other).is_some_and(|(_, words)| words == plain))
        .collect();
        assert_eq!(mixed, Vec::<&str>::new());
        // Of these alone nobody can tell what was wanted.
        for bare in [
            "No", "yes", "Done", "continue", "Yes, all", "I agree", "next?", "test",
        ] {
            assert!(gist(bare).is_none(), "{bare}");
        }
        // Twice yes and twice no is not four times yes.
        let all = [
            said(9, "b", "Yes, paint it"),
            said(8, "c", "No, paint it"),
            said(7, "a", "Yes, paint it"),
            said(6, "d", "No, paint it"),
        ];
        assert!(find(&all, &none_of(), &run("b", 9), |_| false).is_empty());
    }

    #[test]
    fn morning_and_evening_are_one_day() {
        let mut all = vec![
            said(3, "b", "push it"),
            said(3, "a", "push it"),
            said(3, "c", "push it"),
        ];
        all[0].ts_ms += DAY / 2;
        assert!(find(&all, &none_of(), &run("b", 3), |_| false).is_empty());
    }

    #[test]
    fn two_days_need_four_times_and_bare_agreement_is_no_wish() {
        let mut all = vec![said(2, "b", "push it"), said(1, "a", "push it")];
        assert!(find(&all, &none_of(), &run("b", 2), |_| false).is_empty());
        all.extend([said(1, "c", "push"), said(1, "d", "push it please")]);
        assert_eq!(find(&all, &none_of(), &run("b", 2), |_| false).len(), 1);
        let yes: Vec<Said> = (1..9).map(|d| said(d, "b", "Yes, continue")).collect();
        assert!(find(&yes, &none_of(), &run("b", 2), |_| false).is_empty());
    }

    fn none_of() -> BTreeMap<String, String> {
        BTreeMap::new()
    }

    #[test]
    fn a_repeat_is_judged_once_until_it_came_twice_as_often() {
        let days =
            |n: u64| -> Vec<Said> { (1..=n).rev().map(|d| said(d, "b", "Paint it")).collect() };
        let first = find(&days(4), &none_of(), &run("b", 4), |_| false);
        let key = first[0].key.clone();
        assert!(find(&days(7), &none_of(), &run("b", 4), |k| k == key).is_empty());
        assert_eq!(
            find(&days(8), &none_of(), &run("b", 4), |k| k == key).len(),
            1
        );
    }
}
