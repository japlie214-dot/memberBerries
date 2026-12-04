//! What a pocket looks like from the inside (T070): counts by status and form, the edge labels
//! and the form-to-form arrows actually in use, the property keys and their value types, and the
//! nodes that anchor the graph. It is computed from the loaded nodes and read-only; an agent that
//! opens an unfamiliar pocket gets the vocabulary its nodes already use before it writes one more.
//!
//! Arrows follow the edge model: a node's edge points out (this node to the peer), in (the peer to
//! this node) or both. Only active nodes count, and an edge counts when its peer is an active node.

use memb_core::{EdgeDir, Node, NodeStatus};
use serde_json::Value;
use std::collections::BTreeMap;

/// The most entries each list of a shape carries.
pub const SHAPE_LIST_MAX: usize = 20;
/// The most nodes `roots` and `hubs` carry each.
pub const ANCHORS_MAX: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FormCount {
    pub nodes: usize,
    pub active: usize,
}

/// A form-to-form arrow in use: `from` points to `to` with `label`, `count` times.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transition {
    pub from: String,
    pub label: String,
    pub to: String,
    pub count: usize,
}

/// A property key in use, with how many active nodes carry it and the JSON types of its values.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PropertyKey {
    pub key: String,
    pub nodes: usize,
    pub types: BTreeMap<&'static str, usize>,
}

/// A node that anchors the graph, with its arrow counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    pub id: u64,
    pub form: String,
    pub title: String,
    pub edges_in: usize,
    pub edges_out: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PocketShape {
    pub total: usize,
    pub by_status: BTreeMap<String, usize>,
    pub by_form: BTreeMap<String, FormCount>,
    /// Edges declared by active nodes.
    pub edges: usize,
    /// Edge labels by use, most used first (at most `SHAPE_LIST_MAX`).
    pub labels: Vec<(String, usize)>,
    pub transitions: Vec<Transition>,
    pub properties: Vec<PropertyKey>,
    /// Nodes other nodes point to that point to nothing: where the arrows end (the topics of the
    /// built-in forms).
    pub roots: Vec<Anchor>,
    /// The nodes with the most arrows in and out.
    pub hubs: Vec<Anchor>,
    /// The latest update time of any node (milliseconds since the Unix epoch), 0 when empty.
    pub last_write_ms: u64,
}

fn json_type(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn status_word(s: NodeStatus) -> &'static str {
    match s {
        NodeStatus::Active => "active",
        NodeStatus::Superseded => "superseded",
        NodeStatus::Retracted => "retracted",
    }
}

fn top<T: Ord>(mut v: Vec<T>, n: usize) -> Vec<T> {
    v.sort();
    v.truncate(n);
    v
}

