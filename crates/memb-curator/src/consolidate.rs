//! Finds memories that look alike. Pure: it reads a snapshot and changes nothing. Whether two of
//! them are one is not for code to say: what is alike in meaning may still hold two things, and
//! joining them would lose one. So the curator reads both, with the conversations they came from.
use memb_core::{Form, Node, NodeStatus};
use memb_embed::QuantizedVec;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// Cosine similarity above which two active facts or two active claims are worth comparing.
pub const ALIKE_COSINE: f32 = 0.88;

/// Two facts or two claims that look alike.
#[derive(Debug, Clone)]
pub struct AlikePair {
    /// The one to keep if they are one: it has what hangs under them, or is the older.
    pub keep: u64,
    pub other: u64,
    pub cosine: f32,
    pub sources: Vec<(String, String)>,
    pub projects_differ: bool,
    /// Stable for this pair at these versions of the two nodes, so that a pair is judged once
    /// until one of them changes.
    pub hash: String,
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

/// Up to `max` pairs of active facts or claims, most similar first. Only what the curator made is
/// compared: what the person wrote by hand is never touched. A node appears in at most one pair, and
/// a pair that `wanted` turns down, because it was judged already or its conversations are gone,
/// takes no place from the others.
pub fn alike_pairs(
    nodes: &BTreeMap<u64, Node>,
    vectors: &[(u64, QuantizedVec)],
    max: usize,
    wanted: &mut dyn FnMut(&AlikePair) -> bool,
) -> Vec<AlikePair> {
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
            if cosine > ALIKE_COSINE {
                pairs.push((cosine, *a_id.min(b_id), *a_id.max(b_id)));
            }
        }
    }
    pairs.sort_by(|x, y| y.0.total_cmp(&x.0).then(x.1.cmp(&y.1)).then(x.2.cmp(&y.2)));
    let mut used = BTreeSet::new();
    let mut found = Vec::new();
    for (cosine, lo, hi) in pairs {
        if found.len() >= max {
            break;
        }
        let (Some(a), Some(b)) = (nodes.get(&lo), nodes.get(&hi)) else {
            continue;
        };
        let comparable =
            |n: &Node| n.status == NodeStatus::Active && matches!(n.form, Form::Fact | Form::Claim);
        if !comparable(a)
            || !comparable(b)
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
        // What is retired may have nothing under it. If only one of the two has children it is
        // the one to keep; if neither has, the older one is.
        let (a_kids, b_kids) = (has_active_children(lo), has_active_children(hi));
        let (keep, other) = match (a_kids, b_kids) {
            (true, true) => continue,
            (false, true) => (b, a),
            _ => (a, b),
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
                "alike:{}:{}:{}:{}",
                keep.id, other.id, keep.updated_at_ms, other.updated_at_ms
            ))
        );
        let pair = AlikePair {
            keep: keep.id,
            other: other.id,
            cosine,
            sources,
            projects_differ: projects_of(a) != projects_of(b),
            hash,
        };
        if wanted(&pair) {
            used.insert(lo);
            used.insert(hi);
            found.push(pair);
        }
    }
    found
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
    use serde_json::json;

    fn alike(
        nodes: &BTreeMap<u64, Node>,
        vectors: &[(u64, QuantizedVec)],
        max: usize,
    ) -> Vec<AlikePair> {
        alike_pairs(nodes, vectors, max, &mut |_| true)
    }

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
        assert!(alike(&nodes, &vectors, 5).is_empty());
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
    fn what_looks_alike_and_is_of_one_kind_is_paired() {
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
        let pairs = alike(&nodes, &vectors, 3);
        assert_eq!(pairs.len(), 1);
        let p = &pairs[0];
        assert_eq!(
            (p.keep, p.other),
            (2, 3),
            "the older one is the one to keep when neither has children"
        );
        assert!(p.cosine > ALIKE_COSINE);
        assert_eq!(
            p.sources,
            vec![
                ("s".to_string(), "c2".to_string()),
                ("s".to_string(), "c3".to_string())
            ]
        );
        // The hash is stable for the same versions and changes when a node changes.
        let again = alike(&nodes, &vectors, 3);
        assert_eq!(again[0].hash, p.hash);
        let mut changed = nodes.clone();
        changed.get_mut(&3).unwrap().updated_at_ms += 1;
        assert_ne!(alike(&changed, &vectors, 3)[0].hash, p.hash);
    }

    #[test]
    fn hand_written_nodes_children_and_dissimilar_pairs_are_left_alone() {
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
            alike(&nodes, &same, 3).is_empty(),
            "a hand-written node is never touched"
        );
        // 4 and 5 are duplicates, and 5 has a claim under it: 5 is the one to keep.
        nodes.insert(6, node(6, Form::Claim, vec![5], true));
        let dup = vec![(4, unit(1.0, 0.0)), (5, unit(1.0, 0.02))];
        let pairs = alike(&nodes, &dup, 3);
        assert_eq!((pairs[0].keep, pairs[0].other), (5, 4));
        // Both with children: skipped.
        nodes.insert(7, node(7, Form::Claim, vec![4], true));
        assert!(alike(&nodes, &dup, 3).is_empty());
        // Below the threshold: skipped.
        let apart = vec![(4, unit(1.0, 0.0)), (5, unit(0.8, 0.6))];
        assert!(alike(&nodes, &apart, 3).is_empty());
        // The limit caps the number of pairs.
        assert!(alike(&nodes, &dup, 0).is_empty());
        // Only the newest MAX_SCAN nodes are compared: a duplicate pair that starts before
        // that window is not seen, one inside it is.
        nodes.insert(8, node(8, Form::Fact, vec![1], true));
        nodes.insert(9, node(9, Form::Fact, vec![1], true));
        let pair = [(8, unit(1.0, 0.0)), (9, unit(1.0, 0.02))];
        let filler = |n: usize| (0..n).map(|i| (1000 + i as u64, unit(0.0, 1.0)));
        let inside: Vec<_> = pair.iter().cloned().chain(filler(MAX_SCAN - 2)).collect();
        assert_eq!(
            alike(&nodes, &inside, 3).len(),
            1,
            "the pair is inside the window"
        );
        let outside: Vec<_> = pair.iter().cloned().chain(filler(MAX_SCAN)).collect();
        assert!(
            alike(&nodes, &outside, 3).is_empty(),
            "older than the newest {MAX_SCAN}: not seen"
        );
    }

    #[test]
    fn a_pair_says_whether_its_projects_differ() {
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
            let pairs = alike(&with(projects), &vectors, 3);
            assert_eq!(pairs.len(), 1);
            pairs[0].projects_differ
        };
        let one = [json!(["Pier-Console"]), json!(["pierConsole"])];
        assert!(!found(one));
        assert!(!found([Value::Null, Value::Null]));
        assert!(!found([Value::Null, json!([])]));
        assert!(found([json!(["pier"]), json!(["harbour"])]));
        assert!(found([json!(["pier"]), json!(["pier", "harbour"])]));
        assert!(found([json!(["pier"]), Value::Null]));
        // A pair that was judged does not keep the next one from its turn.
        let mut many = with([json!(["pier"]), json!(["harbour"])]);
        let mut vectors = vectors.to_vec();
        for (id, project) in [(4, "pier"), (5, "harbour")] {
            let mut n = node(id, Form::Fact, vec![1], true);
            n.properties.insert("projects".into(), json!([project]));
            many.insert(id, n);
            vectors.push((id, unit(0.01 * (id - 4) as f32, 1.0)));
        }
        let first = alike(&many, &vectors, 1);
        assert_eq!(first.len(), 1);
        let judged = first[0].hash.clone();
        let next = alike_pairs(&many, &vectors, 1, &mut |p| p.hash != judged);
        assert_eq!(next.len(), 1);
        assert_ne!(next[0].hash, judged);
    }
}
