//! What kind of failure a store error is. The store reports failures as text; this is the one
//! place that turns that text into a small fixed set of kinds, so callers (the MCP server's
//! replies, the local error log, `memb doctor`) never have to match message text themselves.
//!
//! The patterns are the store's own fixed messages and the operating system or redb texts for a
//! lock, a missing or unwritable folder and a damaged file. Anything not recognised is `Internal`.
//!
//! What is enforced: the test `every_error_literal_in_the_store_source_has_a_kind` reads the
//! source of `lib.rs`, collects every string literal inside an `Err(..)`, `ok_or(..)`,
//! `ok_or_else(..)` or `map_err(..)` call (outside the test modules) and fails when one of them
//! classifies as `Internal`. A new store message written in one of those forms therefore cannot
//! be added without a kind. What is NOT enforced: messages built some other way (a literal kept
//! in a variable, a message from another crate, the text of an operating system or redb error,
//! which is matched by the patterns below and checked only against the samples in the tests).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// Another process holds the store (retrying later works).
    Busy,
    /// The data folder or its lock file cannot be used (missing, not writable, blocked).
    DataFolder,
    /// The store file is damaged or its content is inconsistent.
    Damaged,
    /// The store holds as many nodes as it may.
    LimitReached,
    /// A node, parent or revision that the call names does not exist.
    NotFound,
    /// The node exists but was retracted or superseded.
    NotActive,
    /// The caller's request was refused (bad input, a rollback that cannot apply, a rule the
    /// store enforces); the message may quote what the caller sent, so it is never repeated.
    Invalid,
    /// Anything else.
    Internal,
}

impl ErrorKind {
    /// A short fixed word for the local log and for `memb doctor`.
    pub fn label(self) -> &'static str {
        match self {
            ErrorKind::Busy => "busy",
            ErrorKind::DataFolder => "data-folder",
            ErrorKind::Damaged => "damaged",
            ErrorKind::LimitReached => "limit",
            ErrorKind::NotFound => "not-found",
            ErrorKind::NotActive => "not-active",
            ErrorKind::Invalid => "invalid",
            ErrorKind::Internal => "internal",
        }
    }

    /// Is this a failure of the machine or the store (worth a line in the local log), as opposed
    /// to a caller mistake?
    pub fn is_fault(self) -> bool {
        matches!(
            self,
            ErrorKind::Busy | ErrorKind::DataFolder | ErrorKind::Damaged | ErrorKind::Internal
        )
    }
}

