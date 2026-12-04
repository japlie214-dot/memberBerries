//! T061: a node's type is called `form`. The old name `kind` is still read, but nothing a user or
//! an agent reads may advertise it: not the docs, the skill text in the packages, the example
//! config, nor the scripts' tool calls. (The tool schemas and replies are checked in stdio.rs.)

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

/// A line may name the old field only to say that it is the old name (it then mentions 0.23.0).
fn stray_kind(text: &str) -> Vec<String> {
    text.lines()
        .filter(|l| {
            (l.contains("`kind`") || l.contains("\"kind\"") || l.contains("<kind>"))
                && !l.contains("0.23.0")
        })
        .map(|l| l.chars().take(120).collect())
        .collect()
}

#[test]
fn docs_skills_config_and_scripts_never_advertise_the_old_kind_name() {
    let root = repo();
    let mut files = vec![root.join("README.md"), root.join("config.example.toml")];
    files_under(&root.join("wiki"), &["md"], &mut files);
    files_under(&root.join("packages"), &["md", "json", "toml"], &mut files);
    files_under(&root.join("scripts"), &["py", "ps1"], &mut files);
    let mut stray = vec![];
    for f in &files {
        let Ok(text) = fs::read_to_string(f) else {
            continue;
        };
        // These rehearsal scripts drive OLD binaries, whose input really is `kind`.
        if f.file_name().is_some_and(|n| {
            n == "migration-rehearsal.py"
                || n == "form-compat-rehearsal.py"
                || n == "pocket-compat-rehearsal.py"
        }) {
            continue;
        }
        for line in stray_kind(&text) {
            stray.push(format!(
                "{}: {line}",
                f.strip_prefix(&root).unwrap().display()
            ));
        }
    }
    assert!(
        stray.is_empty(),
        "the old name `kind` is still advertised:\n{}",
        stray.join("\n")
    );
    assert!(
        files.len() > 10,
        "the scan found too few files ({})",
        files.len()
    );
}

#[test]
fn the_scan_notices_a_stray_kind_and_lets_the_alias_node_through() {
    assert_eq!(stray_kind("| `remember` | `title`, `kind` |").len(), 1);
    assert_eq!(stray_kind("{\"kind\": \"topic\"}").len(), 1);
    assert!(stray_kind("Before 0.23.0 the field was called `kind`; it is still read.").is_empty());
    assert!(stray_kind("it names the kind of failure").is_empty());
}
