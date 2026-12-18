//! Credentials in conversations are masked by Kingfisher (MongoDB's secret scanner) with its own
//! built-in rules, as they ship: memb keeps no list of its own. Its rules take seconds to load,
//! so the daemon loads them once and masks what the hooks wrote down; a hook never waits for it.
//! Scanning is local: Kingfisher asks no provider unless its `validation` feature is on, and memb
//! does not turn that on.

use kingfisher_scanner::{get_builtin_rules, RulesDatabase, Scanner};
use memb_scroll::{pending, ScrollLimits};
use memb_store::Store;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

const MASK: &str = "[REDACTED]";
/// Rules that could not be loaded are not asked for again before this has passed.
const LOAD_AGAIN: Duration = Duration::from_secs(300);
/// Messages that could not be stored are tried again after this.
const HELD_AGAIN: Duration = Duration::from_secs(3600);

pub struct Masker(Scanner);

impl Masker {
    pub fn load() -> Result<Self, String> {
        let database = get_builtin_rules(None)
            .and_then(RulesDatabase::from_rule_collection)
            .map_err(|_| "the credential rules could not be loaded")?;
        Ok(Self(Scanner::new(Arc::new(database))))
    }

    /// The text with every credential Kingfisher finds replaced by `[REDACTED]`. That includes what
    /// it would not list by itself in a report (`visible: false`), such as the secret half of an AWS
    /// key pair: for masking, a part of a credential is one too.
    pub fn mask(&self, text: &str) -> Result<String, String> {
        let found = self
            .0
            .scan_bytes(text.as_bytes())
            .map_err(|_| "a message could not be scanned")?;
        let spans = found
            .iter()
            .map(|f| (f.location.start_offset, f.location.end_offset))
            .collect();
        Ok(cover(text, spans))
    }
}

/// Replaces the byte ranges, which may overlap and come in any order.
fn cover(text: &str, mut spans: Vec<(usize, usize)>) -> String {
    spans.sort_unstable();
    let (mut out, mut at) = (String::with_capacity(text.len()), 0);
    for (start, end) in spans {
        // Widened to whole characters: never a part of a credential left over.
        let start = text.floor_char_boundary(start);
        let end = text.ceil_char_boundary(end);
        if end <= at {
            continue;
        }
        if start >= at {
            out.push_str(&text[at..start]);
            out.push_str(MASK);
        }
        at = end;
    }
    out.push_str(&text[at..]);
    out
}

/// Moves waiting messages into the scrolls. Keeps the rules once they are loaded.
#[derive(Default)]
pub struct Settler {
    masker: Option<Masker>,
    load_failed: Option<Instant>,
    held: BTreeSet<PathBuf>,
    held_since: Option<Instant>,
}