pub fn classify(error: &str) -> ErrorKind {
    let m = error.to_ascii_lowercase();
    let has = |s: &str| m.contains(s);
    if m.starts_with("timed out waiting for os lock")
        || has("database already open")
        || (has("already open") && has("lock"))
        || has("os error 32")
        || has("os error 33")
        || has("being used by another process")
        || has("locked a portion")
    {
        return ErrorKind::Busy;
    }
    if m.starts_with("store reached its node limit")
        || m.starts_with("pocket limit reached")
        || m.starts_with("pocket attaches at most")
        || m.starts_with("trash is full")
    {
        return ErrorKind::LimitReached;
    }
    // The caller asked for something the store refuses. Before the damage patterns: "unsupported
    // or inconsistent revision" is a rollback that cannot apply, not a damaged file.
    if m.starts_with("invalid properties json")
        || m.starts_with("query exceeds")
        || m.starts_with("pocket id is ")
        || m.starts_with("pocket is switched off")
        || m.starts_with("pocket is read-only")
        || m.starts_with("pocket title or description")
        || m.starts_with("a pocket with that id already exists")
        || m.starts_with("form is not attached to this pocket")
        || m.starts_with("form name is not valid")
        || m.starts_with("too many distinct form names")
        || m.starts_with("a custom form is checked against")
        || m.starts_with("pocket changed: node count is")
        || m.starts_with("pocket trash entry already exists")
        || m.starts_with("migrate_to_topic_id applies")
        || has("dependent node(s)")
        || m.starts_with("give between")
        || m.starts_with("supersede is restricted")
        || (m.starts_with("all ") && has("start places are taken"))
        || m.starts_with("a merge needs")
        || m.starts_with("the two lessons count in")
        || m.starts_with("the details of the two lessons")
        || m.starts_with("migrate_to_topic_id must")
        || m.starts_with("unsupported or inconsistent revision")
        || m.starts_with("rollback conflict")
        || m.starts_with("before-image does not satisfy")
        || has("cannot be rolled back")
        || has("sole-linked fact")
        || (has(" edge target ") && has("must have form"))
    {
        return ErrorKind::Invalid;
    }
    if m == "no such pocket" || m == "no such trash entry" {
        return ErrorKind::NotFound;
    }
    if ((m.starts_with("node ") || m.starts_with("revision ")) && m.ends_with(" not found"))
        || (m.starts_with("edge target node ") && m.ends_with(" does not exist"))
        || (m.starts_with("migrate_to_topic_id ") && m.ends_with(" does not exist"))
    {
        return ErrorKind::NotFound;
    }
    if m.starts_with("cannot update non-active")
        || m.starts_with("cannot retract non-active")
        || m.starts_with("cannot supersede non-active")
        || (m.starts_with("edge target node ") && m.ends_with(" is not active"))
    {
        return ErrorKind::NotActive;
    }
    if m.starts_with("create data dir")
        || m.starts_with("memb_data_dir ")
        || m.starts_with("open lock file")
        || m.starts_with("the pockets folder is not a plain folder")
        || m.starts_with("os lock failed")
        || has("access is denied")
        || has("permission denied")
        || has("os error 5")
        || has("os error 3")
        || has("cannot find the path")
        || has("no such file or directory")
        || has("read-only")
    {
        return ErrorKind::DataFolder;
    }
    if has("corrupt")
        || has("checksum")
        || has("key/id mismatch")
        || has("counter collision")
        || (has("counter") && (has("invalid") || has("missing") || has("overflow")))
        || has("migration marker removed")
        || has("legacy projects changed")
        || m.starts_with("legacy table unavailable")
        || m.starts_with("legacy snapshot unavailable")
        || has("store metadata unavailable")
        || has("inconsistent")
        || has("aborting migration")
        || has("aborting v1->v2 migration")
        || has("migration id overflow")
        || m.starts_with("revision has no ")
        || m.starts_with("pocket metadata is damaged")
        || has("not a redb")
        || has("magic")
        || has("repair")
        || has("upgrade")
        || m.starts_with("open redb")
        || m.starts_with("compact redb")
    {
        return ErrorKind::Damaged;
    }
    ErrorKind::Internal
}

/// Every string literal inside an `Err(..)`, `ok_or(..)`, `ok_or_else(..)` or `map_err(..)` call
/// of `source`, in order. A small scanner (it follows parentheses and string literals), not a
/// parser; the test that uses it checks that it finds a sane number of them.
#[cfg(test)]
fn error_literals(source: &str) -> Vec<String> {
    let source = source.replace("\r\n", "\n");
    let source = match source.find("#[cfg(test)]\nmod ") {
        Some(end) => &source[..end],
        None => &source[..],
    };
    let bytes = source.as_bytes();
    let mut found = Vec::new();
    for marker in ["Err(", "ok_or(", "ok_or_else(", "map_err("] {
        let mut from = 0;
        while let Some(at) = source[from..].find(marker) {
            let start = from + at + marker.len();
            from = start;
            // `Err(` must be a whole word, not the end of a longer name.
            if marker == "Err("
                && start > 4
                && (bytes[start - 5].is_ascii_alphanumeric() || bytes[start - 5] == b'_')
            {
                continue;
            }
            let (mut depth, mut i) = (1usize, start);
            while i < bytes.len() && depth > 0 {
                match bytes[i] {
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    b'"' => {
                        let mut text = String::new();
                        i += 1;
                        while i < bytes.len() && bytes[i] != b'"' {
                            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                                i += 1;
                                text.push(if bytes[i] == b'n' {
                                    ' '
                                } else {
                                    bytes[i] as char
                                });
                            } else {
                                text.push(bytes[i] as char);
                            }
                            i += 1;
                        }
                        found.push(text);
                    }
                    _ => {}
                }
                i += 1;
            }
        }
    }
    found
}

