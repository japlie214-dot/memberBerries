//! Edge-aware search (T067), from the measurements of the T066 spike (evidence/spike-edge-aware-search.md).
//!
//! Three independent mechanisms, each with its own switch:
//!
//! * **boost along the arrow** (`retrieval.edge_boost`, default 0.3): a candidate passes that share
//!   of its score to the nodes it points at (an `out` edge, and both ends of a two-way edge). Never
//!   against the arrow: a parent that outranks the specific node that answers was measured to lose
//!   (MRR 0.42 to 0.37).
//! * **scored fill** (`retrieval.edge_fill`, default 0.5): after the seeds, the parent fact of each
//!   claim seed, then the slots that are left go to the best-scored edge neighbours of the
//!   candidates (either direction), then the claims of fact seeds. It is *added to* today's
//!   expansion; replacing the parent-fact step loses claim-like questions (r@8 1.00 to 0.78).
//! * **own-edge text** (`retrieval.edge_text`, default on): the words `label peer-title` of a node's
//!   own out-edges are indexed with the node (embedded and keyword text); nothing is stored.
//!
//! With `edge_boost = 0`, `edge_fill = 0` and `edge_text = false` the search is exactly what it was
//! before this module.
use memb_core::{EdgeDir, Form, Node, NodeStatus};
use memb_store::Store;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

/// Share of a candidate's score passed along an arrow when `MEMB_RETRIEVAL_EDGE_BOOST` is unset.
pub const DEFAULT_EDGE_BOOST: f64 = 0.3;
/// Weight of an edge neighbour in the fill when `MEMB_RETRIEVAL_EDGE_FILL` is unset.
pub const DEFAULT_EDGE_FILL: f64 = 0.5;
/// Most `label peer-title` mentions added to one node's indexed text.
pub const MAX_MENTIONS: usize = 8;
/// The recipe the indexed text follows. It is part of the tag of the persisted hot set, so a
/// vector built under another recipe is never taken for a current one.
pub const TEXT_RECIPE: &str = "etext1";

/// How a search uses edges. `boost` and `fill` are weights between 0 and 1 (0 turns the layer
/// off); `text` says whether a node's own out-edge words are part of its indexed text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EdgeSearch {
    pub boost: f64,
    pub fill: f64,
    pub text: bool,
}

impl EdgeSearch {
    /// Everything off: the search as it was before T067.
    pub const fn off() -> Self {
        EdgeSearch {
            boost: 0.0,
            fill: 0.0,
            text: false,
        }
    }

    /// The defaults the spike recommended.
    pub const fn recommended() -> Self {
        EdgeSearch {
            boost: DEFAULT_EDGE_BOOST,
            fill: DEFAULT_EDGE_FILL,
            text: true,
        }
    }

    /// From `MEMB_RETRIEVAL_EDGE_BOOST`, `MEMB_RETRIEVAL_EDGE_FILL` and `MEMB_RETRIEVAL_EDGE_TEXT`
    /// (`memb` fills them from `[retrieval]` in config.toml). An unset or invalid value means the
    /// default; a weight outside 0..=1 is invalid.
    pub fn from_env() -> Self {
        let weight = |name: &str, default: f64| {
            std::env::var(name)
                .ok()
                .and_then(|v| v.trim().parse::<f64>().ok())
                .filter(|w| w.is_finite() && (0.0..=1.0).contains(w))
                .unwrap_or(default)
        };
        let text = !matches!(
            std::env::var("MEMB_RETRIEVAL_EDGE_TEXT")
                .ok()
                .as_deref()
                .map(str::trim),
            Some("0") | Some("false")
        );
        EdgeSearch {
            boost: weight("MEMB_RETRIEVAL_EDGE_BOOST", DEFAULT_EDGE_BOOST),
            fill: weight("MEMB_RETRIEVAL_EDGE_FILL", DEFAULT_EDGE_FILL),
            text,
        }
    }

    /// Whether any ranking layer is on.
    pub fn ranks(&self) -> bool {
        self.boost > 0.0 || self.fill > 0.0
    }

    /// Whether anything differs from the search before T067.
    pub fn is_active(&self) -> bool {
        self.ranks() || self.text
    }
}