/// The shape of the nodes of one pocket.
pub fn shape_of(nodes: &BTreeMap<u64, Node>) -> PocketShape {
    let mut shape = PocketShape {
        total: nodes.len(),
        ..PocketShape::default()
    };
    for status in ["active", "superseded", "retracted"] {
        shape.by_status.insert(status.to_owned(), 0);
    }
    let mut labels: BTreeMap<String, usize> = BTreeMap::new();
    let mut transitions: BTreeMap<(String, String, String), usize> = BTreeMap::new();
    let mut props: BTreeMap<String, PropertyKey> = BTreeMap::new();
    let mut degree: BTreeMap<u64, (usize, usize)> = BTreeMap::new();
    for node in nodes.values() {
        *shape
            .by_status
            .entry(status_word(node.status).to_owned())
            .or_insert(0) += 1;
        shape.last_write_ms = shape.last_write_ms.max(node.updated_at_ms);
        let form = shape
            .by_form
            .entry(node.form.name().to_owned())
            .or_default();
        form.nodes += 1;
        if node.status != NodeStatus::Active {
            continue;
        }
        form.active += 1;
        for (key, value) in &node.properties {
            let entry = props.entry(key.clone()).or_insert_with(|| PropertyKey {
                key: key.clone(),
                nodes: 0,
                types: BTreeMap::new(),
            });
            entry.nodes += 1;
            *entry.types.entry(json_type(value)).or_insert(0) += 1;
        }
        for edge in &node.edges {
            let Some(peer) = nodes
                .get(&edge.to)
                .filter(|p| p.status == NodeStatus::Active)
            else {
                continue;
            };
            shape.edges += 1;
            *labels.entry(edge.label.clone()).or_insert(0) += 1;
            let mut arrow = |from: &Node, to: &Node| {
                *transitions
                    .entry((
                        from.form.name().to_owned(),
                        edge.label.clone(),
                        to.form.name().to_owned(),
                    ))
                    .or_insert(0) += 1;
                degree.entry(from.id).or_default().1 += 1;
                degree.entry(to.id).or_default().0 += 1;
            };
            match edge.dir {
                EdgeDir::Out => arrow(node, peer),
                EdgeDir::In => arrow(peer, node),
                EdgeDir::Both => {
                    arrow(node, peer);
                    arrow(peer, node);
                }
            }
        }
    }
    shape.labels = top(
        labels
            .into_iter()
            .map(|(l, n)| (std::cmp::Reverse(n), l))
            .collect::<Vec<_>>(),
        SHAPE_LIST_MAX,
    )
    .into_iter()
    .map(|(n, l)| (l, n.0))
    .collect();
    shape.transitions = top(
        transitions
            .into_iter()
            .map(|((f, l, t), n)| (std::cmp::Reverse(n), f, l, t))
            .collect::<Vec<_>>(),
        SHAPE_LIST_MAX,
    )
    .into_iter()
    .map(|(n, from, label, to)| Transition {
        from,
        label,
        to,
        count: n.0,
    })
    .collect();
    shape.properties = top(
        props
            .into_values()
            .map(|p| (std::cmp::Reverse(p.nodes), p.key.clone(), p))
            .collect::<Vec<_>>(),
        SHAPE_LIST_MAX,
    )
    .into_iter()
    .map(|(_, _, p)| p)
    .collect();
    let anchor = |id: u64, (i, o): (usize, usize)| {
        let n = &nodes[&id];
        Anchor {
            id,
            form: n.form.name().to_owned(),
            title: n.title.clone(),
            edges_in: i,
            edges_out: o,
        }
    };
    shape.roots = top(
        degree
            .iter()
            .filter(|(_, (i, o))| *i > 0 && *o == 0)
            .map(|(id, d)| (std::cmp::Reverse(d.0), *id))
            .collect::<Vec<_>>(),
        ANCHORS_MAX,
    )
    .into_iter()
    .map(|(_, id)| anchor(id, degree[&id]))
    .collect();
    shape.hubs = top(
        degree
            .iter()
            .map(|(id, d)| (std::cmp::Reverse(d.0 + d.1), *id))
            .collect::<Vec<_>>(),
        ANCHORS_MAX,
    )
    .into_iter()
    .map(|(_, id)| anchor(id, degree[&id]))
    .collect();
    shape
}

#[cfg(test)]
mod tests {
    use super::*;
    use memb_core::Edge;
    use serde_json::json;

    fn node(
        id: u64,
        form: &str,
        title: &str,
        status: NodeStatus,
        edges: Vec<Edge>,
        props: &[(&str, Value)],
    ) -> Node {
        let mut n: Node = serde_json::from_value(json!({
            "id": id, "title": title, "desc": "d", "form": form, "status": "active",
        }))
        .unwrap();
        n.status = status;
        n.edges = edges;
        n.properties = props
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect();
        n.updated_at_ms = 1000 + id;
        n
    }

    fn edge(to: u64, label: &str, dir: EdgeDir) -> Edge {
        Edge {
            to,
            label: label.to_owned(),
            dir,
        }
    }

    fn sample() -> BTreeMap<u64, Node> {
        let mut m = BTreeMap::new();
        for n in [
            node(1, "topic", "Windows paths", NodeStatus::Active, vec![], &[]),
            node(2, "topic", "Daemon task", NodeStatus::Active, vec![], &[]),
            node(
                3,
                "fact",
                "Logon failed",
                NodeStatus::Active,
                vec![
                    edge(1, "about", EdgeDir::Out),
                    edge(2, "about", EdgeDir::Out),
                ],
                &[("source", json!("log")), ("count", json!(3))],
            ),
            node(
                4,
                "fact",
                "Exe moved",
                NodeStatus::Active,
                vec![edge(1, "about", EdgeDir::Out)],
                &[("source", json!(7))],
            ),
            node(
                5,
                "claim",
                "Moving fixed it",
                NodeStatus::Active,
                vec![
                    edge(3, "cites", EdgeDir::Out),
                    edge(9, "cites", EdgeDir::Out),
                ],
                &[],
            ),
            node(
                6,
                "fact",
                "Old fact",
                NodeStatus::Superseded,
                vec![edge(1, "about", EdgeDir::Out)],
                &[("source", json!("x"))],
            ),
            node(7, "fact", "Gone", NodeStatus::Retracted, vec![], &[]),
        ] {
            m.insert(n.id, n);
        }
        m
    }

