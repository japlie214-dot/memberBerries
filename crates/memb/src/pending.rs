//! Messages on their way into the store. A hook has a few seconds and the store may be busy, or
//! the host may end the hook while it waits: a reply lost that way is lost for good, and nobody
//! sees it. So a hook first writes the message to a small file in `pending` beside the store,
//! then stores every file it finds there, oldest first, and removes each one once it is stored.
//! What one hook could not store, the next one does. A message keeps the time it was said, and
//! that time makes storing it twice impossible.

use memb_scroll::{Role, ScrollLimits, ScrollMessage};
use memb_store::Store;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const FOLDER: &str = "pending";
/// With this many files waiting something else is wrong, and no more are written.
const MOST_FILES: usize = 500;
/// A hook stores at most this many at once, so that it answers in time.
const MOST_AT_ONCE: usize = 50;
/// A host that fires its stop event twice does so at once. The same words later are a new reply.
const REPEAT_WITHIN_MS: u64 = 60_000;
/// A half-written file this old belongs to a hook that was ended while it wrote.
const ABANDONED: std::time::Duration = std::time::Duration::from_secs(600);

#[derive(Serialize, Deserialize)]
pub struct Turn {
    pub cli: String,
    pub session: String,
    pub messages: Vec<ScrollMessage>,
}

/// What became of the turn this hook brought.
#[derive(Debug, PartialEq, Eq)]
pub enum Stored {
    New,
    /// The host sent the same reply again.
    Repeat,
}

/// Writes a turn down before the store is asked for. `None` when that is not possible; the
/// caller then stores it directly, as before.
pub fn write_down(root: &Path, turn: &Turn) -> Option<PathBuf> {
    let folder = root.join(FOLDER);
    std::fs::create_dir_all(&folder).ok()?;
    if std::fs::symlink_metadata(&folder).ok()?.is_symlink() || waiting(root).len() >= MOST_FILES {
        return None;
    }
    sweep_half_written(&folder);
    let at = turn.messages.first()?.ts_ms;
    let name = format!("{at:014}-{}", std::process::id());
    let (half, whole) = (
        folder.join(format!("{name}.tmp")),
        folder.join(format!("{name}.json")),
    );
    let done = std::fs::write(&half, serde_json::to_vec(turn).ok()?)
        .and_then(|()| std::fs::rename(&half, &whole));
    if done.is_err() {
        let _ = std::fs::remove_file(&half);
        return None;
    }
    Some(whole)
}

/// Removes what hooks that were ended while writing left behind.
fn sweep_half_written(folder: &Path) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|age| age > ABANDONED));
        if old && path.extension().is_some_and(|x| x == "tmp") && path.is_file() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// The files that wait, oldest first.
fn waiting(root: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(root.join(FOLDER))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort();
    files
}

/// Stores what waits and then `turn`, whose own file is `own`, under one hold of the store lock.
pub fn store_all(
    store: &Store,
    turn: &Turn,
    own: Option<&Path>,
    limits: &ScrollLimits,
) -> Result<Stored, String> {
    store.with_db(|db| {
        let others = waiting(store.root());
        let mut settled = 0;
        for file in others.iter().filter(|f| Some(f.as_path()) != own) {
            if settled == MOST_AT_ONCE {
                break;
            }
            let read = std::fs::read(file)
                .ok()
                .and_then(|b| serde_json::from_slice::<Turn>(&b).ok());
            // One bad file must not keep this hook's own turn out.
            let keep = match read {
                Some(t) => append(db, &t, limits).is_err_and(|e| !e.contains("secret")),
                None => false,
            };
            // One that cannot be stored now waits, and does not use up a place.
            if !keep {
                let _ = std::fs::remove_file(file);
                settled += 1;
            }
        }
        // Another hook may have stored this turn already; `append` then finds it and adds nothing.
        let stored = append(db, turn, limits)?;
        if let Some(file) = own {
            let _ = std::fs::remove_file(file);
        }
        Ok(stored)
    })
}

