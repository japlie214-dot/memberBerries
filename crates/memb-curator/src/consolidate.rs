//! Phase 4 graph consolidation: finds near-duplicate knowledge or claim nodes and plans a
//! reversible merge. Pure: it reads a snapshot and changes nothing. The merge is two
//! ordinary curator proposals (an update of the survivor and a retraction of the duplicate),
//! so it waits for the user's approval like any other proposal and can be rolled back
//! with `memb proposals rollback`.
//!
//! No model rewrites any text: the survivor keeps its own title and description, gains the
//! duplicate's parents, and records the duplicate's id under `merged_from`. Only nodes that
//! carry curator provenance (`source_chunks`) are considered, because a proposal must cite
//! its sources, and nodes the user wrote by hand are never touched.
use crate::CuratorAction;
use memb_core::{Form, Node, NodePatch, NodeStatus};
use memb_embed::QuantizedVec;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// Cosine similarity above which two active nodes of the same kind count as duplicates.
pub const MERGE_COSINE: f32 = 0.88;

#[derive(Debug, Clone)]
pub struct MergePlan {
    pub survivor: u64,
    pub duplicate: u64,
    pub cosine: f32,
    pub sources: Vec<(String, String)>,
    /// Stable for this pair at these versions of the two nodes, so a pair that was
    /// already proposed (and refused or ignored) is not proposed again until one changes.
    pub hash: String,
    update: CuratorAction,
}

impl MergePlan {
    /// The two proposals: update the survivor, then retract the duplicate.
    pub fn actions(&self) -> (CuratorAction, CuratorAction) {
        (
            self.update.clone(),
            CuratorAction::Retract {
                id: self.duplicate,
                migrate_to_topic_id: None,
                force_cascade: false,
            },
        )
    }
}

impl MergePlan {
    /// The two actions as stored in the proposal ledger (the same JSON a model reply
    /// would carry), and nothing else about them is trusted.
    pub fn action_json(&self) -> (Value, Value) {
        let CuratorAction::Update { id, patch } = &self.update else {
            unreachable!("a merge plan always updates")
        };
        let mut body = serde_json::Map::new();
        if let Some(edges) = &patch.edges {
            if edges
                .iter()
                .all(|e| e.label.is_none() && e.dir == memb_core::EdgeDir::Out)
            {
                // Default labels only: the short form, which a program from before 0.25.0 reads too.
                let parents: Vec<u64> = edges.iter().map(|e| e.to).collect();
                body.insert("parents".into(), json!(parents));
            } else {
                body.insert("edges".into(), json!(edges));
            }
        }
        if let Some(properties) = &patch.properties {
            body.insert("properties".into(), json!(properties));
        }
        (
            json!({"action": "UPDATE", "id": id, "patch": body}),
            json!({"action": "RETRACT", "id": self.duplicate, "migrate_to_topic_id": null, "force_cascade": false}),
        )
    }
}