    #[test]
    fn counts_by_status_and_form_and_the_latest_write() {
        let s = shape_of(&sample());
        assert_eq!(s.total, 7);
        assert_eq!(s.by_status["active"], 5);
        assert_eq!(s.by_status["superseded"], 1);
        assert_eq!(s.by_status["retracted"], 1);
        assert_eq!(
            s.by_form["fact"],
            FormCount {
                nodes: 4,
                active: 2
            }
        );
        assert_eq!(
            s.by_form["topic"],
            FormCount {
                nodes: 2,
                active: 2
            }
        );
        assert_eq!(s.last_write_ms, 1007);
        assert_eq!(
            shape_of(&BTreeMap::new()),
            PocketShape {
                by_status: [("active", 0), ("superseded", 0), ("retracted", 0)]
                    .map(|(k, v)| (k.to_owned(), v))
                    .into(),
                ..PocketShape::default()
            }
        );
    }

    #[test]
    fn only_edges_between_active_nodes_count_and_labels_are_ranked_by_use() {
        let s = shape_of(&sample());
        // 3 declares two about edges, 4 one, 5 one cites to an active fact and one to a node that does not exist;
        // the superseded fact's edge is not counted.
        assert_eq!(s.edges, 4);
        assert_eq!(
            s.labels,
            vec![("about".to_owned(), 3), ("cites".to_owned(), 1)]
        );
        assert_eq!(
            s.transitions,
            vec![
                Transition {
                    from: "fact".into(),
                    label: "about".into(),
                    to: "topic".into(),
                    count: 3
                },
                Transition {
                    from: "claim".into(),
                    label: "cites".into(),
                    to: "fact".into(),
                    count: 1
                },
            ]
        );
    }

    #[test]
    fn property_keys_carry_their_value_types_and_only_active_nodes_count() {
        let s = shape_of(&sample());
        let source = s.properties.iter().find(|p| p.key == "source").unwrap();
        assert_eq!(
            (
                source.nodes,
                source.types.get("string").copied(),
                source.types.get("number").copied()
            ),
            (2, Some(1), Some(1))
        );
        assert_eq!(
            s.properties
                .iter()
                .find(|p| p.key == "count")
                .unwrap()
                .nodes,
            1
        );
    }

    #[test]
    fn roots_are_where_arrows_end_and_hubs_have_the_most_arrows() {
        let s = shape_of(&sample());
        let roots: Vec<(u64, usize)> = s.roots.iter().map(|a| (a.id, a.edges_in)).collect();
        assert_eq!(
            roots,
            vec![(1, 2), (2, 1)],
            "fact 3 has an arrow out, so it is no root"
        );
        assert_eq!(s.hubs[0].id, 3, "node 3: two out, one in");
        assert_eq!((s.hubs[0].edges_in, s.hubs[0].edges_out), (1, 2));
    }

    #[test]
    fn direction_decides_which_way_the_arrow_points_and_both_points_two_ways() {
        let mut m = BTreeMap::new();
        for n in [
            node(1, "topic", "A", NodeStatus::Active, vec![], &[]),
            node(
                2,
                "fact",
                "B",
                NodeStatus::Active,
                vec![edge(1, "under", EdgeDir::In)],
                &[],
            ),
            node(
                3,
                "fact",
                "C",
                NodeStatus::Active,
                vec![edge(1, "near", EdgeDir::Both)],
                &[],
            ),
        ] {
            m.insert(n.id, n);
        }
        let s = shape_of(&m);
        // B declares `in` from A: the arrow is A -> B (topic to fact); C is both ways.
        assert!(s.transitions.contains(&Transition {
            from: "topic".into(),
            label: "under".into(),
            to: "fact".into(),
            count: 1
        }));
        assert!(s.transitions.contains(&Transition {
            from: "topic".into(),
            label: "near".into(),
            to: "fact".into(),
            count: 1
        }));
        assert!(s.transitions.contains(&Transition {
            from: "fact".into(),
            label: "near".into(),
            to: "topic".into(),
            count: 1
        }));
    }

    #[test]
    fn lists_are_cut_at_their_limits() {
        let mut m = BTreeMap::new();
        let mut edges = Vec::new();
        for i in 2..=40u64 {
            m.insert(
                i,
                node(
                    i,
                    "topic",
                    &format!("t{i}"),
                    NodeStatus::Active,
                    vec![],
                    &[],
                ),
            );
            edges.push(edge(i, &format!("l{i:02}"), EdgeDir::Out));
        }
        // 32 edges at most per node: spread them over two fact nodes.
        m.insert(
            100,
            node(
                100,
                "fact",
                "f",
                NodeStatus::Active,
                edges[..20].to_vec(),
                &[],
            ),
        );
        m.insert(
            101,
            node(
                101,
                "fact",
                "g",
                NodeStatus::Active,
                edges[20..].to_vec(),
                &[],
            ),
        );
        let s = shape_of(&m);
        assert_eq!(s.labels.len(), SHAPE_LIST_MAX);
        assert_eq!(s.roots.len(), ANCHORS_MAX);
        assert_eq!(s.hubs.len(), ANCHORS_MAX);
    }
}
