//! Messages on their way into the scrolls. A hook has a few seconds, and the host may end it at any
//! moment, so it only writes the message to a small file in `pending` beside the store. The daemon
//! masks what waits there and stores it (`settle`), oldest first, and removes each file once its
//! messages are stored. So no message is lost to a busy store, and no credential reaches the
//! store unmasked. A message keeps the time it was said, and that time makes storing it twice
//! impossible.

use crate::{append_message_at, read_scroll, Role, ScrollLimits, ScrollMessage};
use redb::Database;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

const FOLDER: &str = "pending";
/// Messages wait while the daemon is off. With this many something is wrong, and no more are
/// written: weeks of heavy use.
const MOST_FILES: usize = 20_000;
/// One `settle` stores at most this many, so that it does not hold the store for long.
pub const MOST_AT_ONCE: usize = 50;
/// A host that fires its stop event twice does so at once. The same words later are a new reply.
const REPEAT_WITHIN_MS: u64 = 60_000;
/// A half-written file this old belongs to a hook that was ended while it wrote.
const ABANDONED: Duration = Duration::from_secs(600);

#[derive(Debug, Serialize, Deserialize)]
pub struct Turn {
    pub cli: String,
    pub session: String,
    pub messages: Vec<ScrollMessage>,
    /// The name of the project folder it was said in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
}

/// Writes a turn down. An error means that nothing was kept.
pub fn write_down(root: &Path, turn: &Turn) -> Result<(), String> {
    let folder = root.join(FOLDER);
    let failed = |_| "a message could not be written down".to_string();
    std::fs::create_dir_all(&folder).map_err(failed)?;
    if std::fs::symlink_metadata(&folder)
        .map_err(failed)?
        .is_symlink()
    {
        return Err("the pending folder is a link".into());
    }
    if waiting(root).len() >= MOST_FILES {
        return Err("too many messages wait for the daemon".into());
    }
    sweep_half_written(&folder);
    let at = turn.messages.first().ok_or("an empty turn")?.ts_ms;
    let name = format!("{at:014}-{}", std::process::id());
    let (half, whole) = (
        folder.join(format!("{name}.tmp")),
        folder.join(format!("{name}.json")),
    );
    let bytes = serde_json::to_vec(turn).map_err(|e| e.to_string())?;
    std::fs::write(&half, bytes)
        .and_then(|()| std::fs::rename(&half, &whole))
        .map_err(|e| {
            let _ = std::fs::remove_file(&half);
            failed(e)
        })
}

/// A host compacted the session while the store was busy: the next hook of the session forgets what
/// it was shown (see `forget_shown`). A session that never goes on leaves the empty file behind,
/// which `sweep_half_written` removes.
pub fn forget_later(root: &Path, session: &str) -> Result<(), String> {
    let folder = root.join(FOLDER);
    std::fs::create_dir_all(&folder)
        .and_then(|()| std::fs::write(folder.join(format!("{session}.forget")), ""))
        .map_err(|_| "a compaction could not be written down".into())
}

/// Forgets what the session was shown if `forget_later` asked for it.
pub fn forget_now(root: &Path, db: &Database, session: &str) -> Result<(), String> {
    let file = root.join(FOLDER).join(format!("{session}.forget"));
    if file.is_file() {
        crate::forget_shown(db, session)?;
        let _ = std::fs::remove_file(file);
    }
    Ok(())
}

/// Removes what hooks that were ended while writing left behind, and what `forget_later` left for
/// sessions that did not go on.
fn sweep_half_written(folder: &Path) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        let keep = match path.extension().and_then(|x| x.to_str()) {
            Some("tmp") => ABANDONED,
            Some("forget") => ABANDONED * 1000,
            _ => continue,
        };
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|age| age > keep));
        if old && path.is_file() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// The files that wait, oldest first.
