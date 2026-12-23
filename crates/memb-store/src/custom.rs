//! Writes of nodes of a custom form (T062 phase P3).
//!
//! A custom form is data (see `memb-forms`), and the store does not depend on that crate: the
//! caller passes a closure that checks the node against the form's definition. The closure runs
//! under the store lock, after the pocket's own rules (switched on, read-write, form attached)
//! and with a lookup of the pocket's nodes, so an edge target is read in the same critical
//! section as the write and can never be a node of another pocket.
//!
//! Only a custom pocket holds nodes of a custom form: the Memory Pocket takes the built-in forms
//! and nothing else.

use super::{
    acquire_os_lock, now_ms, stored_node, stored_rev, Revision, Store, MEMORY_POCKET, META_TABLE,
    NODES_TABLE, REVISIONS_TABLE,
};
use memb_core::{Edge, Form, Node, NodeStatus};
use redb::ReadableTable;
use serde_json::Value;
use std::collections::BTreeMap;

/// What a custom form accepted: the parts of a node it governs, as they are stored.
#[derive(Debug, Clone, PartialEq)]
pub struct CustomParts {
    pub title: String,
    pub desc: String,
    pub edges: Vec<Edge>,
    pub properties: BTreeMap<String, Value>,
    /// The version of the form the node was checked against.
    pub form_version: u32,
}

/// Looks up an edge target by id: its form name and whether it is active.
pub type TargetLookup<'a> = &'a dyn Fn(u64) -> Option<(String, bool)>;