/// A literal as the store would print it: every `{..}` placeholder replaced by a number.
#[cfg(test)]
fn sample_of(literal: &str) -> String {
    let (mut out, mut skipping) = (String::new(), false);
    for c in literal.chars() {
        match (c, skipping) {
            ('{', false) => {
                skipping = true;
                out.push('1');
            }
            ('}', true) => skipping = false,
            (_, true) => {}
            (c, false) => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_error_literal_in_the_store_source_has_a_kind() {
        let mut found = error_literals(include_str!("lib.rs"));
        found.extend(error_literals(include_str!("pocket.rs")));
        // The scanner must see the messages it is meant to guard (a broken scanner finds none).
        assert!(
            found.len() >= 60,
            "the scanner found only {} literals",
            found.len()
        );
        for must in [
            "legacy table unavailable",
            "migration ID overflow",
            "timed out waiting for OS lock",
            "aborting v1->v2 migration",
        ] {
            assert!(
                found.iter().any(|l| l.contains(must)),
                "the scanner did not see {must:?}"
            );
        }
        let mut unclassified: Vec<String> = found
            .iter()
            .map(|l| sample_of(l))
            .filter(|sample| classify(sample) == ErrorKind::Internal)
            .collect();
        unclassified.sort();
        unclassified.dedup();
        assert!(
            unclassified.is_empty(),
            "these store error literals have no kind in kind.rs (add a pattern):\n{}",
            unclassified.join("\n")
        );
    }

    #[test]
    fn the_scanner_reads_literals_inside_error_calls_only() {
        let source = "fn f() { let _ = meta.get(\"not an error\"); Err(format!(\"bad {x}\\n thing\"))?; a.ok_or(\"missing {y}\")?; b.map_err(|e| format!(\"open: {e}\"))?; SomeErr(\"no\"); }\n#[cfg(test)]\nmod tests { fn t() { Err(\"in tests\") } }";
        let mut found = error_literals(source);
        found.sort();
        assert_eq!(
            found,
            vec![
                "bad {x}  thing".to_string(),
                "missing {y}".to_string(),
                "open: {e}".to_string()
            ]
        );
        assert_eq!(sample_of("bad {x} and {:?}"), "bad 1 and 1");
    }

    #[test]
    fn the_messages_hit_on_every_open_and_by_migration_are_damage() {
        for text in [
            "legacy table unavailable: Table 'projects_v1' does not exist",
            "legacy snapshot unavailable: x",
            "aborting v1->v2 migration: failed to deserialize legacy project 'a': x",
            "aborting v1->v2 migration: count mismatch (expected 3, migrated 2)",
            "aborting v1->v2 migration: legacy project 'a' node 1 references missing parent 2",
            "aborting migration: project 'a' node key/id mismatch",
            "migration ID overflow",
        ] {
            assert_eq!(classify(text), ErrorKind::Damaged, "{text}");
        }
    }

    #[test]
    fn requests_the_store_refuses_are_invalid_not_damage() {
        for text in [
            "unsupported or inconsistent revision; only single-node updates can be rolled back",
            "rollback conflict: current node differs from revision after-image",
            "rollback conflict: node 4 differs from revision 9 after-image",
            "rollback conflict: node 4 and node 7, which replaced it, would both be active; undo the whole supersede",
            "before-image does not satisfy current validation",
            "give between 1 and 200 revisions",
            "revision 3 (`merge`) cannot be rolled back",
            "query exceeds 512 bytes",
            "topic 4 has 2 sole-linked fact or lesson node(s); pass migrate_to_topic_id or force_cascade=true",
            "all 7 start places are taken by #1 #2 #3 #4 #5 #6 #7; set start to false on one of them first",
            "Fact edge target 3 must have form Topic, found Claim",
            "supersede is restricted to claim nodes",
            "migrate_to_topic_id must reference a different active topic",
        ] {
            assert_eq!(classify(text), ErrorKind::Invalid, "{text}");
        }
    }

    #[test]
    fn every_fixed_store_message_has_a_kind() {
        let cases: &[(&str, ErrorKind)] = &[
            ("timed out waiting for OS lock on C:\\x\\store.lock", ErrorKind::Busy),
            ("OS lock failed on C:\\x\\store.lock: boom", ErrorKind::DataFolder),
            ("create data dir: Access is denied. (os error 5)", ErrorKind::DataFolder),
            ("MEMB_DATA_DIR must be an absolute path", ErrorKind::DataFolder),
            ("open lock file C:\\x\\store.lock: Access is denied. (os error 5)", ErrorKind::DataFolder),
            ("open redb: Database already open. Cannot acquire lock.", ErrorKind::Busy),
            ("open redb: The process cannot access the file because it is being used by another process. (os error 32)", ErrorKind::Busy),
            ("open redb: Storage error: Database corrupted", ErrorKind::Damaged),
            ("open redb: I/O error: invalid data", ErrorKind::Damaged),
            ("compact redb: x", ErrorKind::Damaged),
            ("store metadata unavailable: x", ErrorKind::Damaged),
            ("legacy projects changed since migration; refusing access", ErrorKind::Damaged),
            ("migration marker removed by database callback", ErrorKind::Damaged),
            ("aborting migration: existing v2 data without migration marker", ErrorKind::Damaged),
            ("node key/id mismatch", ErrorKind::Damaged),
            ("revision key/id mismatch", ErrorKind::Damaged),
            ("counter collision", ErrorKind::Damaged),
            ("revision counter collision", ErrorKind::Damaged),
            ("invalid next_id counter", ErrorKind::Damaged),
            ("missing next_rev counter", ErrorKind::Damaged),
            ("counter overflow", ErrorKind::Damaged),
            ("inconsistent update revision", ErrorKind::Damaged),
            ("revision has no before-image", ErrorKind::Damaged),
            ("store reached its node limit (50000)", ErrorKind::LimitReached),
            ("invalid properties JSON: expected value at line 1", ErrorKind::Invalid),
            ("node 7 not found", ErrorKind::NotFound),
            ("revision 3 not found", ErrorKind::NotFound),
            ("edge target node 9 does not exist", ErrorKind::NotFound),
            ("migrate_to_topic_id 4 does not exist", ErrorKind::NotFound),
            ("cannot update non-active node 5", ErrorKind::NotActive),
            ("cannot retract non-active node", ErrorKind::NotActive),
            ("cannot supersede non-active node", ErrorKind::NotActive),
            ("edge target node 2 is not active", ErrorKind::NotActive),
            ("pocket limit reached (16)", ErrorKind::LimitReached),
            ("pocket id is not valid", ErrorKind::Invalid),
            ("pocket id is reserved", ErrorKind::Invalid),
            ("pocket is switched off", ErrorKind::Invalid),
            ("pocket is read-only", ErrorKind::Invalid),
            ("form is not attached to this pocket", ErrorKind::Invalid),
            ("form name is not valid", ErrorKind::Invalid),
            ("too many distinct form names", ErrorKind::Invalid),
            ("a custom form is checked against its definition", ErrorKind::Invalid),
            ("pocket changed: node count is 12", ErrorKind::Invalid),
            ("pocket trash entry already exists; try again in a second", ErrorKind::Invalid),
            ("migrate_to_topic_id applies to topic nodes only", ErrorKind::Invalid),
            ("node 4 has 2 dependent node(s); pass force_cascade=true", ErrorKind::Invalid),
            ("pocket attaches at most 32 forms", ErrorKind::LimitReached),
            ("trash is full (16 entries)", ErrorKind::LimitReached),
            ("create data dir: the pocket folder cannot be moved to the trash", ErrorKind::DataFolder),
            ("create data dir: the pockets trash folder cannot be used", ErrorKind::DataFolder),
            ("a pocket with that id already exists", ErrorKind::Invalid),
            ("pocket title or description is too long or has control characters", ErrorKind::Invalid),
            ("no such pocket", ErrorKind::NotFound),
            ("no such trash entry", ErrorKind::NotFound),
            ("create data dir: the trash entry cannot be removed", ErrorKind::DataFolder),
            ("create data dir: the pocket folder cannot be restored from the trash", ErrorKind::DataFolder),
            ("the pockets folder is not a plain folder", ErrorKind::DataFolder),
            ("create data dir: the memb data folder does not exist", ErrorKind::DataFolder),
            ("open lock file: the pockets admin lock cannot be opened", ErrorKind::DataFolder),
            ("timed out waiting for OS lock on the pockets admin lock", ErrorKind::Busy),
            ("pocket metadata is damaged", ErrorKind::Damaged),
            ("something nobody wrote a pattern for", ErrorKind::Internal),
        ];
        for (text, kind) in cases {
            assert_eq!(classify(text), *kind, "{text}");
        }
    }

    #[test]
    fn only_machine_and_store_failures_are_faults() {
        assert!(
            ErrorKind::Busy.is_fault()
                && ErrorKind::DataFolder.is_fault()
                && ErrorKind::Damaged.is_fault()
                && ErrorKind::Internal.is_fault()
        );
        assert!(
            !ErrorKind::NotFound.is_fault()
                && !ErrorKind::NotActive.is_fault()
                && !ErrorKind::Invalid.is_fault()
                && !ErrorKind::LimitReached.is_fault()
        );
    }
}