/// The arrows between active nodes, in memory. An edge a node declares is one arrow (`out`: the
/// node to the target; `in`: the target to the node) or two (`both`). Built once per knowledge
/// base version and shared; a lookup costs about 0.002 ms against about 14 to 35 ms for the same
/// lookup through the store (T066).
#[derive(Debug, Default)]
pub struct Adjacency {
    forward: BTreeMap<u64, Vec<u64>>,
    reverse: BTreeMap<u64, Vec<u64>>,
}

impl Adjacency {
    pub fn build(all: &BTreeMap<u64, Node>) -> Adjacency {
        let active = |id: u64| all.get(&id).is_some_and(|n| n.status == NodeStatus::Active);
        let mut adj = Adjacency::default();
        for node in all.values().filter(|n| n.status == NodeStatus::Active) {
            for edge in &node.edges {
                if edge.to == node.id || !active(edge.to) {
                    continue;
                }
                match edge.dir {
                    EdgeDir::Out => adj.arrow(node.id, edge.to),
                    EdgeDir::In => adj.arrow(edge.to, node.id),
                    EdgeDir::Both => {
                        adj.arrow(node.id, edge.to);
                        adj.arrow(edge.to, node.id);
                    }
                }
            }
        }
        adj
    }

    fn arrow(&mut self, from: u64, to: u64) {
        let out = self.forward.entry(from).or_default();
        if !out.contains(&to) {
            out.push(to);
        }
        let back = self.reverse.entry(to).or_default();
        if !back.contains(&from) {
            back.push(from);
        }
    }

    /// The nodes `id` points at.
    pub fn along(&self, id: u64) -> &[u64] {
        self.forward.get(&id).map_or(&[], Vec::as_slice)
    }

    /// Every node joined to `id` by an arrow in either direction, once each.
    pub fn neighbours(&self, id: u64) -> Vec<u64> {
        let mut out: Vec<u64> = self.along(id).to_vec();
        for p in self.reverse.get(&id).map_or(&[][..], Vec::as_slice) {
            if !out.contains(p) {
                out.push(*p);
            }
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.forward.is_empty()
    }
}

type AdjacencyCache = Mutex<HashMap<std::path::PathBuf, (u64, Arc<Adjacency>)>>;

fn adjacency_cache() -> &'static AdjacencyCache {
    static CACHE: OnceLock<AdjacencyCache> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// The adjacency at knowledge base version `version`, built from `all` (the nodes the caller
/// loaded for this search) the first time and kept for the next search at the same version.
/// The caller reads `version` BEFORE it loads `all`: a write that lands in between can only make
/// `all` newer than the version it is cached under, so the next search (which sees the newer
/// version) rebuilds; the reverse order could cache older nodes under a newer version.
pub fn adjacency(store: &Store, all: &BTreeMap<u64, Node>, version: Option<u64>) -> Arc<Adjacency> {
    if let Some(v) = version {
        if let Ok(cache) = adjacency_cache().lock() {
            if let Some((cached, adj)) = cache.get(store.root()) {
                if *cached == v {
                    return adj.clone();
                }
            }
        }
    }
    let adj = Arc::new(Adjacency::build(all));
    if let (Some(v), Ok(mut cache)) = (version, adjacency_cache().lock()) {
        cache.insert(store.root().to_path_buf(), (v, adj.clone()));
    }
    adj
}

/// The words a node's own out-edges add to its indexed text, in edge order, at most
/// `MAX_MENTIONS`: `label peer-title` for every `out` and `both` edge whose target is an active
/// node. Empty when the node declares none.
pub fn edge_mentions(all: &BTreeMap<u64, Node>, node: &Node) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    for edge in &node.edges {
        if !matches!(edge.dir, EdgeDir::Out | EdgeDir::Both) {
            continue;
        }
        let Some(peer) = all.get(&edge.to).filter(|p| p.status == NodeStatus::Active) else {
            continue;
        };
        parts.push(format!("{} {}", edge.label, peer.title));
        if parts.len() >= MAX_MENTIONS {
            break;
        }
    }
    parts
}

