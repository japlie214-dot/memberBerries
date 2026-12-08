//! Durable list of curation proposals, shared by every process that opens the store.
//!
//! A proposal is only a record of something the model suggested. Nothing here changes
//! a node: applying one needs the user's explicit approval of that exact proposal, and
//! the record can be claimed once. Records older than the staging limit expire.
//!
//! All functions take the open database and are meant to run inside
//! `Store::with_db`, which serializes them with every other store operation.
use redb::{Database, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PROPOSALS_TABLE: TableDefinition<u64, &[u8]> =
    TableDefinition::new("curator_proposals_v1");
/// Pending proposals kept at once; a new one is refused beyond this.
pub const MAX_PENDING: usize = 200;
const MAX_ACTION_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Waiting for the user's decision.
    Pending,
    /// Claimed for applying. If the process dies here the user can reject it; it is
    /// never applied a second time.
    Applying,
    Applied,
    /// Applied, then every node edit it made was reversed.
    RolledBack,
    Rejected,
    Expired,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredProposal {
    pub id: u64,
    pub status: Status,
    pub created_ms: u64,
    pub decided_ms: Option<u64>,
    /// The action exactly as proposed (without `source_chunks`).
    pub action: Value,
    /// Verified `(session_id, chunk_id)` pairs the host attached.
    pub sources: Vec<(String, String)>,
    /// The node the applied action created or changed. Stored under its old key `note_id`.
    #[serde(rename = "note_id", alias = "node_id")]
    pub node_id: Option<u64>,
    /// Revision ids the applied action wrote, so it can be rolled back as one edit.
    #[serde(default)]
    pub revisions: Vec<u64>,
    /// True when memb applied it without a typed confirmation (auto-apply).
    #[serde(default)]
    pub auto: bool,
    /// Proposals that must be applied first; their nodes become parents of this one (spike T080).
    #[serde(default)]
    pub after: Vec<u64>,
    /// The curation run that queued it (0.36.0): an agent run id, or `t<time>` for a text pass.
    /// `memb proposals rollback --run <id>` undoes everything one run applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
}

fn load(raw: &[u8]) -> Result<StoredProposal, String> {
    serde_json::from_slice(raw).map_err(|_| "stored proposal is unreadable".to_string())
}

fn put(table: &mut redb::Table<u64, &[u8]>, p: &StoredProposal) -> Result<(), String> {
    let bytes = serde_json::to_vec(p).map_err(|e| e.to_string())?;
    table
        .insert(p.id, bytes.as_slice())
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Records a new pending proposal and returns its id (one more than the highest used).
pub fn add(
    db: &Database,
    now_ms: u64,
    action: Value,
    sources: Vec<(String, String)>,
) -> Result<u64, String> {
    add_after(db, now_ms, action, sources, Vec::new())
}

/// Like [`add`], for a proposal that hangs under the nodes of other proposals once they are applied.
pub fn add_after(
    db: &Database,
    now_ms: u64,
    action: Value,
    sources: Vec<(String, String)>,
    after: Vec<u64>,
) -> Result<u64, String> {
    add_run(db, now_ms, action, sources, after, None)
}

/// Like [`add_after`], tagged with the curation run that queued the proposal.
pub fn add_run(
    db: &Database,
    now_ms: u64,
    action: Value,
    sources: Vec<(String, String)>,
    after: Vec<u64>,
    run: Option<String>,
) -> Result<u64, String> {
    if serde_json::to_vec(&action)
        .map_err(|e| e.to_string())?
        .len()
        > MAX_ACTION_BYTES
    {
        return Err("proposal is too large".into());
    }
    let w = db.begin_write().map_err(|e| e.to_string())?;
    let id = {
        let mut table = w.open_table(PROPOSALS_TABLE).map_err(|e| e.to_string())?;
        let mut highest = 0;
        let mut pending = 0;
        for entry in table.iter().map_err(|e| e.to_string())? {
            let (key, value) = entry.map_err(|e| e.to_string())?;
            highest = highest.max(key.value());
            if load(value.value())?.status == Status::Pending {
                pending += 1;
            }
        }
        if pending >= MAX_PENDING {
            return Err("too many pending proposals; apply or reject some first".into());
        }
        let id = highest.checked_add(1).ok_or("proposal counter exhausted")?;
        put(
            &mut table,
            &StoredProposal {
                id,
                status: Status::Pending,
                created_ms: now_ms,
                decided_ms: None,
                action,
                sources,
                node_id: None,
                revisions: Vec::new(),
                auto: false,
                after,
                run,
            },
        )?;
        id
    };
    w.commit().map_err(|e| e.to_string())?;
    Ok(id)
}

/// Newest first, optionally only one status, at most `limit` (1..=200).
pub fn list(
    db: &Database,
    status: Option<&Status>,
    limit: usize,
) -> Result<Vec<StoredProposal>, String> {
    let r = db.begin_read().map_err(|e| e.to_string())?;
    let table = match r.open_table(PROPOSALS_TABLE) {
        Ok(t) => t,
        Err(redb::TableError::TableDoesNotExist(_)) => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    let mut out = Vec::new();
    for entry in table.iter().map_err(|e| e.to_string())?.rev() {
        let (_, value) = entry.map_err(|e| e.to_string())?;
        let p = load(value.value())?;
        if status.is_none_or(|s| *s == p.status) {
            out.push(p);
            if out.len() >= limit.clamp(1, 200) {
                break;
            }
        }
    }
    Ok(out)
}

pub fn get(db: &Database, id: u64) -> Result<Option<StoredProposal>, String> {
    let r = db.begin_read().map_err(|e| e.to_string())?;
    let table = match r.open_table(PROPOSALS_TABLE) {
        Ok(t) => t,
        Err(redb::TableError::TableDoesNotExist(_)) => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let found = table.get(id).map_err(|e| e.to_string())?;
    found.map(|v| load(v.value())).transpose()
}

fn transition(
    db: &Database,
    id: u64,
    now_ms: u64,
    from: &[Status],
    to: Status,
    node_id: Option<u64>,
    revisions: Option<(Vec<u64>, bool)>,
) -> Result<StoredProposal, String> {
    let w = db.begin_write().map_err(|e| e.to_string())?;
    let updated = {
        let mut table = w.open_table(PROPOSALS_TABLE).map_err(|e| e.to_string())?;
        let current = {
            let raw = table.get(id).map_err(|e| e.to_string())?;
            let raw = raw.ok_or("proposal not found")?;
            load(raw.value())?
        };
        if !from.contains(&current.status) {
            return Err("proposal is not in a state that allows this".into());
        }
        let updated = StoredProposal {
            status: to,
            decided_ms: Some(now_ms),
            node_id: node_id.or(current.node_id),
            revisions: revisions
                .as_ref()
                .map_or(current.revisions.clone(), |r| r.0.clone()),
            auto: revisions.as_ref().map_or(current.auto, |r| r.1),
            ..current
        };
        put(&mut table, &updated)?;
        updated
    };
    w.commit().map_err(|e| e.to_string())?;
    Ok(updated)
}

/// Pending to applying. Fails if the proposal is not pending (already used, rejected
/// or expired), which is what makes approval single-use across processes.
pub fn claim(db: &Database, id: u64, now_ms: u64) -> Result<StoredProposal, String> {
    transition(
        db,
        id,
        now_ms,
        &[Status::Pending],
        Status::Applying,
        None,
        None,
    )
}

/// Applying to applied, recording the node that was created or changed.
pub fn finish(db: &Database, id: u64, now_ms: u64, node_id: Option<u64>) -> Result<(), String> {
    finish_recorded(db, id, now_ms, node_id, Vec::new(), false)
}

/// Like `finish`, also recording the revisions the action wrote and whether memb applied
/// it by itself (`auto`).
pub fn finish_recorded(
    db: &Database,
    id: u64,
    now_ms: u64,
    node_id: Option<u64>,
    revisions: Vec<u64>,
    auto: bool,
) -> Result<(), String> {
    transition(
        db,
        id,
        now_ms,
        &[Status::Applying],
        Status::Applied,
        node_id,
        Some((revisions, auto)),
    )
    .map(|_| ())
}

/// Applied to rolled back, after the store reversed the recorded revisions.
pub fn mark_rolled_back(db: &Database, id: u64, now_ms: u64) -> Result<(), String> {
    transition(
        db,
        id,
        now_ms,
        &[Status::Applied],
        Status::RolledBack,
        None,
        None,
    )
    .map(|_| ())
}

/// Pending (or a stuck applying) to rejected.
pub fn reject(db: &Database, id: u64, now_ms: u64) -> Result<(), String> {
    transition(
        db,
        id,
        now_ms,
        &[Status::Pending, Status::Applying],
        Status::Rejected,
        None,
        None,
    )
    .map(|_| ())
}

/// Pending proposals older than `ttl_ms` become expired. Returns how many.
pub fn expire(db: &Database, now_ms: u64, ttl_ms: u64) -> Result<usize, String> {
    let w = db.begin_write().map_err(|e| e.to_string())?;
    let mut expired = 0;
    {
        let mut table = w.open_table(PROPOSALS_TABLE).map_err(|e| e.to_string())?;
        let mut stale = Vec::new();
        for entry in table.iter().map_err(|e| e.to_string())? {
            let (_, value) = entry.map_err(|e| e.to_string())?;
            let p = load(value.value())?;
            if p.status == Status::Pending && now_ms.saturating_sub(p.created_ms) > ttl_ms {
                stale.push(p);
            }
        }
        for mut p in stale {
            p.status = Status::Expired;
            p.decided_ms = Some(now_ms);
            put(&mut table, &p)?;
            expired += 1;
        }
    }
    w.commit().map_err(|e| e.to_string())?;
    Ok(expired)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_record_from_before_the_run_field_still_loads_and_a_new_one_keeps_its_run() {
        let old = br#"{"id":4,"status":"applied","created_ms":1,"decided_ms":2,"action":{"action":"RETRACT","id":3},"sources":[["s","c"]],"note_id":3,"revisions":[9],"auto":true}"#;
        let p = load(old).unwrap();
        assert_eq!(
            (p.id, p.run.clone(), p.after.clone()),
            (4, None, Vec::new())
        );
        // No run: the key is not written, so an older memb reads the record as it always did.
        assert!(!serde_json::to_string(&p).unwrap().contains("\"run\""));
        let with_run = StoredProposal {
            run: Some("r1-0-abc".into()),
            ..p
        };
        let text = serde_json::to_string(&with_run).unwrap();
        assert!(text.contains("\"run\":\"r1-0-abc\""), "{text}");
        assert_eq!(
            load(text.as_bytes()).unwrap().run.as_deref(),
            Some("r1-0-abc")
        );
    }

    fn db() -> (Database, std::path::PathBuf) {
        // A counter, not the clock: two tests started in the same clock tick must not
        // share a file name.
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!(
            "memb_ledger_{}_{}.redb",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ));
        let _ = std::fs::remove_file(&p);
        (Database::create(&p).unwrap(), p)
    }

    #[test]
    fn proposals_are_single_use_and_expire() {
        let (db, path) = db();
        let src = vec![("s".to_string(), "c".to_string())];
        let a = add(&db, 1_000, json!({"action":"DEFER"}), src.clone()).unwrap();
        let b = add(&db, 2_000, json!({"action":"DEFER"}), src.clone()).unwrap();
        assert_eq!((a, b), (1, 2));
        assert_eq!(list(&db, None, 10).unwrap()[0].id, 2);
        assert_eq!(list(&db, Some(&Status::Pending), 10).unwrap().len(), 2);

        claim(&db, a, 3_000).unwrap();
        assert!(
            claim(&db, a, 3_001).is_err(),
            "a claimed proposal cannot be claimed again"
        );
        assert!(
            finish(&db, b, 3_002, Some(9)).is_err(),
            "only a claimed proposal can finish"
        );
        finish(&db, a, 3_003, Some(9)).unwrap();
        let done = get(&db, a).unwrap().unwrap();
        // T064: the ledger row still stores the node under its old key `note_id`.
        let stored = serde_json::to_value(&done).unwrap();
        assert_eq!(stored["note_id"], 9, "{stored}");
        assert!(stored.get("node_id").is_none(), "{stored}");
        assert_eq!((done.status, done.node_id), (Status::Applied, Some(9)));
        assert!(claim(&db, a, 3_004).is_err());
        assert!(
            reject(&db, a, 3_005).is_err(),
            "an applied proposal cannot be rejected"
        );

        // b is 29 days old: kept; at 31 days: expired and no longer claimable.
        let day = 24 * 60 * 60 * 1000;
        assert_eq!(expire(&db, 2_000 + 29 * day, 30 * day).unwrap(), 0);
        assert_eq!(expire(&db, 2_000 + 31 * day, 30 * day).unwrap(), 1);
        assert_eq!(get(&db, b).unwrap().unwrap().status, Status::Expired);
        assert!(claim(&db, b, 2_000 + 32 * day).is_err());
        assert!(get(&db, 99).unwrap().is_none());
        drop(db);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_stuck_claim_can_be_rejected_and_the_pending_limit_holds() {
        let (db, path) = db();
        let id = add(&db, 1, json!({"action":"DEFER"}), vec![]).unwrap();
        claim(&db, id, 2).unwrap();
        reject(&db, id, 3).unwrap();
        for _ in 0..MAX_PENDING {
            add(&db, 4, json!({"action":"DEFER"}), vec![]).unwrap();
        }
        assert!(add(&db, 5, json!({"action":"DEFER"}), vec![]).is_err());
        assert!(add(&db, 5, json!({"pad": "x".repeat(MAX_ACTION_BYTES)}), vec![]).is_err());
        drop(db);
        std::fs::remove_file(path).unwrap();
    }
}