pub fn waiting(root: &Path) -> Vec<PathBuf> {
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

/// The oldest waiting turns with their texts masked, without the files in `held`. A file whose text
/// `mask` cannot judge stays and joins them, so that it is not in the way of the others, and so
/// does a damaged file.
pub fn masked(
    root: &Path,
    mask: &dyn Fn(&str) -> Result<String, String>,
    held: &mut BTreeSet<PathBuf>,
) -> Vec<(PathBuf, Turn)> {
    let mut ready = Vec::new();
    for file in waiting(root) {
        if ready.len() == MOST_AT_ONCE {
            break;
        }
        if held.contains(&file) {
            continue;
        }
        let Ok(bytes) = std::fs::read(&file) else {
            continue;
        };
        let Ok(mut turn) = serde_json::from_slice::<Turn>(&bytes) else {
            held.insert(file);
            continue;
        };
        let clean = turn
            .messages
            .iter_mut()
            .try_for_each(|m| mask(&m.content).map(|text| m.content = text));
        if clean.is_ok() {
            ready.push((file, turn));
        } else {
            held.insert(file);
        }
    }
    ready
}

/// Stores the turns and removes their files. Returns how many files are done. One that cannot be
/// stored or removed stays and joins `held`, so that it does not keep the others out.
pub fn settle(
    db: &Database,
    turns: &[(PathBuf, Turn)],
    limits: &ScrollLimits,
    held: &mut BTreeSet<PathBuf>,
) -> usize {
    let mut done = 0;
    for (file, turn) in turns {
        if append(db, turn, limits).is_ok() && std::fs::remove_file(file).is_ok() {
            done += 1;
        } else {
            held.insert(file.clone());
        }
    }
    done
}

fn append(db: &Database, turn: &Turn, limits: &ScrollLimits) -> Result<(), String> {
    let before = read_scroll(db, &turn.session)?
        .map(|s| s.messages)
        .unwrap_or_default();
    // Hosts may fire their stop event more than once for a turn. Only the whole turn said again is
    // a repeat: the same answer to a new question is not.
    if let (Some(last), Some(new)) = (before.last(), turn.messages.last()) {
        let tail = &before[before.len().saturating_sub(turn.messages.len())..];
        let same = tail.len() == turn.messages.len()
            && tail
                .iter()
                .zip(&turn.messages)
                .all(|(a, b)| a.role == b.role && a.content == b.content);
        let apart = new.ts_ms.abs_diff(last.ts_ms);
        if same && last.role == Role::Assistant && apart > 0 && apart < REPEAT_WITHIN_MS {
            return Ok(());
        }
    }
    // Each message is stored by itself, so a process that was ended in between left only a part.
    for m in &turn.messages {
        let stored = before
            .iter()
            .any(|s| s.ts_ms == m.ts_ms && s.role == m.role && s.content == m.content);
        if stored {
            continue;
        }
        append_message_at(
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
    match &turn.folder {
        Some(folder) => crate::set_session_folder(db, &turn.session, folder),
        None => Ok(()),
    }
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
            folder: Some("pier".into()),
        }
    }

    #[test]
    fn what_waits_is_masked_and_stored_once_and_in_order() {
        let root = std::env::temp_dir().join(format!("memb-pending-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let db = Database::create(root.join("t.redb")).unwrap();
        let limits = ScrollLimits::default();
        let texts = |session: &str| {
            let s = read_scroll(&db, session).unwrap();
            let list = s.map(|s| s.messages).unwrap_or_default();
            list.into_iter().map(|m| m.content).collect::<Vec<_>>()
        };
        let mask = |text: &str| match text {
            "unreadable" => Err("not judged".to_string()),
            _ => Ok(text.replace("KEY-1", "[REDACTED]")),
        };
        let run = || {
            let mut held = BTreeSet::new();
            let turns = masked(&root, &mask, &mut held);
            settle(&db, &turns, &limits, &mut held)
        };
        let tell = |t: &Turn| write_down(&root, t).unwrap();

        // Written out of order, with a damaged file and one that cannot be judged between them.
        tell(&turn("cc_a", Role::Assistant, "use KEY-1 for it", 20));
        tell(&turn("cc_a", Role::User, "the question", 10));
        tell(&turn("cc_b", Role::User, "unreadable", 15));
        std::fs::write(root.join(FOLDER).join("0-1.json"), "{").unwrap();
        assert_eq!(run(), 2);
        assert_eq!(texts("cc_a"), ["the question", "use [REDACTED] for it"]);
        assert!(texts("cc_b").is_empty());
        let folders = crate::session_folders(&db).unwrap();
        assert_eq!(folders.get("cc_a").map(String::as_str), Some("pier"));
        // What was not judged still waits, and so does the damaged file.
        assert_eq!(waiting(&root).len(), 2);
        for file in waiting(&root) {
            std::fs::remove_file(file).unwrap();
        }

        // Stored, but ended before the file was removed: nothing is added a second time.
        tell(&turn("cc_a", Role::Assistant, "use KEY-1 for it", 20));
        assert_eq!((run(), texts("cc_a").len()), (1, 2));

        // The same reply fired twice by the host is a repeat; the same words later on are not.
        for (at, len) in [(40, 3), (41, 3), (41 + REPEAT_WITHIN_MS, 4)] {
            tell(&turn("cc_a", Role::Assistant, "done", at));
            assert_eq!((run(), texts("cc_a").len()), (1, len));
        }

        // A turn of two messages that was stored in part: only the rest is added.
        let mut pair = turn("agy_b", Role::User, "ask", 50);
        tell(&pair);
        run();
        pair.messages.push(ScrollMessage {
            role: Role::Assistant,
            content: "answer".into(),
            ts_ms: 50,
        });
        tell(&pair);
        run();
        assert_eq!(texts("agy_b"), ["ask", "answer"]);

        // The same answer to a new question a moment later is a turn of its own; the whole turn
        // fired twice is not.
        for (at, ask, len) in [(60, "ask again", 4), (70, "ask again", 4)] {
            pair.messages[0].content = ask.into();
            pair.messages.iter_mut().for_each(|m| m.ts_ms = at);
            tell(&pair);
            run();
            assert_eq!(texts("agy_b").len(), len);
        }
        drop(db);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn files_that_cannot_be_stored_do_not_stop_the_newer_ones() {
        let root = std::env::temp_dir().join(format!("memb-held-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let db = Database::create(root.join("t.redb")).unwrap();
        let limits = ScrollLimits::default();
        // The scroll of this session cannot be read any more.
        let w = db.begin_write().unwrap();
        w.open_table(crate::SCROLLS_TABLE)
            .unwrap()
            .insert("cc_broken", b"not a scroll".as_slice())
            .unwrap();
        w.commit().unwrap();
        for i in 0..MOST_AT_ONCE as u64 {
            write_down(&root, &turn("cc_broken", Role::User, "stuck", 100 + i)).unwrap();
        }
        write_down(&root, &turn("cc_fine", Role::User, "newer", 900)).unwrap();
        let mut held = BTreeSet::new();
        let mut pass = || {
            let turns = masked(&root, &|t| Ok(t.to_string()), &mut held);
            (turns.len(), settle(&db, &turns, &limits, &mut held))
        };
        assert_eq!(pass(), (MOST_AT_ONCE, 0));
        assert_eq!(pass(), (1, 1), "the newer message gets its turn");
        assert_eq!(pass(), (0, 0));
        assert_eq!(
            read_scroll(&db, "cc_fine").unwrap().unwrap().messages.len(),
            1
        );
        assert_eq!(waiting(&root).len(), MOST_AT_ONCE, "nothing is thrown away");
        drop(db);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
