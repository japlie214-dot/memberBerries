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
    let Ok(entries) = fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n == "target") {
                continue;
            }
            files_under(&p, exts, out);
        } else if p.extension().and_then(|x| x.to_str()).is_some_and(|x| exts.contains(&x)) {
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
        let before_ok = i == 0 || !b[i - 1].is_ascii_alphabetic() || (b[i] == b'N' && b[i - 1].is_ascii_lowercase());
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

/// What is allowed to keep the old word, by substring of the line.
const ALLOWED: &[&str] = &[
    "0.24.0",         // a line that says it is about the rename
    "notes_v2",       // a redb table name is part of the file format
    "TableDoesNotExist",
    "\"note_id\"",    // persisted key of a revision, a ledger row and the embedding wire
    "`note_id`",
    "called these `notes`",
    "\\\"notes\\\"", // the legacy fixture inside a raw string
    "related_note_ids",
    "max_notes",      // the config key before 0.24.0, still accepted
    "--note",         // the CLI flag before 0.24.0, still accepted
    "\"notes\"",      // the legacy v1 project file and its migration test fixtures
    "note:{}:{}",     // the evidence-packet hash input: changing it would re-judge every packet
    "note-taking",
    "node-compat",
    "note/notes",     // the rehearsal scripts' own words about old replies
    "LegacyNode",
    "projects_v1",
];

fn offenders(root: &Path, files: &[PathBuf], skip: &[&str]) -> Vec<String> {
    let mut out = vec![];
    for f in files {
        let name = f.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if skip.contains(&name) {
            continue;
        }
        let Ok(text) = fs::read_to_string(f) else { continue };
        for (n, line) in text.lines().enumerate() {
            if says_note(line) && !ALLOWED.iter().any(|a| line.contains(a)) {
                out.push(format!("{}:{}: {}", f.strip_prefix(root).unwrap().display(), n + 1, line.trim().chars().take(110).collect::<String>()));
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
    let skip = ["migration-rehearsal.py", "form-compat-rehearsal.py", "node_rename.rs"];
    let mut bad = offenders(&root, &docs, &skip);
    bad.extend(offenders(&root, &sources, &skip));
    assert!(bad.is_empty(), "the old word is still used:\n{}", bad.join("\n"));
    assert!(docs.len() > 10 && sources.len() > 15, "the scan found too few files ({} docs, {} sources)", docs.len(), sources.len());
}

#[test]
fn the_scan_notices_the_old_word_and_lets_the_compatibility_names_through() {
    for line in ["a note about orchards", "the Notes list", "struct NoteStatus {", "let old_note = 1;", "Vec<Note>", "\"note\": 5"] {
        assert!(says_note(line), "{line}");
    }
    for line in ["a notice", "denote x", "TableDoesNotExist", "Noted that", "nodes and nodes"] {
        assert!(!says_note(line), "{line}");
    }
    let allowed = |l: &str| ALLOWED.iter().any(|a| l.contains(a));
    assert!(allowed("`max_notes` is still accepted"));
    assert!(allowed("#[serde(rename = \"note_id\")]"));
    assert!(!allowed("a note about orchards"));
}