impl Store {
    /// Writes a new node of the custom form `form` after `validate` has accepted it.
    pub fn remember_custom<F>(&self, form: Form, validate: F) -> Result<Node, String>
    where
        F: FnOnce(TargetLookup<'_>) -> Result<CustomParts, String>,
    {
        if form.is_builtin() || self.pocket == MEMORY_POCKET {
            // The Memory Pocket has no custom forms attached, ever.
            return Err("form is not attached to this pocket".into());
        }
        let _lock = acquire_os_lock(&self.root)?;
        let db = self.open_db()?;
        self.check_pocket_write(&db, Some(form))?;
        let existing = Self::load_all_nodes_locked(&db)?;
        if existing.len() >= self.max_nodes {
            return Err(format!("store reached its node limit ({})", self.max_nodes));
        }
        let lookup = |id: u64| {
            existing
                .get(&id)
                .map(|n| (n.form.name().to_string(), n.status == NodeStatus::Active))
        };
        let parts = validate(&lookup)?;

        let ts = now_ms();
        let w = db.begin_write().map_err(|e| e.to_string())?;
        let node = {
            let mut nodes = w.open_table(NODES_TABLE).map_err(|e| e.to_string())?;
            let mut meta = w.open_table(META_TABLE).map_err(|e| e.to_string())?;
            let mut revs = w.open_table(REVISIONS_TABLE).map_err(|e| e.to_string())?;
            let id = Self::next_counter(&mut meta, "next_id")?;
            Self::name_new(&w, id, ts)?;
            let rev_id = Self::next_counter(&mut meta, "next_rev")?;
            if nodes.get(id).map_err(|e| e.to_string())?.is_some()
                || revs.get(rev_id).map_err(|e| e.to_string())?.is_some()
            {
                return Err("counter collision".into());
            }
            let node = Node {
                id,
                title: parts.title,
                desc: parts.desc,
                form,
                status: NodeStatus::Active,
                edges: parts.edges,
                properties: parts.properties,
                supersedes: None,
                created_at_ms: ts,
                updated_at_ms: ts,
                pocket: self.pocket.clone(),
                form_version: parts.form_version,
            };
            let bytes = stored_node(&node)?;
            nodes
                .insert(id, bytes.as_slice())
                .map_err(|e| e.to_string())?;
            let rev = Revision {
                rev_id,
                ts_ms: ts,
                op: "remember".into(),
                node_id: id,
                before: None,
                after: Some(node.clone()),
            };
            let rbytes = stored_rev(&rev)?;
            revs.insert(rev_id, rbytes.as_slice())
                .map_err(|e| e.to_string())?;
            node
        };
        w.commit().map_err(|e| e.to_string())?;
        Ok(node)
    }

    /// Replaces the title, description, edges and properties of the active node `id`, which is
    /// of a custom form, with what `validate` returns. `validate` sees the node as it is now and
    /// the lookup of the pocket's nodes; the caller merges its patch into the node there.
    pub fn update_custom<F>(&self, id: u64, validate: F) -> Result<Node, String>
    where
        F: FnOnce(&Node, TargetLookup<'_>) -> Result<CustomParts, String>,
    {
        if self.pocket == MEMORY_POCKET {
            return Err("form is not attached to this pocket".into());
        }
        let _lock = acquire_os_lock(&self.root)?;
        let db = self.open_db()?;
        self.check_pocket_write(&db, None)?;
        let existing = Self::load_all_nodes_locked(&db)?;
        let before = existing
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("node {id} not found"))?;
        if before.status != NodeStatus::Active {
            return Err(format!("cannot update non-active node {id}"));
        }
        if before.form.is_builtin() {
            return Err("form is not attached to this pocket".into());
        }
        let lookup = |n: u64| {
            existing
                .get(&n)
                .map(|x| (x.form.name().to_string(), x.status == NodeStatus::Active))
        };
        let parts = validate(&before, &lookup)?;
        let mut after = before.clone();
        after.title = parts.title;
        after.desc = parts.desc;
        after.edges = parts.edges;
        after.properties = parts.properties;
        after.form_version = parts.form_version;
        after.updated_at_ms = now_ms();

        let w = db.begin_write().map_err(|e| e.to_string())?;
        {
            let mut nodes = w.open_table(NODES_TABLE).map_err(|e| e.to_string())?;
            let mut meta = w.open_table(META_TABLE).map_err(|e| e.to_string())?;
            let mut revs = w.open_table(REVISIONS_TABLE).map_err(|e| e.to_string())?;
            let rev_id = Self::next_counter(&mut meta, "next_rev")?;
            if revs.get(rev_id).map_err(|e| e.to_string())?.is_some() {
                return Err("revision counter collision".into());
            }
            let bytes = stored_node(&after)?;
            nodes
                .insert(id, bytes.as_slice())
                .map_err(|e| e.to_string())?;
            let rev = Revision {
                rev_id,
                ts_ms: after.updated_at_ms,
                op: "update".into(),
                node_id: id,
                before: Some(before),
                after: Some(after.clone()),
            };
            let rbytes = stored_rev(&rev)?;
            revs.insert(rev_id, rbytes.as_slice())
                .map_err(|e| e.to_string())?;
        }
        w.commit().map_err(|e| e.to_string())?;
        Ok(after)
    }

    /// Replaces the active node `old_id`, which is of a custom form, with a new node of the same
    /// form that `validate` accepted: the old node becomes `superseded` and the new one records
    /// `supersedes`. Whether the form allows it (`supersedable`) is the caller's check.
    pub fn supersede_custom<F>(&self, old_id: u64, validate: F) -> Result<Node, String>
    where
        F: FnOnce(&Node, TargetLookup<'_>) -> Result<CustomParts, String>,
    {
        if self.pocket == MEMORY_POCKET {
            return Err("form is not attached to this pocket".into());
        }
        let _lock = acquire_os_lock(&self.root)?;
        let db = self.open_db()?;
        let existing = Self::load_all_nodes_locked(&db)?;
        let mut old_node = existing
            .get(&old_id)
            .cloned()
            .ok_or_else(|| format!("node {old_id} not found"))?;
        self.check_pocket_write(&db, Some(old_node.form))?;
        if old_node.status != NodeStatus::Active {
            return Err("cannot supersede non-active node".into());
        }
        if old_node.form.is_builtin() {
            return Err("supersede is restricted to claim nodes".into());
        }
        if existing.len() >= self.max_nodes {
            return Err(format!("store reached its node limit ({})", self.max_nodes));
        }
        // The node being replaced is not a valid edge target for its replacement.
        let lookup = |n: u64| {
            existing.get(&n).map(|x| {
                (
                    x.form.name().to_string(),
                    n != old_id && x.status == NodeStatus::Active,
                )
            })
        };
        let parts = validate(&old_node, &lookup)?;

        let ts = now_ms();
        let before_old = old_node.clone();
        old_node.status = NodeStatus::Superseded;
        old_node.updated_at_ms = ts;
        let form = old_node.form;

        let w = db.begin_write().map_err(|e| e.to_string())?;
        let new_node = {
            let mut nodes = w.open_table(NODES_TABLE).map_err(|e| e.to_string())?;
            let mut meta = w.open_table(META_TABLE).map_err(|e| e.to_string())?;
            let mut revs = w.open_table(REVISIONS_TABLE).map_err(|e| e.to_string())?;
            let new_id = Self::next_counter(&mut meta, "next_id")?;
            Self::name_new(&w, new_id, ts)?;
            let rev_old = Self::next_counter(&mut meta, "next_rev")?;
            let rev_new = Self::next_counter(&mut meta, "next_rev")?;
            if nodes.get(new_id).map_err(|e| e.to_string())?.is_some()
                || revs.get(rev_old).map_err(|e| e.to_string())?.is_some()
                || revs.get(rev_new).map_err(|e| e.to_string())?.is_some()
            {
                return Err("counter collision".into());
            }
            let new_node = Node {
                id: new_id,
                title: parts.title,
                desc: parts.desc,
                form,
                status: NodeStatus::Active,
                edges: parts.edges,
                properties: parts.properties,
                supersedes: Some(old_id),
                created_at_ms: ts,
                updated_at_ms: ts,
                pocket: self.pocket.clone(),
                form_version: parts.form_version,
            };
            let ob = stored_node(&old_node)?;
            let nb = stored_node(&new_node)?;
            nodes
                .insert(old_id, ob.as_slice())
                .map_err(|e| e.to_string())?;
            nodes
                .insert(new_id, nb.as_slice())
                .map_err(|e| e.to_string())?;
            let r1 = stored_rev(&Revision {
                rev_id: rev_old,
                ts_ms: ts,
                op: "supersede_old".into(),
                node_id: old_id,
                before: Some(before_old),
                after: Some(old_node),
            })?;
            let r2 = stored_rev(&Revision {
                rev_id: rev_new,
                ts_ms: ts,
                op: "supersede_new".into(),
                node_id: new_id,
                before: None,
                after: Some(new_node.clone()),
            })?;
            revs.insert(rev_old, r1.as_slice())
                .map_err(|e| e.to_string())?;
            revs.insert(rev_new, r2.as_slice())
                .map_err(|e| e.to_string())?;
            new_node
        };
        w.commit().map_err(|e| e.to_string())?;
        Ok(new_node)
    }
}