impl Settler {
    /// Masks and stores the messages that wait. Returns how many files could not be stored: they
    /// stay where they are, and the others do not wait for them.
    pub fn settle(&mut self, store: &Store, limits: &ScrollLimits) -> Result<usize, String> {
        // A switch would refuse every message: they wait, and none counts as one that cannot be stored.
        if memb_scroll::is_memory_disabled(None, &[]) {
            return Ok(self.held.len());
        }
        if self.held_since.is_some_and(|t| t.elapsed() > HELD_AGAIN) {
            self.held.clear();
            self.held_since = None;
        }
        if pending::waiting(store.root())
            .iter()
            .all(|f| self.held.contains(f))
        {
            return Ok(self.held.len());
        }
        if self.load_failed.is_some_and(|t| t.elapsed() < LOAD_AGAIN) {
            return Err("the credential rules could not be loaded".into());
        }
        if self.masker.is_none() {
            let loaded = Masker::load();
            self.load_failed = loaded.is_err().then(Instant::now);
            self.masker = Some(loaded?);
        }
        let masker = self.masker.as_ref().ok_or("no masker")?;
        loop {
            // Scanned before the store is asked for: nobody waits for it.
            let turns = pending::masked(store.root(), &|text| masker.mask(text), &mut self.held);
            if turns.is_empty() {
                break;
            }
            let held = &mut self.held;
            store.with_db(|db| Ok(pending::settle(db, &turns, limits, held)))?;
        }
        if !self.held.is_empty() && self.held_since.is_none() {
            self.held_since = Some(Instant::now());
        }
        Ok(self.held.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_are_covered_whole_whatever_their_order() {
        assert_eq!(cover("abcdefgh", vec![]), "abcdefgh");
        assert_eq!(
            cover("abcdefgh", vec![(5, 6), (1, 3)]),
            "a[REDACTED]de[REDACTED]gh"
        );
        // Overlapping and nested ranges become one.
        assert_eq!(
            cover("abcdefgh", vec![(1, 4), (2, 3), (3, 6)]),
            "a[REDACTED]gh"
        );
        // A range that cuts a character takes all of it.
        assert_eq!(cover("aéb", vec![(2, 3)]), "a[REDACTED]b");
    }

    /// The real rules: invented keys are masked in place, ordinary words are left alone.
    #[test]
    fn kingfisher_masks_keys_and_leaves_ordinary_words() {
        let masker = Masker::load().unwrap();
        let key = format!("{}{}", "AKIA", "Q3EGRT7NPLX5VZ2M");
        let token = format!("{}{}", "ghp_", "R8vK2mZq7LwT4xNc9YbJ3sHd6FgPa1Ue5Xo0");
        let text = format!("naïve – key {key} and token {token}, both invented");
        assert_eq!(
            masker.mask(&text).unwrap(),
            "naïve – key [REDACTED] and token [REDACTED], both invented"
        );
        // Both halves of a key pair: Kingfisher marks the secret half as not worth a line of its own.
        let secret = format!("{}{}", "wJ8kRt2pQz9LmV4nXc7b", "Yh3dFg6sJa1uKe0pTo5W");
        assert_eq!(
            masker
                .mask(&format!(
                    "aws_access_key_id = {key}\naws_secret_access_key = {secret}"
                ))
                .unwrap(),
            "aws_access_key_id = [REDACTED]\naws_secret_access_key = [REDACTED]"
        );
        for plain in [
            "The Secret settings: are on page two",
            "Send it with the bearer credential. Then stop",
            "look for the secret -\nnowhere-else in the folder",
        ] {
            assert_eq!(masker.mask(plain).unwrap(), plain);
        }
    }

    /// What fails is left alone for a while, and then tried again by itself.
    #[test]
    fn failures_are_tried_again_later_and_not_at_once() {
        let root = std::env::temp_dir().join(format!("memb-later-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::open(&root).unwrap();
        let limits = ScrollLimits::default();
        let turn = pending::Turn {
            cli: "cc".into(),
            session: "cc_later".into(),
            messages: vec![memb_scroll::ScrollMessage {
                role: memb_scroll::Role::User,
                content: "hello".into(),
                ts_ms: 1_000,
            }],
            folder: None,
        };
        pending::write_down(store.root(), &turn).unwrap();
        let file = pending::waiting(store.root()).remove(0);
        let ago = |d: Duration| Instant::now().checked_sub(d + Duration::from_secs(1));
        let mut settler = Settler {
            load_failed: Some(Instant::now()),
            ..Default::default()
        };
        assert!(settler.settle(&store, &limits).is_err());
        assert!(
            settler.masker.is_none(),
            "the rules were not asked for again"
        );
        // Held a moment ago: not touched. Held long ago: stored.
        settler.held.insert(file);
        settler.held_since = Some(Instant::now());
        assert_eq!(settler.settle(&store, &limits), Ok(1));
        settler.held_since = ago(HELD_AGAIN);
        settler.load_failed = ago(LOAD_AGAIN);
        assert!(settler.held_since.is_some() && settler.load_failed.is_some());
        assert_eq!(settler.settle(&store, &limits), Ok(0));
        assert!(pending::waiting(store.root()).is_empty());
        drop(store);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The daemon's step as it runs: real rules, a real store, and nothing of the keys in its file.
    #[test]
    fn no_key_reaches_the_store_file() {
        let root = std::env::temp_dir().join(format!("memb-settler-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::open(&root).unwrap();
        let limits = ScrollLimits::default();
        let key = format!("{}{}", "AKIA", "Q3EGRT7NPLX5VZ2M");
        let secret = format!("{}{}", "wJ8kRt2pQz9LmV4nXc7b", "Yh3dFg6sJa1uKe0pTo5W");
        let token = format!("{}{}", "ghp_", "R8vK2mZq7LwT4xNc9YbJ3sHd6FgPa1Ue5Xo0");
        let said = [
            format!("aws_access_key_id = {key}\naws_secret_access_key = {secret}"),
            format!("pushed with {token}, all good"),
        ];
        for (i, content) in said.into_iter().enumerate() {
            let message = memb_scroll::ScrollMessage {
                role: memb_scroll::Role::User,
                content,
                ts_ms: 1_000 + i as u64,
            };
            let turn = pending::Turn {
                cli: "cc".into(),
                session: "cc_keys".into(),
                messages: vec![message],
                folder: None,
            };
            pending::write_down(store.root(), &turn).unwrap();
        }
        let mut settler = Settler::default();
        assert_eq!(settler.settle(&store, &limits), Ok(0));
        assert!(pending::waiting(store.root()).is_empty());
        let scroll = store
            .with_db(|db| memb_scroll::read_scroll(db, "cc_keys"))
            .unwrap()
            .unwrap();
        let texts: Vec<_> = scroll.messages.iter().map(|m| m.content.as_str()).collect();
        assert_eq!(
            texts,
            [
                "aws_access_key_id = [REDACTED]\naws_secret_access_key = [REDACTED]",
                "pushed with [REDACTED], all good"
            ]
        );
        drop(store);
        let mut files = 0;
        for entry in std::fs::read_dir(&root).unwrap().flatten() {
            if !entry.path().is_file() {
                continue;
            }
            files += 1;
            let bytes = std::fs::read(entry.path()).unwrap();
            for k in [&key, &secret, &token] {
                assert!(!bytes.windows(k.len()).any(|w| w == k.as_bytes()));
            }
        }
        assert!(files > 0);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