/// The description a node is indexed under: its own, then its edge mentions joined by `. `.
/// Equal to the stored description for a node with no mention, so such a node keeps the vector
/// it already has.
pub fn indexed_desc(all: &BTreeMap<u64, Node>, node: &Node) -> String {
    let mut parts = edge_mentions(all, node);
    let hints = memb_core::lesson_hints(node);
    if !hints.is_empty() {
        parts.insert(0, hints);
    }
    if parts.is_empty() {
        node.desc.clone()
    } else {
        format!("{} {}", node.desc, parts.join(". "))
    }
}

/// The mention text of every active node that has any, for the keyword search.
pub fn mention_map(all: &BTreeMap<u64, Node>) -> BTreeMap<u64, String> {
    all.values()
        .filter(|n| n.status == NodeStatus::Active)
        .filter_map(|n| {
            let parts = edge_mentions(all, n);
            (!parts.is_empty()).then(|| (n.id, parts.join(". ")))
        })
        .collect()
}

fn sorted(scores: BTreeMap<u64, f64>) -> Vec<(u64, f64)> {
    let mut v: Vec<(u64, f64)> = scores.into_iter().collect();
    v.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    v
}

/// The candidates best first, ties by id: what today's ranking does with no graph.
pub fn rank(base: &BTreeMap<u64, f64>) -> Vec<(u64, f64)> {
    sorted(base.clone())
}

/// The candidates after the boost along the arrow: each candidate passes `boost` of its score to
/// every node it points at (a node that was not a candidate enters through it).
pub fn boosted(base: &BTreeMap<u64, f64>, adj: &Adjacency, boost: f64) -> Vec<(u64, f64)> {
    let mut total = base.clone();
    if boost > 0.0 {
        let mut passed: BTreeMap<u64, f64> = BTreeMap::new();
        for (id, score) in base {
            for to in adj.along(*id) {
                *passed.entry(*to).or_default() += boost * score;
            }
        }
        for (id, v) in passed {
            *total.entry(id).or_default() += v;
        }
    }
    sorted(total)
}

/// The nodes that follow the `top_k` best candidates, best first: the remaining candidates by
/// their own score, and every node an edge reaches from any candidate (either direction) that is
/// not a candidate itself, scored `fill` times the sum of the scores of the candidates it is
/// joined to.
pub fn fill_order(base: &BTreeMap<u64, f64>, adj: &Adjacency, fill: f64, top_k: usize) -> Vec<u64> {
    let ranked = sorted(base.clone());
    let mut rest: BTreeMap<u64, f64> = ranked.iter().skip(top_k).copied().collect();
    if fill > 0.0 {
        let mut reached: BTreeMap<u64, f64> = BTreeMap::new();
        for (id, score) in base {
            for peer in adj.neighbours(*id) {
                if !base.contains_key(&peer) {
                    *reached.entry(peer).or_default() += fill * score;
                }
            }
        }
        for (id, v) in reached {
            *rest.entry(id).or_default() += v;
        }
    }
    sorted(rest).into_iter().map(|(id, _)| id).collect()
}

/// Which nodes a search lists, in order, before the cap: the parent fact of each claim seed, the
/// fill, then the claims of fact seeds (S7 and S8 of the spike). `exp_tail` is today's expansion
/// of the seeds with the seeds themselves removed.
pub fn compose(max_total: usize, parts: &[&[u64]]) -> Vec<u64> {
    let mut out: Vec<u64> = Vec::new();
    for part in parts {
        for id in *part {
            if out.len() < max_total && !out.contains(id) {
                out.push(*id);
            }
        }
    }
    out
}