fn append(
    db: &memb_scroll::Database,
    turn: &Turn,
    limits: &ScrollLimits,
) -> Result<Stored, String> {
    let before = memb_scroll::read_scroll(db, &turn.session)?
        .map(|s| s.messages)
        .unwrap_or_default();
    // Hosts may fire their stop event more than once for a turn.
    if let (Some(last), Some(new)) = (before.last(), turn.messages.last()) {
        let same = last.role == new.role && last.content == new.content;
        let apart = new.ts_ms.abs_diff(last.ts_ms);
        if same && last.role == Role::Assistant && apart > 0 && apart < REPEAT_WITHIN_MS {
            return Ok(Stored::Repeat);
        }
    }
    // Each message is stored by itself, so a hook that was ended in between left only a part.
    for m in &turn.messages {
        let stored = before
            .iter()
            .any(|s| s.ts_ms == m.ts_ms && s.role == m.role && s.content == m.content);
        if stored {
            continue;
        }
        memb_scroll::append_message_at(
            db,
            &turn.session,
            &turn.cli,
            m.role.clone(),
            m.content.clone(),
            true,
            limits,
            m.ts_ms,
        )?;
    }
    Ok(Stored::New)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(session: &str, role: Role, text: &str, at: u64) -> Turn {
        Turn {
            cli: "cc".into(),
            session: session.into(),
            messages: vec![ScrollMessage {
                role,
                content: text.into(),
                ts_ms: at,
            }],
        }
    }

    #[test]
    fn what_one_hook_could_not_store_the_next_one_does_once_and_in_order() {
        let root = std::env::temp_dir().join(format!("memb-pending-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::open(&root).unwrap();
        let limits = ScrollLimits::default();
        let texts = || {
            let s = store.with_db(|db| memb_scroll::read_scroll(db, "cc_a"));
            let list = s.unwrap().map(|s| s.messages).unwrap_or_default();
            list.into_iter().map(|m| m.content).collect::<Vec<_>>()
        };
        // Two hooks that were cut off before they could store anything, and a damaged file.
        let lost = turn("cc_a", Role::Assistant, "the lost reply", 20);
        let lost_file = write_down(&root, &lost).unwrap();
        write_down(&root, &turn("cc_a", Role::User, "the question", 10)).unwrap();
        std::fs::write(root.join(FOLDER).join("0-1.json"), "{").unwrap();

        let next = turn("cc_a", Role::User, "the next question", 30);
        let own = write_down(&root, &next);
        assert_eq!(
            store_all(&store, &next, own.as_deref(), &limits),
            Ok(Stored::New)
        );
        assert_eq!(
            texts(),
            ["the question", "the lost reply", "the next question"]
        );
        assert!(waiting(&root).is_empty());

        // The cut-off hook was only slow: it adds nothing a second time.
        assert_eq!(
            store_all(&store, &lost, Some(&lost_file), &limits),
            Ok(Stored::New)
        );
        assert_eq!(texts().len(), 3);

        // The same reply fired twice by the host is a repeat; the same words later on are not.
        let reply = turn("cc_a", Role::Assistant, "done", 40);
        store_all(&store, &reply, None, &limits).unwrap();
        let again = turn("cc_a", Role::Assistant, "done", 41);
        assert_eq!(store_all(&store, &again, None, &limits), Ok(Stored::Repeat));
        assert_eq!(texts().len(), 4);
        let later = turn("cc_a", Role::Assistant, "done", 41 + REPEAT_WITHIN_MS);
        assert_eq!(store_all(&store, &later, None, &limits), Ok(Stored::New));
        assert_eq!(texts().len(), 5);

        // A turn of two messages whose hook was ended after the first: only the rest is added.
        let mut pair = turn("agy_b", Role::User, "ask", 50);
        store_all(&store, &pair, None, &limits).unwrap();
        pair.messages.push(ScrollMessage {
            role: Role::Assistant,
            content: "answer".into(),
            ts_ms: 50,
        });
        for _ in 0..2 {
            store_all(&store, &pair, None, &limits).unwrap();
        }
        let b = store.with_db(|db| memb_scroll::read_scroll(db, "agy_b"));
        let b: Vec<String> = b
            .unwrap()
            .unwrap()
            .messages
            .into_iter()
            .map(|m| m.content)
            .collect();
        assert_eq!(b, ["ask", "answer"]);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
