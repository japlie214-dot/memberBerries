//! T064: the atomic object is a node. The old word survives only where it is part of a file or wire
//! format that older programs read (the persisted keys, the legacy v1 project file, redb table names,
//! the evidence-packet hash), in the compatibility aliases (`max_notes`, `--note`), and in text that
//! says it is history (a line that names version 0.24.0). The tool schemas, the server instructions and
//! every reply are checked in stdio.rs.

use std::fs;
use std::path::{Path, PathBuf};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn files_under(dir: &Path, exts: &[&str], out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n == "target") {
                continue;
            }
            files_under(&p, exts, out);
        } else if p
            .extension()
            .and_then(|x| x.to_str())
            .is_some_and(|x| exts.contains(&x))
        {
            out.push(p);
        }
    }
}

/// The old word as a word: `note`, `notes`, `Note`, `NoteStatus`, `old_note`, `note_id`; not `notice`,
/// `denote`, `Noted` or `TableDoesNotExist`.
fn says_note(line: &str) -> bool {
    let b = line.as_bytes();
    let lower = line.to_ascii_lowercase();
    let mut from = 0;
    while let Some(at) = lower[from..].find("note") {
        let i = from + at;
        let end = i + 4;
        let before_ok = i == 0
            || !b[i - 1].is_ascii_alphabetic()
            || (b[i] == b'N' && b[i - 1].is_ascii_lowercase());
        let mut after = end;
        if after < b.len() && b[after] == b's' {
            after += 1;
        }
        let after_ok = after >= b.len() || !b[after].is_ascii_lowercase();
        if before_ok && after_ok {
            return true;
        }
        from = end;
    }
    false
}

/// The compatibility names that keep the old word. Each is masked out of the line where it
/// appears, and only that occurrence: any other use of the old word on the same line is still
/// caught (T068; before, one allowed name let the whole line through).
const ALLOWED: &[&str] = &[
    "notes_v2",    // a redb table name is part of the file format
    "\"note_id\"", // persisted key of a revision, a ledger row and the embedding wire
    "`note_id`",
    "\\\"notes\\\"", // the legacy fixture inside a raw string
    "related_note_ids",
    "max_notes",            // the config key before 0.24.0, still accepted
    "--note",               // the CLI flag before 0.24.0, still accepted
    "\"notes\"",            // the legacy v1 project file and its migration test fixtures
    "note:{}:{}", // the evidence-packet hash input: changing it would re-judge every packet
    "called these `notes`", // the store's comment on the v0.3.0 file format
];

/// Lines that are about the rename itself may name the old word: they carry the version that
/// made it. This is the only marker that excuses a whole line.
const HISTORY_MARKER: &str = "0.24.0";

/// True when the line uses the old word outside an allowed compatibility name.
fn offends(line: &str) -> bool {
    if !says_note(line) || line.contains(HISTORY_MARKER) {
        return false;
    }
    let mut rest = line.as_bytes().to_vec();
    for a in ALLOWED {
        mask_exact(&mut rest, a.as_bytes());
    }
    says_note(&String::from_utf8_lossy(&rest))
}

/// Blanks every occurrence of `token` that stands alone: an occurrence glued to a letter, digit
/// or underscore on either side (`max_notes_limit`, `xnotes_v2`) is a different name and stays.
fn mask_exact(line: &mut [u8], token: &[u8]) {
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut i = 0;
    while i + token.len() <= line.len() {
        if &line[i..i + token.len()] == token {
            let end = i + token.len();
            let before_ok = i == 0 || !word(token[0]) || !word(line[i - 1]);
            let after_ok = end == line.len() || !word(token[token.len() - 1]) || !word(line[end]);
            if before_ok && after_ok {
                line[i..end].fill(b' ');
                i = end;
                continue;
            }
        }
        i += 1;
    }
}

fn offenders(root: &Path, files: &[PathBuf], skip: &[&str]) -> Vec<String> {
    let mut out = vec![];
    for f in files {
        let name = f.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if skip.contains(&name) {
            continue;
        }
        let Ok(text) = fs::read_to_string(f) else {
            continue;
        };
        for (n, line) in text.lines().enumerate() {
            if offends(line) {
                out.push(format!(
                    "{}:{}: {}",
                    f.strip_prefix(root).unwrap().display(),
                    n + 1,
                    line.trim().chars().take(110).collect::<String>()
                ));
            }
        }
    }
    out
}

#[test]
fn docs_skills_config_scripts_and_sources_say_node_not_note() {
    let root = repo();
    let mut docs = vec![root.join("README.md"), root.join("config.example.toml")];
    files_under(&root.join("wiki"), &["md"], &mut docs);
    files_under(&root.join("packages"), &["md", "json", "toml"], &mut docs);
    files_under(&root.join("scripts"), &["py", "ps1"], &mut docs);
    let mut sources = vec![];
    for c in fs::read_dir(root.join("crates")).unwrap().flatten() {
        files_under(&c.path().join("src"), &["rs", "html"], &mut sources);
    }
    // These tests and scripts drive OLD programs, so they must name what the old replies said.
    let skip = [
        "migration-rehearsal.py",
        "form-compat-rehearsal.py",
        "node-compat-rehearsal.py",
        "node_rename.rs",
        // The battle-test worlds are English conversations between a user and an assistant, where
        // "note" and "notes" are ordinary words (meeting notes, release notes); they never name a node.
        "preflight.py",
        "run_injection.py",
        "run_injection_week.py",
        "world_judge.py",
        "world_mini.py",
        "world_s1.py",
    ];
    let mut bad = offenders(&root, &docs, &skip);
    bad.extend(offenders(&root, &sources, &skip));
    assert!(
        bad.is_empty(),
        "the old word is still used:\n{}",
        bad.join("\n")
    );
    assert!(
        docs.len() > 10 && sources.len() > 15,
        "the scan found too few files ({} docs, {} sources)",
        docs.len(),
        sources.len()
    );
}

#[test]
fn the_scan_notices_the_old_word_and_lets_the_compatibility_names_through() {
    for line in [
        "a note about orchards",
        "the Notes list",
        "struct NoteStatus {",
        "let old_note = 1;",
        "Vec<Note>",
        "\"note\": 5",
    ] {
        assert!(says_note(line), "{line}");
    }
    for line in [
        "a notice",
        "denote x",
        "TableDoesNotExist",
        "Noted that",
        "nodes and nodes",
    ] {
        assert!(!says_note(line), "{line}");
    }
    assert!(!offends("`max_notes` is still accepted"));
    assert!(!offends("#[serde(rename = \"note_id\")]"));
    assert!(!offends("the --note flag (renamed in 0.24.0) still works"));
    assert!(offends("a note about orchards"));
}

/// T068: an allowed compatibility name excuses only itself, never a near-miss use of the old
/// word next to it on the same line.
#[test]
fn an_allowed_name_does_not_excuse_the_old_word_elsewhere_on_its_line() {
    for line in [
        "`max_notes` is still accepted; each note is kept",
        "#[serde(rename = \"note_id\")] // the note this revision belongs to",
        "read notes_v2 and return the Notes",
        "--note <id> shows one note",
        "max_notes_limit",
        "a \"note_id\" plus old_note",
    ] {
        assert!(offends(line), "a near-miss slipped through: {line}");
    }
}