/// The active parent facts of the claim seeds (out-edge targets), in seed order.
pub fn claim_parents(all: &BTreeMap<u64, Node>, seeds: &[u64]) -> Vec<u64> {
    let mut out = Vec::new();
    for id in seeds {
        let Some(n) = all
            .get(id)
            .filter(|n| n.status == NodeStatus::Active && n.form == Form::Claim)
        else {
            continue;
        };
        for p in n.parent_ids() {
            if all.get(&p).is_some_and(|x| x.status == NodeStatus::Active) && !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// The nodes a search lists for `seeds` and the candidate scores `base`, under `es`:
/// with no fill, today's expansion of the (boosted) seeds; with fill, the S7/S8 order.
pub fn select(
    all: &BTreeMap<u64, Node>,
    adj: &Adjacency,
    base: &BTreeMap<u64, f64>,
    es: &EdgeSearch,
    top_k: usize,
) -> Vec<Node> {
    select_report(all, adj, base, es, top_k).0
}

/// What a listing left out (T069), see `select_report`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Caps {
    /// An arrow from a listed node led to a node the listing did not have a slot for: the parent
    /// fact of a claim seed, or a neighbour of a candidate (the fill).
    pub edges: bool,
    /// A fact seed has an active claim that is not in the listing.
    pub claims: bool,
}

/// Whether a fact among `seeds` has an active claim (a claim with an edge to it) that is not in
/// `listed`.
pub fn claims_left_out(all: &BTreeMap<u64, Node>, seeds: &[u64], listed: &[u64]) -> bool {
    seeds
        .iter()
        .filter(|id| {
            all.get(*id)
                .is_some_and(|n| n.status == NodeStatus::Active && n.form == Form::Fact)
        })
        .any(|fact| {
            all.values().any(|c| {
                c.status == NodeStatus::Active
                    && c.form == Form::Claim
                    && c.has_edge_to(*fact)
                    && !listed.contains(&c.id)
            })
        })
}

/// `select`, plus what the cut left out.
pub fn select_report(
    all: &BTreeMap<u64, Node>,
    adj: &Adjacency,
    base: &BTreeMap<u64, f64>,
    es: &EdgeSearch,
    top_k: usize,
) -> (Vec<Node>, Caps) {
    let max_total = 8.max(top_k);
    let order = if es.boost > 0.0 {
        boosted(base, adj, es.boost)
    } else {
        rank(base)
    };
    let seeds: Vec<u64> = order.iter().take(top_k).map(|(id, _)| *id).collect();
    if es.fill <= 0.0 {
        let nodes = Store::expand_in(all, &seeds, max_total);
        let listed: Vec<u64> = nodes.iter().map(|n| n.id).collect();
        let caps = Caps {
            edges: claim_parents(all, &seeds)
                .iter()
                .any(|p| !listed.contains(p)),
            claims: claims_left_out(all, &seeds, &listed),
        };
        return (nodes, caps);
    }
    let parents = claim_parents(all, &seeds);
    let extras = fill_order(base, adj, es.fill, top_k);
    // Today's expansion of the seeds, without the seeds and the parents: the claims of fact seeds.
    let expansion = Store::expand_in(all, &seeds, usize::MAX);
    let seed_set: BTreeSet<u64> = seeds.iter().copied().collect();
    let children: Vec<u64> = expansion
        .iter()
        .map(|n| n.id)
        .filter(|id| !seed_set.contains(id) && !parents.contains(id))
        .collect();
    let ids = compose(max_total, &[&seeds, &parents, &extras, &children]);
    let nodes = Store::expand_in(all, &ids, ids.len());
    let listed: Vec<u64> = nodes.iter().map(|n| n.id).collect();
    // The nodes an edge reached from a candidate (not candidates themselves) and the parent facts
    // of the claim seeds: any that did not fit.
    let reached: Vec<u64> = base
        .keys()
        .flat_map(|id| adj.neighbours(*id))
        .filter(|p| !base.contains_key(p))
        .collect();
    let caps = Caps {
        edges: parents
            .iter()
            .chain(reached.iter())
            .any(|id| !listed.contains(id)),
        claims: claims_left_out(all, &seeds, &listed),
    };
    (nodes, caps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use memb_core::Edge;

    fn node(id: u64, title: &str, form: Form, edges: Vec<Edge>) -> Node {
        Node {
            id,
            title: title.into(),
            desc: format!("{title} description"),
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
    fn out(to: u64, label: &str) -> Edge {
        Edge {
            to,
            label: label.into(),
            dir: EdgeDir::Out,
        }
    }

    fn graph() -> BTreeMap<u64, Node> {
        // topic 1; facts 2, 3 about topic 1; claim 4 cites fact 2; claim 5 cites fact 3; fact 6 needs fact 3
        [
            node(1, "Storage", Form::Topic, vec![]),
            node(2, "Redb is the store", Form::Fact, vec![out(1, "about")]),
            node(
                3,
                "One writer at a time",
                Form::Fact,
                vec![out(1, "about"), out(6, "needs")],
            ),
            node(
                4,
                "Benchmarked in March",
                Form::Claim,
                vec![out(2, "cites")],
            ),
            node(5, "Lock held by daemon", Form::Claim, vec![out(3, "cites")]),
            node(6, "Quorum rule", Form::Fact, vec![out(1, "about")]),
        ]
        .into_iter()
        .map(|n| (n.id, n))
        .collect()
    }

    #[test]
    fn the_boost_goes_along_the_arrow_and_never_against_it() {
        let all = graph();
        let adj = Adjacency::build(&all);
        let base: BTreeMap<u64, f64> = [(4, 1.0), (1, 0.5)].into_iter().collect();
        let ranked = boosted(&base, &adj, 0.3);
        let score = |id: u64| ranked.iter().find(|(i, _)| *i == id).map(|(_, s)| *s);
        assert!(
            (score(2).unwrap() - 0.3).abs() < 1e-9,
            "claim 4 points at fact 2 and passes 0.3 of 1.0: {ranked:?}"
        );
        assert!(
            (score(1).unwrap() - 0.5).abs() < 1e-9,
            "the topic is pointed at, not pointing: it gets nothing from fact 2 or claim 4"
        );
        assert_eq!(ranked[0].0, 4);
        // Against the arrow would have lifted the claim from the fact: the claim must not gain.
        let base: BTreeMap<u64, f64> = [(2, 1.0), (4, 0.4)].into_iter().collect();
        let ranked = boosted(&base, &adj, 0.3);
        assert!(
            (ranked.iter().find(|(i, _)| *i == 4).unwrap().1 - 0.4).abs() < 1e-9,
            "a fact does not pass score to the claims that cite it"
        );
    }

    #[test]
    fn two_way_edges_pass_score_both_ways_and_in_edges_are_the_target_pointing_at_the_node() {
        let mut all = graph();
        all.get_mut(&1).unwrap().edges = vec![Edge {
            to: 6,
            label: "related".into(),
            dir: EdgeDir::Both,
        }];
        all.get_mut(&6).unwrap().edges.push(Edge {
            to: 3,
            label: "gates".into(),
            dir: EdgeDir::In,
        });
        let adj = Adjacency::build(&all);
        assert!(
            adj.along(1).contains(&6) && adj.along(6).contains(&1),
            "both: an arrow each way"
        );
        assert!(
            adj.along(3).contains(&6) && !adj.along(6).contains(&3),
            "in: the target points at the node"
        );
    }

    #[test]
    fn a_retracted_node_has_no_arrows() {
        let mut all = graph();
        all.get_mut(&1).unwrap().status = NodeStatus::Retracted;
        let adj = Adjacency::build(&all);
        assert!(
            adj.along(2).is_empty(),
            "the topic is gone: fact 2 points at nothing"
        );
        assert!(adj.neighbours(1).is_empty());
    }

    #[test]
    fn the_fill_reaches_neighbours_in_both_directions_after_the_seeds() {
        let all = graph();
        let adj = Adjacency::build(&all);
        let base: BTreeMap<u64, f64> = [(3, 1.0), (2, 0.2)].into_iter().collect();
        let extras = fill_order(&base, &adj, 0.5, 1);
        // Seeds: top 1 (node 3). The rest: the candidate 2, and the nodes the candidates touch.
        assert!(
            extras.contains(&2)
                && extras.contains(&1)
                && extras.contains(&6)
                && extras.contains(&5),
            "{extras:?}"
        );
        assert!(!extras.contains(&3), "a seed is not repeated");
        let weight = |id: u64| extras.iter().position(|i| *i == id).unwrap();
        assert!(
            weight(1) < weight(5) || weight(1) < weight(2),
            "the topic joined to both candidates outranks single links"
        );
        assert_eq!(
            fill_order(&base, &adj, 0.0, 1),
            vec![2],
            "fill 0: only the remaining candidates, no edge nodes"
        );
    }

    #[test]
    fn select_keeps_the_parent_fact_of_a_claim_seed_ahead_of_the_fill() {
        let all = graph();
        let adj = Adjacency::build(&all);
        // A claim is the only seed; fill candidates would otherwise take the slots.
        let base: BTreeMap<u64, f64> = [(4, 1.0), (5, 0.9), (6, 0.8)].into_iter().collect();
        let es = EdgeSearch {
            boost: 0.0,
            fill: 0.5,
            text: false,
        };
        let listed: Vec<u64> = select(&all, &adj, &base, &es, 1)
            .iter()
            .map(|n| n.id)
            .collect();
        assert_eq!(listed[0], 4);
        assert_eq!(
            listed[1], 2,
            "the parent fact of claim 4 comes right after the seed: {listed:?}"
        );
        let off = EdgeSearch::off();
        let today: Vec<u64> = select(&all, &adj, &base, &off, 1)
            .iter()
            .map(|n| n.id)
            .collect();
        assert_eq!(
            today,
            Store::expand_in(&all, &[4], 8)
                .iter()
                .map(|n| n.id)
                .collect::<Vec<_>>(),
            "no layer: today's expansion"
        );
    }

    #[test]
    fn mentions_are_label_then_peer_title_for_own_out_edges_only_and_capped() {
        let mut all = graph();
        assert_eq!(
            edge_mentions(&all, &all[&3]),
            vec!["about Storage".to_string(), "needs Quorum rule".to_string()]
        );
        assert_eq!(
            indexed_desc(&all, &all[&3]),
            format!("{} about Storage. needs Quorum rule", all[&3].desc)
        );
        assert!(
            edge_mentions(&all, &all[&1]).is_empty(),
            "a topic declares no edge"
        );
        assert_eq!(
            indexed_desc(&all, &all[&1]),
            all[&1].desc,
            "no mention: the stored description, so the old vector is reused"
        );
        // An in-edge declared on the node is not one of its own out-edges.
        all.get_mut(&1).unwrap().edges = vec![Edge {
            to: 2,
            label: "backed".into(),
            dir: EdgeDir::In,
        }];
        assert!(edge_mentions(&all, &all[&1]).is_empty());
        // More than eight: the first eight stay.
        let many: Vec<Edge> = (0..12).map(|i| out(1, &format!("l{i}"))).collect();
        all.get_mut(&2).unwrap().edges = many;
        assert_eq!(edge_mentions(&all, &all[&2]).len(), MAX_MENTIONS);
        // A retracted peer adds nothing.
        all.get_mut(&1).unwrap().status = NodeStatus::Retracted;
        assert!(edge_mentions(&all, &all[&3])
            .iter()
            .all(|m| !m.contains("Storage")));
    }

    #[test]
    fn the_settings_come_from_the_environment_with_the_recommended_defaults() {
        let _guard = crate::TEST_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let names = [
            "MEMB_RETRIEVAL_EDGE_BOOST",
            "MEMB_RETRIEVAL_EDGE_FILL",
            "MEMB_RETRIEVAL_EDGE_TEXT",
        ];
        let saved: Vec<_> = names.iter().map(std::env::var_os).collect();
        for n in names {
            std::env::remove_var(n);
        }
        assert_eq!(EdgeSearch::from_env(), EdgeSearch::recommended());
        std::env::set_var("MEMB_RETRIEVAL_EDGE_BOOST", "0");
        std::env::set_var("MEMB_RETRIEVAL_EDGE_FILL", "0.8");
        std::env::set_var("MEMB_RETRIEVAL_EDGE_TEXT", "false");
        assert_eq!(
            EdgeSearch::from_env(),
            EdgeSearch {
                boost: 0.0,
                fill: 0.8,
                text: false
            }
        );
        std::env::set_var("MEMB_RETRIEVAL_EDGE_BOOST", "7");
        std::env::set_var("MEMB_RETRIEVAL_EDGE_FILL", "nope");
        assert_eq!(
            (EdgeSearch::from_env().boost, EdgeSearch::from_env().fill),
            (DEFAULT_EDGE_BOOST, DEFAULT_EDGE_FILL),
            "invalid values mean the default"
        );
        for (n, v) in names.iter().zip(saved) {
            match v {
                Some(v) => std::env::set_var(n, v),
                None => std::env::remove_var(n),
            }
        }
        assert!(
            EdgeSearch::off() != EdgeSearch::recommended()
                && !EdgeSearch::off().is_active()
                && EdgeSearch::recommended().ranks()
        );
    }

    /// A topic (1), a fact about it (2) and `claims` claims that cite the fact (ids from 3).
    fn fact_with_claims(claims: u64) -> BTreeMap<u64, Node> {
        let mut nodes = vec![
            node(1, "Marsupials", Form::Topic, vec![]),
            node(
                2,
                "Quokkas live on islands",
                Form::Fact,
                vec![out(1, "about")],
            ),
        ];
        for id in 3..3 + claims {
            nodes.push(node(
                id,
                &format!("Sighting {id}"),
                Form::Claim,
                vec![out(2, "cites")],
            ));
        }
        nodes.into_iter().map(|n| (n.id, n)).collect()
    }

    #[test]
    fn a_listing_that_holds_every_claim_and_parent_reports_no_cap() {
        let all = fact_with_claims(3);
        let adj = Adjacency::build(&all);
        let base: BTreeMap<u64, f64> = [(2, 1.0)].into_iter().collect();
        for es in [EdgeSearch::off(), EdgeSearch::recommended()] {
            let (nodes, caps) = select_report(&all, &adj, &base, &es, 5);
            assert!(nodes.len() >= 4, "{es:?}: {nodes:?}");
            assert_eq!(caps, Caps::default(), "{es:?}");
        }
        // a claim seed whose parent fact is listed
        let base: BTreeMap<u64, f64> = [(3, 1.0)].into_iter().collect();
        for es in [EdgeSearch::off(), EdgeSearch::recommended()] {
            assert_eq!(
                select_report(&all, &adj, &base, &es, 5).1,
                Caps::default(),
                "{es:?}"
            );
        }
    }

    #[test]
    fn claims_beyond_the_limit_and_the_slots_raise_claims_capped() {
        let all = fact_with_claims(9);
        let adj = Adjacency::build(&all);
        let base: BTreeMap<u64, f64> = [(2, 1.0)].into_iter().collect();
        // no fill: today's expansion adds at most 4 claims of the fact
        let (nodes, caps) = select_report(&all, &adj, &base, &EdgeSearch::off(), 5);
        assert_eq!(nodes.len(), 1 + memb_store::CLAIMS_PER_KNOWLEDGE);
        assert!(caps.claims && !caps.edges, "{caps:?}");
        // with fill: the topic and claims take the 8 slots; the rest are left out
        let (nodes, caps) = select_report(&all, &adj, &base, &EdgeSearch::recommended(), 5);
        assert_eq!(nodes.len(), 8);
        assert!(caps.claims && caps.edges, "{caps:?}");
    }

    #[test]
    fn claim_seeds_whose_parent_facts_do_not_fit_raise_edges_capped() {
        // six facts with one claim each; the five best candidates are claims, their parents need
        // five more slots and only three are left
        let mut nodes = vec![node(1, "Weather", Form::Topic, vec![])];
        for i in 0..6u64 {
            nodes.push(node(
                10 + i,
                &format!("Front {i}"),
                Form::Fact,
                vec![out(1, "about")],
            ));
            nodes.push(node(
                20 + i,
                &format!("Gust {i}"),
                Form::Claim,
                vec![out(10 + i, "cites")],
            ));
        }
        let all: BTreeMap<u64, Node> = nodes.into_iter().map(|n| (n.id, n)).collect();
        let adj = Adjacency::build(&all);
        let base: BTreeMap<u64, f64> = (0..6u64).map(|i| (20 + i, 1.0 - i as f64 * 0.01)).collect();
        for es in [EdgeSearch::off(), EdgeSearch::recommended()] {
            let (nodes, caps) = select_report(&all, &adj, &base, &es, 5);
            assert_eq!(nodes.len(), 8, "{es:?}");
            assert!(caps.edges, "{es:?}: {caps:?}");
        }
    }

    #[test]
    fn claims_left_out_looks_only_at_active_claims_of_fact_seeds() {
        let mut all = fact_with_claims(2);
        assert!(!claims_left_out(&all, &[2], &[2, 3, 4]));
        assert!(claims_left_out(&all, &[2], &[2, 3]));
        all.get_mut(&4).unwrap().status = NodeStatus::Retracted;
        assert!(
            !claims_left_out(&all, &[2], &[2, 3]),
            "a retracted claim is not left out"
        );
        assert!(
            !claims_left_out(&all, &[1, 3], &[1]),
            "a topic or a claim seed has no claims to leave out"
        );
    }
}