fn sources_of(node: &Node) -> Vec<(String, String)> {
    node.properties
        .get("source_chunks")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let session = item.get("session_id")?.as_str()?.trim();
                    let chunk = item.get("chunk_id")?.as_str()?.trim();
                    (!session.is_empty() && !chunk.is_empty())
                        .then(|| (session.to_owned(), chunk.to_owned()))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The most nodes compared in one run (pairs grow with the square): the newest ones, since
/// vectors arrive in node-id order. 2000 nodes is about two million comparisons.
pub const MAX_SCAN: usize = 2000;

/// The projects a node says it is about, in one spelling, to compare.
fn projects_of(node: &Node) -> BTreeSet<String> {
    let key = |p: &str| -> String {
        p.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect()
    };
    match node.properties.get("projects") {
        Some(Value::String(one)) => BTreeSet::from([key(one)]),
        Some(Value::Array(all)) => all.iter().filter_map(Value::as_str).map(key).collect(),
        _ => BTreeSet::new(),
    }
}

/// Up to `max` merge plans, most similar first. A node appears in at most one plan.
pub fn find_merges(
    nodes: &BTreeMap<u64, Node>,
    vectors: &[(u64, QuantizedVec)],
    max: usize,
) -> Vec<MergePlan> {
    find_pairs(nodes, vectors, max, &mut |_| true).0
}

/// The merge plans, and the pairs that look like duplicates but name different projects. Which
/// project is right depends on what was said last, so a curator that can read the conversations
/// decides about those (up to `max` of each). A pair that `wanted` turns down, because it was
/// judged already or its conversations are gone, takes no place from the others.
pub fn find_pairs(
    nodes: &BTreeMap<u64, Node>,
    vectors: &[(u64, QuantizedVec)],
    max: usize,
    wanted: &mut dyn FnMut(&MergePlan) -> bool,
) -> (Vec<MergePlan>, Vec<MergePlan>) {
    let vectors = &vectors[vectors.len().saturating_sub(MAX_SCAN)..];
    let has_active_children = |id: u64| {
        nodes
            .values()
            .any(|n| n.status == NodeStatus::Active && n.has_edge_to(id))
    };
    let mut pairs: Vec<(f32, u64, u64)> = Vec::new();
    for (i, (a_id, a_vec)) in vectors.iter().enumerate() {
        for (b_id, b_vec) in &vectors[i + 1..] {
            let cosine = a_vec.cosine(b_vec);
            if cosine > MERGE_COSINE {
                pairs.push((cosine, *a_id.min(b_id), *a_id.max(b_id)));
            }
        }
    }
    pairs.sort_by(|x, y| y.0.total_cmp(&x.0).then(x.1.cmp(&y.1)).then(x.2.cmp(&y.2)));
    let mut used = BTreeSet::new();
    let (mut plans, mut disputes) = (Vec::new(), Vec::new());
    for (cosine, lo, hi) in pairs {
        if plans.len() >= max && disputes.len() >= max {
            break;
        }
        let (Some(a), Some(b)) = (nodes.get(&lo), nodes.get(&hi)) else {
            continue;
        };
        let mergeable =
            |n: &Node| n.status == NodeStatus::Active && matches!(n.form, Form::Fact | Form::Claim);
        if !mergeable(a)
            || !mergeable(b)
            || a.form != b.form
            || used.contains(&lo)
            || used.contains(&hi)
        {
            continue;
        }
        let (sa, sb) = (sources_of(a), sources_of(b));
        if sa.is_empty() || sb.is_empty() {
            continue; // not curator-made: never touched
        }
        // The survivor must keep every child edge: the duplicate may have none. If only one
        // of the two has children it survives; if neither has, the older one does.
        let (a_kids, b_kids) = (has_active_children(lo), has_active_children(hi));
        let (survivor, duplicate) = match (a_kids, b_kids) {
            (true, true) => continue,
            (false, true) => (b, a),
            _ => (a, b),
        };
        // The survivor's edges, plus the duplicate's edges to targets the survivor lacks, in target
        // order. A label that is the form's default is left out (the short form).
        let mut merged: BTreeMap<u64, &memb_core::Edge> = BTreeMap::new();
        for edge in duplicate.edges.iter().chain(&survivor.edges) {
            merged.insert(edge.to, edge);
        }
        let default_label = survivor.form.default_edge_label();
        let merged_specs: Vec<memb_core::EdgeSpec> = merged
            .values()
            .map(|e| memb_core::EdgeSpec {
                to: e.to,
                label: (Some(e.label.as_str()) != default_label).then(|| e.label.clone()),
                dir: e.dir,
            })
            .collect();
        let merged_edges: Vec<memb_core::Edge> = merged.values().map(|e| (*e).clone()).collect();
        let edges_changed = merged_edges != {
            let mut own = survivor.edges.clone();
            own.sort_by_key(|e| e.to);
            own
        };
        let mut merged_from: Vec<u64> = survivor
            .properties
            .get("merged_from")
            .and_then(Value::as_array)
            .map(|v| v.iter().filter_map(Value::as_u64).collect())
            .unwrap_or_default();
        merged_from.push(duplicate.id);
        merged_from.sort_unstable();
        merged_from.dedup();
        let mut properties = BTreeMap::new();
        properties.insert("merged_from".to_owned(), json!(merged_from));
        let patch = NodePatch {
            edges: edges_changed.then_some(merged_specs),
            properties: Some(properties),
            ..Default::default()
        };
        let sources: Vec<(String, String)> = sa
            .into_iter()
            .chain(sb)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let hash = format!(
            "{:x}",
            Sha256::digest(format!(
                "merge:{}:{}:{}:{}",
                survivor.id, duplicate.id, survivor.updated_at_ms, duplicate.updated_at_ms
            ))
        );
        let list = if projects_of(a) == projects_of(b) {
            &mut plans
        } else {
            &mut disputes
        };
        if list.len() >= max {
            continue;
        }
        let plan = MergePlan {
            survivor: survivor.id,
            duplicate: duplicate.id,
            cosine,
            sources,
            hash,
            update: CuratorAction::Update {
                id: survivor.id,
                patch,
            },
        };
        if wanted(&plan) {
            used.insert(lo);
            used.insert(hi);
            list.push(plan);
        }
    }
    (plans, disputes)
}

/// Two lessons that look alike. Code cannot merge them: their situation, goal and triggers have to be
/// written anew, so the curator reads both and the person decides.
#[derive(Debug, Clone)]
pub struct LessonPair {
    pub ids: [u64; 2],
    pub cosine: f32,
    /// The conversations behind them; none when the person wrote both.
    pub sources: Vec<(String, String)>,
    /// Stable for this pair until one of the two changes.
    pub hash: String,
}

/// Up to `max` pairs of active lessons, most similar first, that `wanted` lets through. Lessons the
/// person wrote are compared too. A lesson appears in at most one pair.
pub fn lesson_pairs(
    nodes: &BTreeMap<u64, Node>,
    vectors: &[(u64, QuantizedVec)],
    max: usize,
    wanted: &mut dyn FnMut(&LessonPair) -> bool,
) -> Vec<LessonPair> {
    let lessons: Vec<(&Node, &QuantizedVec)> = vectors
        .iter()
        .filter_map(|(id, v)| Some((nodes.get(id)?, v)))
        .filter(|(n, _)| n.form == Form::Lesson && n.status == NodeStatus::Active)
        .collect();
    let lessons = &lessons[lessons.len().saturating_sub(MAX_SCAN)..];
    let mut close: Vec<(f32, &Node, &Node)> = Vec::new();
    for (i, (a, va)) in lessons.iter().enumerate() {
        for (b, vb) in &lessons[i + 1..] {
            let cosine = va.cosine(vb);
            if cosine >= memb_core::LESSONS_ALIKE {
                close.push((cosine, a, b));
            }
        }
    }
    close.sort_by(|x, y| {
        y.0.total_cmp(&x.0)
            .then((x.1.id, x.2.id).cmp(&(y.1.id, y.2.id)))
    });
    let mut used = BTreeSet::new();
    let mut found = Vec::new();
    for (cosine, a, b) in close {
        if found.len() >= max {
            break;
        }
        if used.contains(&a.id) || used.contains(&b.id) {
            continue;
        }
        let mut sources = sources_of(a);
        sources.extend(sources_of(b));
        sources.sort();
        sources.dedup();
        let text = format!(
            "lessons:{}:{}:{}:{}",
            a.id, b.id, a.updated_at_ms, b.updated_at_ms
        );
        let pair = LessonPair {
            ids: [a.id, b.id],
            cosine,
            sources,
            hash: format!("{:x}", Sha256::digest(text)),
        };
        if wanted(&pair) {
            used.extend(pair.ids);
            found.push(pair);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: u64, form: Form, parents: Vec<u64>, with_sources: bool) -> Node {
        let mut properties = BTreeMap::new();
        if with_sources {
            properties.insert(
                "source_chunks".to_owned(),
                json!([{"session_id": "s", "chunk_id": format!("c{id}")}]),
            );
        }
        Node {
            id,
            title: format!("n{id}"),
            desc: "d".into(),
            form,
            status: NodeStatus::Active,
            edges: parents
                .iter()
                .map(|&to| memb_core::Edge {
                    to,
                    label: "about".into(),
                    dir: memb_core::EdgeDir::Out,
                })
                .collect(),
            properties,
            supersedes: None,
            created_at_ms: 1,
            updated_at_ms: 10 + id,
            pocket: "memory".into(),
            form_version: 1,
        }
    }

    #[test]
    fn lessons_that_look_alike_are_paired_whoever_wrote_them() {
        let mut nodes: BTreeMap<u64, Node> = [
            node(1, Form::Topic, vec![], false),
            node(2, Form::Lesson, vec![1], false),
            node(3, Form::Lesson, vec![1], true),
            node(4, Form::Lesson, vec![1], false),
            node(5, Form::Fact, vec![1], true),
        ]
        .into_iter()
        .map(|n| (n.id, n))
        .collect();
        // 2 and 3 are 0.80 apart, too far for two facts; 4 is something else; 5 is no lesson.
        let vectors = vec![
            (2, unit(1.0, 0.0)),
            (3, unit(0.8, 0.6)),
            (4, unit(0.0, 1.0)),
            (5, unit(1.0, 0.0)),
        ];
        assert!(find_merges(&nodes, &vectors, 5).is_empty());
        let pairs = lesson_pairs(&nodes, &vectors, 5, &mut |_| true);
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0].ids, [2, 3]);
        assert_eq!(pairs[0].sources.len(), 1);
        let judged = pairs[0].hash.clone();
        let mut fresh = |p: &LessonPair| p.hash != judged;
        assert!(lesson_pairs(&nodes, &vectors, 5, &mut fresh).is_empty());
        nodes.get_mut(&2).unwrap().updated_at_ms += 1;
        assert_eq!(lesson_pairs(&nodes, &vectors, 5, &mut fresh).len(), 1);
        nodes.get_mut(&3).unwrap().status = NodeStatus::Retracted;
        assert!(lesson_pairs(&nodes, &vectors, 5, &mut |_| true).is_empty());
    }

    fn unit(x: f32, y: f32) -> QuantizedVec {
        let n = (x * x + y * y).sqrt();
        QuantizedVec::from_f32(&[x / n, y / n])
    }

    #[test]
    fn near_duplicates_of_the_same_kind_with_provenance_become_a_merge_plan() {
        let nodes: BTreeMap<u64, Node> = [
            node(1, Form::Topic, vec![], false),
            node(2, Form::Fact, vec![1], true),
            node(3, Form::Fact, vec![1], true),
            node(4, Form::Fact, vec![1], true), // different content
            node(5, Form::Claim, vec![2], true), // a claim: other kind, even if the vector matches
        ]
        .into_iter()
        .map(|n| (n.id, n))
        .collect();
        let vectors = vec![
            (2, unit(1.0, 0.0)),
            (3, unit(0.99, 0.12)),
            (4, unit(0.0, 1.0)),
            (5, unit(1.0, 0.0)),
        ];
        let plans = find_merges(&nodes, &vectors, 3);
        assert_eq!(plans.len(), 1);
        let p = &plans[0];
        assert_eq!(
            (p.survivor, p.duplicate),
            (2, 3),
            "the older node survives when neither has children"
        );
        assert!(p.cosine > MERGE_COSINE);
        assert_eq!(
            p.sources,
            vec![
                ("s".to_string(), "c2".to_string()),
                ("s".to_string(), "c3".to_string())
            ]
        );
        let (update, retract) = p.actions();
        assert!(matches!(
            retract,
            CuratorAction::Retract {
                id: 3,
                migrate_to_topic_id: None,
                force_cascade: false
            }
        ));
        let CuratorAction::Update { id, patch } = update else {
            panic!("update expected")
        };
        assert_eq!(id, 2);
        assert_eq!(patch.properties.unwrap()["merged_from"], json!([3]));
        assert_eq!(patch.edges, None, "same edges: nothing to change");
        // The hash is stable for the same versions and changes when a node changes.
        let again = find_merges(&nodes, &vectors, 3);
        assert_eq!(again[0].hash, p.hash);
        let mut changed = nodes.clone();
        changed.get_mut(&3).unwrap().updated_at_ms += 1;
        assert_ne!(find_merges(&changed, &vectors, 3)[0].hash, p.hash);
    }

    #[test]
    fn a_merge_keeps_the_survivors_labels_and_adds_the_duplicates_other_targets() {
        let mut nodes: BTreeMap<u64, Node> = [
            node(1, Form::Topic, vec![], false),
            node(8, Form::Topic, vec![], false),
            node(2, Form::Fact, vec![1], true),
            node(3, Form::Fact, vec![1, 8], true),
        ]
        .into_iter()
        .map(|n| (n.id, n))
        .collect();
        nodes.get_mut(&2).unwrap().edges[0].label = "mine".into();
        nodes.get_mut(&3).unwrap().edges[1].label = "theirs".into();
        let vectors = vec![(2, unit(1.0, 0.0)), (3, unit(0.99, 0.12))];
        let plans = find_merges(&nodes, &vectors, 3);
        assert_eq!((plans[0].survivor, plans[0].duplicate), (2, 3));
        let (update, _) = plans[0].actions();
        let CuratorAction::Update { patch, .. } = update else {
            panic!("update expected")
        };
        let edges = patch.edges.expect("the survivor gains an edge to topic 8");
        assert_eq!(
            edges,
            vec![
                memb_core::EdgeSpec {
                    to: 1,
                    label: Some("mine".into()),
                    dir: memb_core::EdgeDir::Out
                },
                memb_core::EdgeSpec {
                    to: 8,
                    label: Some("theirs".into()),
                    dir: memb_core::EdgeDir::Out
                },
            ]
        );
        // A label other than the default is written as `edges` in the ledger JSON.
        let (json, _) = plans[0].action_json();
        assert_eq!(json["patch"]["edges"][0], json!({"to": 1, "label": "mine"}));
        assert!(json["patch"].get("parents").is_none());
    }

    #[test]
    fn default_labelled_merges_are_still_written_in_the_short_form_older_programs_read() {
        let nodes: BTreeMap<u64, Node> = [
            node(1, Form::Topic, vec![], false),
            node(8, Form::Topic, vec![], false),
            node(2, Form::Fact, vec![1], true),
            node(3, Form::Fact, vec![8], true),
        ]
        .into_iter()
        .map(|n| (n.id, n))
        .collect();
        let vectors = vec![(2, unit(1.0, 0.0)), (3, unit(0.99, 0.12))];
        let plans = find_merges(&nodes, &vectors, 3);
        let (json, _) = plans[0].action_json();
        assert_eq!(json["patch"]["parents"], json!([1, 8]));
        assert!(json["patch"].get("edges").is_none());
        // And the stored JSON parses back to the same plan.
        let back: CuratorAction = serde_json::from_value(json).unwrap();
        let CuratorAction::Update { patch, .. } = back else {
            panic!("update expected")
        };
        assert_eq!(patch.edges, Some(memb_core::edges_to(&[1, 8])));
    }

    #[test]
    fn hand_written_nodes_children_and_dissimilar_pairs_are_never_merged() {
        let mut nodes: BTreeMap<u64, Node> = [
            node(1, Form::Topic, vec![], false),
            node(2, Form::Fact, vec![1], true),
            node(3, Form::Fact, vec![1], false), // no provenance: written by hand
            node(4, Form::Fact, vec![1], true),
            node(5, Form::Fact, vec![1], true),
        ]
        .into_iter()
        .map(|n| (n.id, n))
        .collect();
        let same = vec![(2, unit(1.0, 0.0)), (3, unit(1.0, 0.01))];
        assert!(
            find_merges(&nodes, &same, 3).is_empty(),
            "a hand-written node is never touched"
        );
        // 4 and 5 are duplicates, and 5 has a claim under it: 5 survives so no edge is lost.
        nodes.insert(6, node(6, Form::Claim, vec![5], true));
        let dup = vec![(4, unit(1.0, 0.0)), (5, unit(1.0, 0.02))];
        let plans = find_merges(&nodes, &dup, 3);
        assert_eq!((plans[0].survivor, plans[0].duplicate), (5, 4));
        // Both with children: skipped.
        nodes.insert(7, node(7, Form::Claim, vec![4], true));
        assert!(find_merges(&nodes, &dup, 3).is_empty());
        // Below the threshold: skipped.
        let apart = vec![(4, unit(1.0, 0.0)), (5, unit(0.8, 0.6))];
        assert!(find_merges(&nodes, &apart, 3).is_empty());
        // The limit caps the number of plans.
        assert!(find_merges(&nodes, &dup, 0).is_empty());
        // Only the newest MAX_SCAN nodes are compared: a duplicate pair that starts before
        // that window is not seen, one inside it is.
        nodes.insert(8, node(8, Form::Fact, vec![1], true));
        nodes.insert(9, node(9, Form::Fact, vec![1], true));
        let pair = [(8, unit(1.0, 0.0)), (9, unit(1.0, 0.02))];
        let filler = |n: usize| (0..n).map(|i| (1000 + i as u64, unit(0.0, 1.0)));
        let inside: Vec<_> = pair.iter().cloned().chain(filler(MAX_SCAN - 2)).collect();
        assert_eq!(
            find_merges(&nodes, &inside, 3).len(),
            1,
            "the pair is inside the window"
        );
        let outside: Vec<_> = pair.iter().cloned().chain(filler(MAX_SCAN)).collect();
        assert!(
            find_merges(&nodes, &outside, 3).is_empty(),
            "older than the newest {MAX_SCAN}: not seen"
        );
    }

    #[test]
    fn duplicates_that_name_different_projects_are_not_merged_by_code() {
        let with = |projects: [Value; 2]| -> BTreeMap<u64, Node> {
            let mut all = BTreeMap::from([(1, node(1, Form::Topic, vec![], false))]);
            for (id, p) in [2, 3].into_iter().zip(projects) {
                let mut n = node(id, Form::Fact, vec![1], true);
                if !p.is_null() {
                    n.properties.insert("projects".into(), p);
                }
                all.insert(id, n);
            }
            all
        };
        let vectors = [(2, unit(1.0, 0.0)), (3, unit(1.0, 0.01))];
        let found = |projects| {
            let (plans, disputes) = find_pairs(&with(projects), &vectors, 3, &mut |_| true);
            (plans.len(), disputes.len())
        };
        let one = [json!(["Pier-Console"]), json!(["pierConsole"])];
        assert_eq!(found(one), (1, 0));
        assert_eq!(found([Value::Null, Value::Null]), (1, 0));
        assert_eq!(found([Value::Null, json!([])]), (1, 0));
        assert_eq!(found([json!(["pier"]), json!(["harbour"])]), (0, 1));
        assert_eq!(found([json!(["pier"]), json!(["pier", "harbour"])]), (0, 1));
        assert_eq!(found([json!(["pier"]), Value::Null]), (0, 1));
        // A pair that was judged does not keep the next one from its turn.
        let mut many = with([json!(["pier"]), json!(["harbour"])]);
        let mut vectors = vectors.to_vec();
        for (id, project) in [(4, "pier"), (5, "harbour")] {
            let mut n = node(id, Form::Fact, vec![1], true);
            n.properties.insert("projects".into(), json!([project]));
            many.insert(id, n);
            vectors.push((id, unit(0.01 * (id - 4) as f32, 1.0)));
        }
        let first = find_pairs(&many, &vectors, 1, &mut |_| true).1;
        assert_eq!(first.len(), 1);
        let judged = first[0].hash.clone();
        let next = find_pairs(&many, &vectors, 1, &mut |p| p.hash != judged).1;
        assert_eq!(next.len(), 1);
        assert_ne!(next[0].hash, judged);
    }
}
