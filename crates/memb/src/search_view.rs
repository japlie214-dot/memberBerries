//! The v1 search reply (T071): one data model, written two ways. `text` is the outline an agent
//! or a person reads (the `search` tool's text and `memb search`); `json` is the same data as
//! grouped JSON (`memb search --json`). Both come from `View`, so the counts, flags and ids in
//! one can never disagree with the other.
//!
//! Direct hits matched the query on their own text (`match` keyword, meaning or both) and carry a
//! score relative to the best direct hit; related nodes are listed because an edge led to them
//! (`match` edge) and carry the edge they hang off (`via`). The search itself, its listing and its
//! order are `memb_rag`'s; this module only describes them.

use memb_core::{EdgeDir, Node, NodeStatus};
use memb_rag::{Signals, Trace};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// At most this many edges are shown per direct hit; the rest are counted in `edges_more`.
pub const MAX_EDGES: usize = 4;
/// A description excerpt is at most this many characters, cut at a word boundary, then `…`.
pub const EXCERPT_CHARS: usize = 140;
/// A peer title on an edge is at most this many characters, then `…`.
pub const PEER_TITLE_CHARS: usize = 60;

/// The fixed sentence for each T069 flag, in `Signals::NAMES` order. Each says what is missing
/// and what to do; none carries a path, a query or node text.
pub fn notice(flag: &str) -> &'static str {
    match flag {
        "embed_offline" => "keyword matching only: the embedding backend did not answer; nodes related in meaning may be missing.",
        "embed_pending" => "keyword matching only for some nodes: their embeddings are still being built; nodes related in meaning may be missing.",
        "edges_capped" => "the listing is full: arrows from listed nodes lead to nodes not listed; inspect an id to follow them.",
        "claims_capped" => "the listing is full: some facts here have claims not listed; inspect the fact to see them.",
        _ => "the answer is incomplete.",
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EdgeView {
    pub label: String,
    /// Read from the node the edge is shown on: `out` it points at the peer, `in` the peer points
    /// at it, `both` both ways.
    pub dir: EdgeDir,
    pub to: u64,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Via {
    /// The direct hit (or, when none touches it, the listed node) this node hangs off.
    pub id: u64,
    pub label: String,
    /// Read from the related node.
    pub dir: EdgeDir,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub id: u64,
    pub form: String,
    pub title: String,
    pub desc: String,
    /// `keyword`, `meaning` or `both`.
    pub matched: &'static str,
    /// The ranking score divided by the best direct hit's, rounded to two decimals.
    pub score: f64,
    pub edges: Vec<EdgeView>,
    pub edges_more: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Related {
    pub id: u64,
    pub form: String,
    pub title: String,
    pub via: Option<Via>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct View {
    pub pocket: String,
    pub degraded: Vec<&'static str>,
    pub hits: Vec<Hit>,
    pub related: Vec<Related>,
    /// Active nodes in the pocket: said when nothing matched.
    pub active: usize,
}

fn form_name(node: &Node) -> String {
    serde_json::to_value(node.form)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn dir_name(dir: EdgeDir) -> &'static str {
    match dir {
        EdgeDir::Out => "out",
        EdgeDir::In => "in",
        EdgeDir::Both => "both",
    }
}

fn arrow(dir: EdgeDir) -> &'static str {
    match dir {
        EdgeDir::Out => "→",
        EdgeDir::In => "←",
        EdgeDir::Both => "↔",
    }
}

/// The same edge seen from the other end.
fn flip(dir: EdgeDir) -> EdgeDir {
    match dir {
        EdgeDir::Out => EdgeDir::In,
        EdgeDir::In => EdgeDir::Out,
        EdgeDir::Both => EdgeDir::Both,
    }
}

/// Whitespace collapsed to single spaces, so a line of the outline is always one line.
pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `text` on one line, at most `max` characters: cut at the last word boundary that fits (or at
/// `max` when there is none), then `…`. The same text always gives the same result.
pub fn excerpt(text: &str, max: usize) -> String {
    let flat = one_line(text);
    if flat.chars().count() <= max {
        return flat;
    }
    let head: String = flat.chars().take(max).collect();
    let cut = match head.rfind(' ') {
        Some(i) if i > 0 => head[..i].trim_end().to_string(),
        _ => head,
    };
    format!("{cut}…")
}

/// Every edge that touches `node`, read from `node`: its own edges in declared order, then the
/// edges other active nodes declare towards it, newest (highest id) first. Only active peers.
fn edges_of(
    node: &Node,
    all: &BTreeMap<u64, Node>,
    incoming: &BTreeMap<u64, Vec<(u64, usize)>>,
) -> Vec<EdgeView> {
    let active = |id: u64| all.get(&id).filter(|n| n.status == NodeStatus::Active);
    let mut out: Vec<EdgeView> = node
        .edges
        .iter()
        .filter_map(|e| {
            active(e.to).map(|peer| EdgeView {
                label: e.label.clone(),
                dir: e.dir,
                to: e.to,
                title: excerpt(&peer.title, PEER_TITLE_CHARS),
            })
        })
        .collect();
    for (from, index) in incoming.get(&node.id).into_iter().flatten() {
        let Some(peer) = active(*from) else { continue };
        let e = &peer.edges[*index];
        out.push(EdgeView {
            label: e.label.clone(),
            dir: flip(e.dir),
            to: *from,
            title: excerpt(&peer.title, PEER_TITLE_CHARS),
        });
    }
    out
}

/// For each node id, the (declaring node, edge index) of every edge an active node declares
/// towards it, declaring node newest (highest id) first.
fn incoming_index(all: &BTreeMap<u64, Node>) -> BTreeMap<u64, Vec<(u64, usize)>> {
    let mut map: BTreeMap<u64, Vec<(u64, usize)>> = BTreeMap::new();
    for node in all
        .values()
        .rev()
        .filter(|n| n.status == NodeStatus::Active)
    {
        for (i, e) in node.edges.iter().enumerate() {
            if e.to != node.id {
                map.entry(e.to).or_default().push((node.id, i));
            }
        }
    }
    map
}

impl View {
    /// Describes a listing: `nodes` in the order the search listed them, `trace` the candidates
    /// that matched on their own text, `all` the pocket's nodes (for peer titles, incoming edges
    /// and the active count).
    pub fn build(
        nodes: &[Node],
        signals: Signals,
        trace: &Trace,
        all: &BTreeMap<u64, Node>,
    ) -> View {
        let incoming = incoming_index(all);
        let direct: Vec<&Node> = nodes.iter().filter(|n| trace.contains_key(&n.id)).collect();
        let best = direct
            .iter()
            .map(|n| trace[&n.id].score)
            .fold(f64::NEG_INFINITY, f64::max);
        let mut hits: Vec<(usize, Hit)> = direct
            .iter()
            .enumerate()
            .map(|(pos, n)| {
                let t = trace[&n.id];
                let score = if best > 0.0 { t.score / best } else { 1.0 };
                let mut edges = edges_of(n, all, &incoming);
                let edges_more = edges.len().saturating_sub(MAX_EDGES);
                edges.truncate(MAX_EDGES);
                let hit = Hit {
                    id: n.id,
                    form: form_name(n),
                    title: one_line(&n.title),
                    desc: excerpt(&n.desc, EXCERPT_CHARS),
                    matched: match (t.keyword, t.meaning) {
                        (true, true) => "both",
                        (false, true) => "meaning",
                        _ => "keyword",
                    },
                    score: (score * 100.0).round() / 100.0,
                    edges,
                    edges_more,
                };
                (pos, hit)
            })
            .collect();
        // Best first; ties keep the order the search listed them in.
        hits.sort_by(|a, b| b.1.score.total_cmp(&a.1.score).then(a.0.cmp(&b.0)));
        let hits: Vec<Hit> = hits.into_iter().map(|(_, h)| h).collect();
        let listed: Vec<u64> = nodes.iter().map(|n| n.id).collect();
        let anchors: Vec<u64> = hits
            .iter()
            .map(|h| h.id)
            .chain(listed.iter().copied().filter(|id| !trace.contains_key(id)))
            .collect();
        let related = nodes
            .iter()
            .filter(|n| !trace.contains_key(&n.id))
            .map(|n| {
                let around = edges_of(n, all, &incoming);
                // The first direct hit it touches, else the first other listed node before it.
                let via = anchors
                    .iter()
                    .take_while(|id| **id != n.id || trace.contains_key(id))
                    .filter(|id| **id != n.id)
                    .find_map(|id| around.iter().find(|e| e.to == *id))
                    .map(|e| Via {
                        id: e.to,
                        label: e.label.clone(),
                        dir: e.dir,
                    });
                Related {
                    id: n.id,
                    form: form_name(n),
                    title: one_line(&n.title),
                    via,
                }
            })
            .collect();
        View {
            pocket: nodes
                .first()
                .map(|n| n.pocket.clone())
                .unwrap_or_else(|| memb_core::DEFAULT_POCKET.to_string()),
            degraded: signals.degraded(),
            hits,
            related,
            active: all
                .values()
                .filter(|n| n.status == NodeStatus::Active)
                .count(),
        }
    }

    fn total(&self) -> usize {
        self.hits.len() + self.related.len()
    }

    fn empty_sentence(&self, text: bool) -> String {
        let where_ = if text {
            format!(" in pocket {}", self.pocket)
        } else {
            String::new()
        };
        if self.active == 0 {
            format!("0 nodes match{where_}. The pocket holds 0 nodes. remember writes the first.")
        } else {
            let s = if self.active == 1 { "" } else { "s" };
            format!(
                "0 nodes match{where_}. The pocket holds {} active node{s}.",
                self.active
            )
        }
    }

    fn counts(&self) -> String {
        let s = if self.total() == 1 { "" } else { "s" };
        format!("{} node{s}", self.total())
    }

    /// The JSON `summary`: the counts, from the same fields the reply carries.
    pub fn summary(&self) -> String {
        let body = if self.total() == 0 {
            self.empty_sentence(false)
        } else {
            format!(
                "{}: {} direct, {} related.",
                self.counts(),
                self.hits.len(),
                self.related.len()
            )
        };
        if self.degraded.is_empty() {
            body
        } else {
            format!("partial · {body}")
        }
    }

    /// The outline: a `PARTIAL ·` line per raised flag first, the header, then DIRECT and RELATED.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for flag in &self.degraded {
            out.push_str("PARTIAL · ");
            out.push_str(notice(flag));
            out.push('\n');
        }
        if self.total() == 0 {
            out.push_str(&self.empty_sentence(true));
            return out;
        }
        out.push_str(&format!(
            "{} in pocket {}: {} direct, {} related.\n",
            self.counts(),
            self.pocket,
            self.hits.len(),
            self.related.len()
        ));
        if !self.hits.is_empty() {
            out.push_str("\nDIRECT\n");
            for h in &self.hits {
                out.push_str(&format!(
                    "#{} {} · {} · {} {:.2}\n",
                    h.id, h.form, h.title, h.matched, h.score
                ));
                if !h.desc.is_empty() {
                    out.push_str(&format!("   {}\n", h.desc));
                }
                if !h.edges.is_empty() {
                    let mut line: Vec<String> = h
                        .edges
                        .iter()
                        .map(|e| format!("{} {} #{} {}", arrow(e.dir), e.label, e.to, e.title))
                        .collect();
                    if h.edges_more > 0 {
                        line.push(format!("(+{} more)", h.edges_more));
                    }
                    out.push_str(&format!("   {}\n", line.join("  ")));
                }
            }
        }
        if !self.related.is_empty() {
            out.push_str("\nRELATED\n");
            for r in &self.related {
                match &r.via {
                    Some(v) => out.push_str(&format!(
                        "#{} {} · {} · {} {} #{}\n",
                        r.id,
                        r.form,
                        r.title,
                        arrow(v.dir),
                        v.label,
                        v.id
                    )),
                    None => out.push_str(&format!("#{} {} · {}\n", r.id, r.form, r.title)),
                }
            }
        }
        out.truncate(out.trim_end().len());
        out
    }

    /// The grouped JSON, keys in a fixed human-first order (written by hand: the JSON library
    /// sorts keys).
    pub fn json(&self) -> String {
        let array = |items: Vec<String>| format!("[{}]", items.join(","));
        let hits = self
            .hits
            .iter()
            .map(|h| {
                let edges = h
                    .edges
                    .iter()
                    .map(|e| {
                        ordered(vec![
                            ("label", json!(e.label).to_string()),
                            ("dir", json!(dir_name(e.dir)).to_string()),
                            ("to", e.to.to_string()),
                            ("title", json!(e.title).to_string()),
                        ])
                    })
                    .collect();
                let mut f = vec![
                    ("id", h.id.to_string()),
                    ("form", json!(h.form).to_string()),
                    ("title", json!(h.title).to_string()),
                    ("desc", json!(h.desc).to_string()),
                    ("match", json!(h.matched).to_string()),
                    ("score", json!(h.score).to_string()),
                    ("edges", array(edges)),
                ];
                if h.edges_more > 0 {
                    f.push(("edges_more", h.edges_more.to_string()));
                }
                ordered(f)
            })
            .collect();
        let related = self
            .related
            .iter()
            .map(|r| {
                let mut f = vec![
                    ("id", r.id.to_string()),
                    ("form", json!(r.form).to_string()),
                    ("title", json!(r.title).to_string()),
                ];
                if let Some(v) = &r.via {
                    f.push((
                        "via",
                        ordered(vec![
                            ("id", v.id.to_string()),
                            ("label", json!(v.label).to_string()),
                            ("dir", json!(dir_name(v.dir)).to_string()),
                        ]),
                    ));
                }
                ordered(f)
            })
            .collect();
        ordered(vec![
            ("summary", json!(self.summary()).to_string()),
            ("pocket", json!(self.pocket).to_string()),
            ("partial", (!self.degraded.is_empty()).to_string()),
            ("degraded", json!(self.degraded).to_string()),
            (
                "notices",
                json!(self.degraded.iter().map(|f| notice(f)).collect::<Vec<_>>()).to_string(),
            ),
            ("hits", array(hits)),
            ("related", array(related)),
        ])
    }
}

/// A JSON object with its keys in the given order; each value is already JSON text.
fn ordered(fields: Vec<(&str, String)>) -> String {
    let parts: Vec<String> = fields
        .into_iter()
        .map(|(k, v)| format!("{}:{v}", Value::String(k.to_string())))
        .collect();
    format!("{{{}}}", parts.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;
    use memb_core::{Edge, Form};
    use memb_rag::HitTrace;

    fn node(id: u64, title: &str, form: Form, edges: Vec<Edge>) -> Node {
        Node {
            id,
            title: title.into(),
            desc: format!("{title} in detail."),
            form,
            status: NodeStatus::Active,
            edges,
            properties: BTreeMap::new(),
            supersedes: None,
            created_at_ms: 0,
            updated_at_ms: 0,
            pocket: "memory".into(),
            form_version: 1,
        }
    }
    fn e(to: u64, label: &str) -> Edge {
        Edge {
            to,
            label: label.into(),
            dir: EdgeDir::Out,
        }
    }
    fn graph() -> BTreeMap<u64, Node> {
        [
            node(1, "Windows paths", Form::Topic, vec![]),
            node(2, "Daemon task", Form::Topic, vec![]),
            node(
                4,
                "Packaged apps redirect AppData writes",
                Form::Fact,
                vec![e(1, "about")],
            ),
            node(
                6,
                "The daemon is a console process",
                Form::Fact,
                vec![e(2, "about")],
            ),
            node(
                7,
                "Task logon failed",
                Form::Fact,
                vec![e(2, "about"), e(1, "about")],
            ),
            node(
                8,
                "Redirection explains the split",
                Form::Claim,
                vec![e(4, "cites")],
            ),
            node(
                10,
                "Moving the exe fixed it",
                Form::Claim,
                vec![e(7, "cites")],
            ),
        ]
        .into_iter()
        .map(|n| (n.id, n))
        .collect()
    }
    fn trace(entries: &[(u64, bool, bool, f64)]) -> Trace {
        entries
            .iter()
            .map(|(id, k, m, s)| {
                (
                    *id,
                    HitTrace {
                        keyword: *k,
                        meaning: *m,
                        score: *s,
                    },
                )
            })
            .collect()
    }

    #[test]
    fn direct_hits_are_by_score_with_match_and_incoming_edges_and_related_nodes_carry_via() {
        let all = graph();
        let listed: Vec<Node> = [7, 6, 4, 2, 1, 10, 8]
            .iter()
            .map(|id| all[id].clone())
            .collect();
        let t = trace(&[
            (7, true, true, 1.6),
            (6, false, true, 1.1),
            (4, false, true, 1.024),
        ]);
        let v = View::build(&listed, Signals::default(), &t, &all);
        assert_eq!(
            v.hits.iter().map(|h| h.id).collect::<Vec<_>>(),
            vec![7, 6, 4]
        );
        assert_eq!((v.hits[0].matched, v.hits[0].score), ("both", 1.0));
        assert_eq!((v.hits[1].matched, v.hits[1].score), ("meaning", 0.69));
        assert_eq!(v.hits[2].score, 0.64);
        let e7: Vec<(u64, EdgeDir, &str)> = v.hits[0]
            .edges
            .iter()
            .map(|e| (e.to, e.dir, e.label.as_str()))
            .collect();
        assert_eq!(
            e7,
            vec![
                (2, EdgeDir::Out, "about"),
                (1, EdgeDir::Out, "about"),
                (10, EdgeDir::In, "cites")
            ]
        );
        let via: Vec<(u64, u64, EdgeDir)> = v
            .related
            .iter()
            .map(|r| r.via.as_ref().map(|x| (r.id, x.id, x.dir)).unwrap())
            .collect();
        assert_eq!(
            via,
            vec![
                (2, 7, EdgeDir::In),
                (1, 7, EdgeDir::In),
                (10, 7, EdgeDir::Out),
                (8, 4, EdgeDir::Out)
            ]
        );
        let text = v.text();
        assert!(text.starts_with("7 nodes in pocket memory: 3 direct, 4 related.\n\nDIRECT\n#7 fact · Task logon failed · both 1.00\n"), "{text}");
        assert!(text.contains("   → about #2 Daemon task  → about #1 Windows paths  ← cites #10 Moving the exe fixed it\n"), "{text}");
        assert!(
            text.contains("\nRELATED\n#2 topic · Daemon task · ← about #7\n"),
            "{text}"
        );
        assert!(
            text.ends_with("#8 claim · Redirection explains the split · → cites #4"),
            "{text}"
        );
        assert!(!text.contains("PARTIAL"));
    }

    #[test]
    fn json_keys_come_in_the_fixed_order_and_agree_with_the_text() {
        let all = graph();
        let listed: Vec<Node> = [7, 2].iter().map(|id| all[id].clone()).collect();
        let v = View::build(
            &listed,
            Signals {
                embed_offline: true,
                edges_capped: true,
                ..Default::default()
            },
            &trace(&[(7, true, false, 0.9)]),
            &all,
        );
        let s = v.json();
        let parsed: Value = serde_json::from_str(&s).unwrap();
        let keys: Vec<&str> = [
            "\"summary\"",
            "\"pocket\"",
            "\"partial\"",
            "\"degraded\"",
            "\"notices\"",
            "\"hits\"",
            "\"related\"",
        ]
        .to_vec();
        let pos: Vec<usize> = keys.iter().map(|k| s.find(k).unwrap()).collect();
        assert!(pos.windows(2).all(|w| w[0] < w[1]), "{s}");
        assert_eq!(parsed["summary"], "partial · 2 nodes: 1 direct, 1 related.");
        assert_eq!(parsed["partial"], true);
        assert_eq!(parsed["degraded"], json!(["embed_offline", "edges_capped"]));
        assert_eq!(parsed["notices"][0], notice("embed_offline"));
        assert_eq!(parsed["hits"][0]["match"], "keyword");
        assert_eq!(parsed["hits"][0]["score"], 1.0);
        assert_eq!(
            parsed["hits"][0]["edges"][2],
            json!({"label":"cites","dir":"in","to":10,"title":"Moving the exe fixed it"})
        );
        assert_eq!(
            parsed["related"][0]["via"],
            json!({"id":7,"label":"about","dir":"in"})
        );
        let hit = &s[s.find("\"hits\"").unwrap()..];
        let order: Vec<usize> = [
            "\"id\"",
            "\"form\"",
            "\"title\"",
            "\"desc\"",
            "\"match\"",
            "\"score\"",
            "\"edges\"",
        ]
        .iter()
        .map(|k| hit.find(k).unwrap())
        .collect();
        assert!(order.windows(2).all(|w| w[0] < w[1]), "{hit}");
        for key in [
            "created_at_ms",
            "updated_at_ms",
            "form_version",
            "status",
            "properties",
            "supersedes",
            "\"nodes\"",
            "\"notice\"",
        ] {
            assert!(!s.contains(key), "{key} must not be in a search reply: {s}");
        }
        let text = v.text();
        assert!(
            text.starts_with(&format!(
                "PARTIAL · {}\nPARTIAL · {}\n2 nodes in pocket memory",
                notice("embed_offline"),
                notice("edges_capped")
            )),
            "{text}"
        );
    }

    #[test]
    fn an_empty_result_says_how_many_nodes_the_pocket_holds() {
        let all = graph();
        let v = View::build(&[], Signals::default(), &Trace::new(), &all);
        assert_eq!(
            v.text(),
            "0 nodes match in pocket memory. The pocket holds 7 active nodes."
        );
        assert_eq!(
            serde_json::from_str::<Value>(&v.json()).unwrap()["summary"],
            "0 nodes match. The pocket holds 7 active nodes."
        );
        let none = View::build(&[], Signals::default(), &Trace::new(), &BTreeMap::new());
        assert_eq!(
            none.text(),
            "0 nodes match in pocket memory. The pocket holds 0 nodes. remember writes the first."
        );
    }

    /// T074: a search that finds nothing still tells a caller whether it is complete: the flags
    /// come first in the text, and the JSON always has `partial` and `degraded`.
    #[test]
    fn an_empty_result_still_carries_the_completeness_contract() {
        let all = graph();
        let clean = View::build(&[], Signals::default(), &Trace::new(), &all);
        assert!(!clean.text().contains("PARTIAL"), "{}", clean.text());
        let parsed: Value = serde_json::from_str(&clean.json()).unwrap();
        assert_eq!(parsed["partial"], false);
        assert_eq!(parsed["degraded"], json!([]));
        assert_eq!(parsed["notices"], json!([]));
        assert_eq!(parsed["hits"], json!([]));

        let flagged = View::build(
            &[],
            Signals {
                embed_offline: true,
                ..Default::default()
            },
            &Trace::new(),
            &all,
        );
        let text = flagged.text();
        assert_eq!(
            text,
            format!(
                "PARTIAL · {}\n0 nodes match in pocket memory. The pocket holds 7 active nodes.",
                notice("embed_offline")
            )
        );
        let parsed: Value = serde_json::from_str(&flagged.json()).unwrap();
        assert_eq!(parsed["partial"], true);
        assert_eq!(parsed["degraded"], json!(["embed_offline"]));
        assert_eq!(parsed["notices"][0], notice("embed_offline"));
        assert_eq!(
            parsed["summary"],
            "partial · 0 nodes match. The pocket holds 7 active nodes."
        );
        // An empty pocket is complete too, and says what fills it.
        let none = View::build(&[], Signals::default(), &Trace::new(), &BTreeMap::new());
        let parsed: Value = serde_json::from_str(&none.json()).unwrap();
        assert_eq!(
            (parsed["partial"].clone(), parsed["degraded"].clone()),
            (json!(false), json!([]))
        );
    }

    #[test]
    fn edges_are_capped_at_four_with_a_count_and_text_stays_on_one_line() {
        let mut all = graph();
        for id in 20..26 {
            all.insert(
                id,
                node(id, &format!("Fact {id}"), Form::Fact, vec![e(2, "about")]),
            );
        }
        all.get_mut(&2).unwrap().title = "Daemon\n task".into();
        let listed = vec![all[&2].clone()];
        let v = View::build(
            &listed,
            Signals::default(),
            &trace(&[(2, true, false, 1.0)]),
            &all,
        );
        assert_eq!(v.hits[0].edges.len(), MAX_EDGES);
        assert_eq!(
            v.hits[0].edges_more, 4,
            "6 new facts plus facts 6 and 7 point at the topic"
        );
        assert_eq!(v.hits[0].edges[0].to, 25, "incoming edges newest first");
        let text = v.text();
        assert!(
            text.contains("#2 topic · Daemon task · keyword 1.00\n"),
            "{text}"
        );
        assert!(text.contains("(+4 more)"), "{text}");
        assert!(serde_json::from_str::<Value>(&v.json()).unwrap()["hits"][0]["edges_more"] == 4);
    }

    #[test]
    fn excerpts_cut_at_a_word_boundary_and_mark_the_cut() {
        assert_eq!(excerpt("short  text\n here", 140), "short text here");
        let long = "word ".repeat(40);
        let cut = excerpt(&long, 140);
        assert!(
            cut.ends_with("word…") && cut.chars().count() <= 141,
            "{cut}"
        );
        assert_eq!(
            excerpt(&"x".repeat(200), 10),
            format!("{}…", "x".repeat(10))
        );
    }
}
