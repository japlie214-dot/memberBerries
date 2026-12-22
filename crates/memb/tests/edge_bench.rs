//! Opt-in benchmark of edge-aware search: the T066 spike (layers measured in the bench) and, since T067,
//! `real_edge_search`, which measures the implementation in memb-rag against today's search.
//!
//! Spike (T066): does search gain from the graph's edges and their arrows?
//!
//! A deterministic synthetic graph (24 topics, ~384 facts, ~570 claims, plus `needs` edges between
//! facts and `related` edges between topics) with eight query classes whose right answers depend on
//! structure, scored with the shipped hybrid scoring (`fuse_scores`) as the baseline and a set of
//! experimental scoring layers on top of it. Synthetic text only, nothing from a real store.
//! Needs an installed model:
//!
//!   MEMB_BENCH_GEMMA_DIR=<model dir> MEMB_BENCH_OUT=<report file> \
//!     cargo test --release -p memb --test edge_bench -- --ignored --nocapture
//!
//! Edge model used here (what T065 will carry): from, to, a label, and an arrow that is one way
//! (from -> to) or two ways. Seen from one end an edge is `Out` (this node points at the peer),
//! `In` (the peer points at this node) or `Both`.
use memb_core::{edges_to, Draft, EdgeDir, EdgeSpec, Form};
use memb_embed::{apply_mrl, document_text, gemma::GemmaEmbedder, QuantizedVec};
use memb_rag::{fuse_scores, hybrid_search_edges, hybrid_search_with, EdgeSearch, FusionParams};
use memb_store::Store;
use redb::ReadableTable;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::Instant;

const FLOOR: f32 = 0.60; // GEMMA_SCORE_FLOOR, the shipped local default
const SEED_K: usize = 5; // DEFAULT_TOP_K
const PROD_MAX: usize = 8; // expand_one_hop(max(8, top_k))
const CLAIMS_PER_FACT: usize = 4; // CLAIMS_PER_KNOWLEDGE

// ---------------------------------------------------------------------------------------------
// deterministic generator

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            let j = self.below(i + 1);
            v.swap(i, j);
        }
    }
}

/// (keyword, title, description)
const TOPICS: [(&str, &str, &str); 24] = [
    (
        "billing",
        "Billing service",
        "Invoicing, payments and ledger entries for customers",
    ),
    (
        "search",
        "Search platform",
        "Indexing, ranking and query handling for the product catalogue",
    ),
    (
        "identity",
        "Identity management",
        "Sign-in, sessions and access control for staff and customers",
    ),
    (
        "notify",
        "Notification hub",
        "Email, text message and push delivery to users",
    ),
    (
        "ingest",
        "Data ingestion",
        "Collecting events and files from partner systems",
    ),
    (
        "reporting",
        "Reporting suite",
        "Dashboards, scheduled exports and analytics",
    ),
    (
        "inventory",
        "Inventory tracking",
        "Stock levels, warehouses and replenishment",
    ),
    (
        "shipping",
        "Shipping logistics",
        "Carriers, labels and delivery tracking",
    ),
    (
        "checkout",
        "Checkout flow",
        "Cart, promotions and order placement",
    ),
    (
        "catalog",
        "Product catalogue",
        "Listings, pricing and images",
    ),
    (
        "mobile",
        "Mobile app",
        "iOS and Android clients and release trains",
    ),
    (
        "frontend",
        "Web frontend",
        "Browser application, rendering and static assets",
    ),
    (
        "edge",
        "Content delivery",
        "Edge caching, certificates and routing",
    ),
    (
        "database",
        "Database operations",
        "Replication, migrations and tuning",
    ),
    (
        "pipeline",
        "Build pipeline",
        "Continuous integration, artifacts and releases",
    ),
    ("observe", "Observability", "Metrics, tracing and alerting"),
    (
        "secrets",
        "Secrets handling",
        "Keys, rotation and vault access",
    ),
    (
        "payroll",
        "Payroll processing",
        "Salaries, deductions and tax filing",
    ),
    (
        "hiring",
        "Recruiting process",
        "Candidates, interviews and offers",
    ),
    (
        "support",
        "Customer support",
        "Tickets, chat and escalation",
    ),
    (
        "ranking",
        "Recommendation engine",
        "Models, features and ranking experiments",
    ),
    (
        "fraud",
        "Fraud detection",
        "Risk scores, rules and manual review",
    ),
    (
        "compliance",
        "Compliance reviews",
        "Policies, audits and data protection",
    ),
    ("fleet", "Vehicle fleet", "Trucks, maintenance and routes"),
];

const PARTS: [&str; 24] = [
    "router",
    "indexer",
    "assembler",
    "dispatcher",
    "aggregator",
    "translator",
    "resolver",
    "collector",
    "planner",
    "tracker",
    "renderer",
    "synchroniser",
    "broker",
    "scanner",
    "mapper",
    "loader",
    "splitter",
    "balancer",
    "recorder",
    "analyser",
    "importer",
    "composer",
    "monitor",
    "allocator",
];

const GENERIC: [&str; 6] = [
    "the queue",
    "the cache",
    "the scheduler",
    "the exporter",
    "the validator",
    "the gateway",
];

/// (name, fact form, claim form, question form); `{c}` is the component.
const CONCEPTS: [(&str, &str, &str, &str); 20] = [
    ("retry policy", "{c} retries a failed job up to three times before giving up", "a failed job reached {c} and was attempted again, with a cap of three attempts in total", "how many attempts does {c} make before it stops trying after an error"),
    ("cache lifetime", "{c} keeps results in memory for ten minutes", "answers served by {c} stayed available locally for about ten minutes before refreshing", "how long does {c} hold onto its stored answers"),
    ("payload limit", "{c} rejects payloads larger than two megabytes", "an upload of three megabytes was turned away by {c}, which accepts two megabytes at most", "what is the biggest request body {c} will take"),
    ("call timeout", "{c} gives up on a downstream call after thirty seconds", "a slow dependency made {c} abandon the call once half a minute had passed", "when does {c} stop waiting for a slow dependency"),
    ("ordering guarantee", "{c} processes items strictly in the order they arrive", "replaying traffic confirmed that {c} handles entries first come, first served", "does {c} keep first in, first out sequencing"),
    ("write batching", "{c} groups writes into batches of one hundred records", "the write log shows {c} flushing records together, a hundred per group", "how many records does {c} commit together at once"),
    ("authentication", "{c} requires a signed token on every request", "an unauthenticated call to {c} was refused because no valid signature was attached", "does {c} let requests through without credentials"),
    ("failure logging", "{c} writes one structured log line for each failure", "after the outage the team found a single json entry per error emitted by {c}", "where can I see what went wrong inside {c}"),
    ("rate limit", "{c} allows at most fifty requests per minute per client", "a load test showed {c} answering with 429 after the fiftieth call within sixty seconds", "how many calls per minute can one caller make to {c}"),
    ("nightly backup", "{c} is backed up every night at two in the morning", "the restore drill used a snapshot of {c} taken in the small hours", "when are copies of {c} taken for disaster recovery"),
    ("encryption at rest", "{c} encrypts stored data with AES-256", "the audit confirmed that content kept by {c} is scrambled with a 256-bit cipher", "is the data held by {c} protected on disk"),
    ("autoscaling rule", "{c} adds instances when cpu stays above seventy percent", "during the sale the number of {c} instances grew once processor use passed seventy percent", "what makes {c} start more copies of itself"),
    ("data retention", "{c} keeps records for ninety days", "records older than three months were purged from {c} by the cleanup run", "how long is information kept by {c}"),
    ("alert escalation", "{c} pages the on-call engineer after five failures in a row", "the fifth consecutive error from {c} triggered a page to whoever was on call", "who gets notified when {c} keeps failing"),
    ("idempotency", "{c} ignores a request whose idempotency key it has already seen", "sending the same call twice to {c} produced only one effect thanks to the repeat key check", "is it safe to resend a request to {c}"),
    ("deduplication", "{c} drops duplicate messages that arrive within one minute", "identical messages repeated within sixty seconds were discarded by {c}", "what does {c} do with the same message sent twice"),
    ("health check", "{c} answers a health probe every ten seconds", "the orchestrator saw {c} reply to its liveness ping about every ten seconds", "how does the platform know {c} is alive"),
    ("connection pooling", "{c} reuses a pool of twenty database connections", "monitoring showed {c} never holding more than twenty open links to the database", "how many database connections does {c} keep open"),
    ("schema validation", "{c} validates every message against its published schema", "a malformed record was bounced by {c} because it did not match the declared format", "what happens when {c} receives a badly formed record"),
    ("graceful shutdown", "{c} finishes in-flight work before it shuts down", "during the deploy {c} completed running tasks first and only then stopped", "what does {c} do to running tasks when it is restarted"),
];

/// (claim prefix, question prefix)
const CIRCUMSTANCES: [(&str, &str); 6] = [
    (
        "During the March incident review",
        "what did the March incident review show about",
    ),
    (
        "In last quarter's load test",
        "what did last quarter's load test show about",
    ),
    (
        "After the database migration",
        "what did the database migration reveal about",
    ),
    (
        "In the security audit",
        "what did the security audit find about",
    ),
    (
        "During the holiday sale",
        "what happened during the holiday sale regarding",
    ),
    (
        "In the disaster recovery drill",
        "what did the disaster recovery drill show about",
    ),
];

const OFF_TOPIC: [&str; 20] = [
    "best recipe for sourdough bread",
    "how tall is the eiffel tower",
    "who won the football world cup in 2010",
    "how do I repot an orchid",
    "what is the capital of australia",
    "how many calories in a banana",
    "tips for learning to play the guitar",
    "when does the next solar eclipse happen",
    "how to knit a scarf",
    "what is the boiling point of water on a mountain",
    "recommended hiking trails near lake tahoe",
    "how do vaccines train the immune system",
    "what does a sommelier do",
    "history of the roman aqueducts",
    "how to remove a coffee stain from a carpet",
    "what is the speed of light",
    "how do bees make honey",
    "translate good morning into japanese",
    "how to train a puppy to sit",
    "why is the sky blue",
];

fn cap_first(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}
fn lc_first(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_lowercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------------------------
// the graph

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Dir {
    /// this node points at the peer (moving along the arrow)
    Out,
    /// the peer points at this node (moving against the arrow)
    In,
    Both,
}

#[derive(Clone, Debug)]
struct Edge {
    peer: usize,
    dir: Dir,
    label: &'static str,
}

struct Node {
    form: Form,
    title: String,
    desc: String,
    parents: Vec<usize>,
    topic: usize,
}

struct Graph {
    nodes: Vec<Node>,
    adj: Vec<Vec<Edge>>,
    topics: Vec<usize>,
    facts_of: Vec<Vec<usize>>,
}

impl Graph {
    fn edge(&mut self, from: usize, to: usize, label: &'static str, both: bool) {
        self.adj[from].push(Edge {
            peer: to,
            dir: if both { Dir::Both } else { Dir::Out },
            label,
        });
        self.adj[to].push(Edge {
            peer: from,
            dir: if both { Dir::Both } else { Dir::In },
            label,
        });
    }
}

struct Query {
    class: &'static str,
    text: String,
    rel: BTreeSet<usize>,
    /// what an agent that knew the structure would pass as `follow` and `depth`
    oracle: (Vec<&'static str>, usize),
}

const CLASSES: [&str; 8] = [
    "fact",
    "claim",
    "claimlike",
    "topic",
    "hint",
    "hint2",
    "needs",
    "related",
];

fn build_graph(rng: &mut Rng) -> (Graph, Vec<Query>) {
    let mut g = Graph {
        nodes: vec![],
        adj: vec![],
        topics: vec![],
        facts_of: vec![],
    };
    let push = |g: &mut Graph, n: Node| -> usize {
        g.nodes.push(n);
        g.adj.push(vec![]);
        g.nodes.len() - 1
    };
    for (i, (_, title, desc)) in TOPICS.iter().enumerate() {
        let ix = push(
            &mut g,
            Node {
                form: Form::Topic,
                title: (*title).into(),
                desc: (*desc).into(),
                parents: vec![],
                topic: i,
            },
        );
        g.topics.push(ix);
        g.facts_of.push(vec![]);
    }
    // generic facts are shared by the two topics of a pair (identical text, different topic)
    let mut pair_concepts: Vec<[usize; 6]> = vec![];
    for _ in 0..12 {
        let mut c = [0usize; 6];
        for slot in &mut c {
            *slot = rng.below(CONCEPTS.len());
        }
        pair_concepts.push(c);
    }
    // (fact ix, comp, concept, is_generic)
    let mut fact_meta: Vec<(usize, String, usize, bool)> = vec![];
    for t in 0..TOPICS.len() {
        let kw = TOPICS[t].0;
        let mut parts: Vec<usize> = (0..PARTS.len()).collect();
        rng.shuffle(&mut parts);
        for p in parts.iter().take(5) {
            let comp = format!("{kw} {}", PARTS[*p]);
            let mut cs: Vec<usize> = (0..CONCEPTS.len()).collect();
            rng.shuffle(&mut cs);
            for c in cs.iter().take(2) {
                let (name, fact, _, _) = CONCEPTS[*c];
                let tix = g.topics[t];
                let ix = push(
                    &mut g,
                    Node {
                        form: Form::Fact,
                        title: format!("{comp} {name}"),
                        desc: cap_first(&fact.replace("{c}", &comp)),
                        parents: vec![tix],
                        topic: t,
                    },
                );
                fact_meta.push((ix, comp.clone(), *c, false));
            }
        }
        for (gi, generic) in GENERIC.iter().enumerate() {
            let c = pair_concepts[t / 2][gi];
            let (name, fact, _, _) = CONCEPTS[c];
            let tix = g.topics[t];
            let ix = push(
                &mut g,
                Node {
                    form: Form::Fact,
                    title: format!("{} {name}", generic.trim_start_matches("the ")),
                    desc: cap_first(&fact.replace("{c}", generic)),
                    parents: vec![tix],
                    topic: t,
                },
            );
            fact_meta.push((ix, (*generic).to_string(), c, true));
        }
    }
    for (ix, ..) in &fact_meta {
        let t = g.nodes[*ix].topic;
        g.facts_of[t].push(*ix);
    }
    // claims
    let mut claim_meta: Vec<(usize, usize, usize)> = vec![]; // (claim ix, fact ix, circumstance)
    for (fix, comp, c, _) in &fact_meta {
        let n = 1 + rng.below(2);
        let mut circ: Vec<usize> = (0..CIRCUMSTANCES.len()).collect();
        rng.shuffle(&mut circ);
        for k in circ.iter().take(n) {
            let (name, _, claim, _) = CONCEPTS[*c];
            let desc = format!("{}, {}.", CIRCUMSTANCES[*k].0, claim.replace("{c}", comp));
            let topic = g.nodes[*fix].topic;
            let ix = push(
                &mut g,
                Node {
                    form: Form::Claim,
                    title: format!("{comp} {name} evidence"),
                    desc,
                    parents: vec![*fix],
                    topic,
                },
            );
            claim_meta.push((ix, *fix, *k));
        }
    }
    // edges: fact -> topic (about), claim -> fact (backs)
    for fix in g.facts_of.clone().into_iter().flatten() {
        let t = g.nodes[fix].topic;
        let to = g.topics[t];
        g.edge(fix, to, "about", false);
    }
    for (cix, fix, _) in &claim_meta {
        g.edge(*cix, *fix, "backs", false);
    }
    // fact -> fact (needs), within a topic, between specific components; some have a reverse dependant
    let mut needs: Vec<(usize, usize)> = vec![]; // (A, B): A needs B
    for t in 0..TOPICS.len() {
        let specific: Vec<usize> = fact_meta
            .iter()
            .filter(|(ix, _, _, is_generic)| !is_generic && g.nodes[*ix].topic == t)
            .map(|(ix, ..)| *ix)
            .collect();
        let comp_of = |ix: usize| fact_meta.iter().find(|m| m.0 == ix).unwrap().1.clone();
        let mut order = specific.clone();
        rng.shuffle(&mut order);
        for a in order.iter().take(3) {
            let mut pool: Vec<usize> = specific
                .iter()
                .copied()
                .filter(|x| comp_of(*x) != comp_of(*a))
                .collect();
            rng.shuffle(&mut pool);
            let b = pool[0];
            g.edge(*a, b, "needs", false);
            needs.push((*a, b));
            if rng.below(2) == 0 {
                let c = pool[1];
                g.edge(c, *a, "needs", false); // c needs a: a decoy for "what does a need"
            }
        }
    }
    // topic <-> topic (related), two ways
    for t in 0..TOPICS.len() {
        let u = (t + 5) % TOPICS.len();
        let (a, b) = (g.topics[t], g.topics[u]);
        g.edge(a, b, "related", true);
    }

    // queries
    let mut qs: Vec<Query> = vec![];
    let specific_facts: Vec<&(usize, String, usize, bool)> =
        fact_meta.iter().filter(|m| !m.3).collect();
    let generic_facts: Vec<&(usize, String, usize, bool)> =
        fact_meta.iter().filter(|m| m.3).collect();
    let mut sf: Vec<usize> = (0..specific_facts.len()).collect();
    rng.shuffle(&mut sf);
    for i in sf.iter().take(60) {
        let (fix, comp, c, _) = specific_facts[*i];
        qs.push(Query {
            class: "fact",
            text: CONCEPTS[*c].3.replace("{c}", comp),
            rel: [*fix].into(),
            oracle: (vec![], 1),
        });
    }
    // a specific claim: the question names the circumstance
    let specific_claims: Vec<&(usize, usize, usize)> = claim_meta
        .iter()
        .filter(|(_, f, _)| !fact_meta.iter().find(|m| m.0 == *f).unwrap().3)
        .collect();
    let mut sc: Vec<usize> = (0..specific_claims.len()).collect();
    rng.shuffle(&mut sc);
    for i in sc.iter().take(60) {
        let (cix, fix, k) = specific_claims[*i];
        let m = fact_meta.iter().find(|m| m.0 == *fix).unwrap();
        qs.push(Query {
            class: "claim",
            text: format!(
                "{} {}",
                CIRCUMSTANCES[*k].1,
                CONCEPTS[m.2].3.replace("{c}", &m.1)
            ),
            rel: [*cix].into(),
            oracle: (vec![], 1),
        });
    }
    // a claim-like statement, the answer is the fact it backs
    rng.shuffle(&mut sc);
    for i in sc.iter().take(60) {
        let (_, fix, _) = specific_claims[*i];
        let m = fact_meta.iter().find(|m| m.0 == *fix).unwrap();
        let statement = CONCEPTS[m.2].2.replace("{c}", &m.1);
        qs.push(Query {
            class: "claimlike",
            text: format!("is it true that {statement}"),
            rel: [*fix].into(),
            oracle: (vec!["backs"], 1),
        });
    }
    // everything about a topic
    #[allow(clippy::needless_range_loop)] // t indexes facts_of, topics and TOPICS alike
    for t in 0..TOPICS.len() {
        let rel: BTreeSet<usize> = g.facts_of[t].iter().copied().chain([g.topics[t]]).collect();
        qs.push(Query {
            class: "topic",
            text: format!("what do we know about {}", lc_first(TOPICS[t].1)),
            rel: rel.clone(),
            oracle: (vec!["about"], 1),
        });
        qs.push(Query {
            class: "topic",
            text: format!("tell me about {}", TOPICS[t].2.to_lowercase()),
            rel,
            oracle: (vec!["about"], 1),
        });
    }
    // the same behaviour in two topics: only the topic tells them apart
    let mut gf: Vec<usize> = (0..generic_facts.len()).collect();
    rng.shuffle(&mut gf);
    for i in gf.iter().take(60) {
        let (fix, comp, c, _) = generic_facts[*i];
        let t = g.nodes[*fix].topic;
        let place = format!("{comp} in the {}", TOPICS[t].1.to_lowercase());
        qs.push(Query {
            class: "hint",
            text: CONCEPTS[*c].3.replace("{c}", &place),
            rel: [*fix].into(),
            oracle: (vec!["about"], 1),
        });
    }
    for i in gf.iter().skip(60).take(30) {
        let (fix, comp, c, _) = generic_facts[*i];
        let t = g.nodes[*fix].topic;
        let words: Vec<&str> = TOPICS[t].2.split_whitespace().take(2).collect();
        let place = format!(
            "{comp} in the {} area",
            words.join(" ").replace(',', "").to_lowercase()
        );
        qs.push(Query {
            class: "hint2",
            text: CONCEPTS[*c].3.replace("{c}", &place),
            rel: [*fix].into(),
            oracle: (vec!["about"], 1),
        });
    }
    // structure-only: what does A need (the text of B is unrelated to the question)
    let mut nq: Vec<usize> = (0..needs.len()).collect();
    rng.shuffle(&mut nq);
    for i in nq.iter().take(40) {
        let (a, b) = needs[*i];
        qs.push(Query {
            class: "needs",
            text: format!("what does {} need first", g.nodes[a].title),
            rel: [b].into(),
            oracle: (vec!["needs"], 1),
        });
    }
    // related topics
    #[allow(clippy::needless_range_loop)] // t is also the number the partners are computed from
    for t in 0..TOPICS.len() {
        let partners = [
            (t + 5) % TOPICS.len(),
            (t + TOPICS.len() - 5) % TOPICS.len(),
        ];
        let rel: BTreeSet<usize> = partners
            .iter()
            .flat_map(|p| g.facts_of[*p].iter().copied().chain([g.topics[*p]]))
            .collect();
        qs.push(Query {
            class: "related",
            text: format!("what is related to {}", lc_first(TOPICS[t].1)),
            rel: rel.clone(),
            oracle: (vec!["related", "about"], 2),
        });
        qs.push(Query {
            class: "related",
            text: format!("which other areas connect to {}", lc_first(TOPICS[t].1)),
            rel,
            oracle: (vec!["related", "about"], 2),
        });
    }
    for q in OFF_TOPIC {
        qs.push(Query {
            class: "offtopic",
            text: q.to_string(),
            rel: BTreeSet::new(),
            oracle: (vec![], 1),
        });
    }
    (g, qs)
}

fn corpus_hash(g: &Graph, qs: &[Query]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |s: &str| {
        for b in s.bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x100_0000_01b3);
        }
    };
    for n in &g.nodes {
        feed(&n.title);
        feed(&n.desc);
    }
    for (i, e) in g.adj.iter().enumerate() {
        for x in e {
            feed(&format!("{i}>{}:{}:{:?}", x.peer, x.label, x.dir));
        }
    }
    for q in qs {
        feed(&q.text);
        feed(&format!("{:?}", q.rel));
    }
    h
}

// ---------------------------------------------------------------------------------------------
// variants: the text each node is indexed under

#[derive(Clone, Copy, PartialEq, Eq)]
enum Aug {
    None,
    /// the node's own outgoing and two-way edges: `label peer-title`
    Out,
    /// plus the incoming edges: `peer-title label it`
    All,
    /// as `All`, but the node's own and two-way edges are listed first, so the cap of eight
    /// mentions never drops them
    Ordered,
    /// as `Ordered` without the label words: only the peer titles are added
    OrderedNoLabel,
}

fn augmented(g: &Graph, ix: usize, aug: Aug) -> String {
    let n = &g.nodes[ix];
    if aug == Aug::None {
        return n.desc.clone();
    }
    let mut parts: Vec<String> = vec![];
    let mut edges: Vec<&Edge> = g.adj[ix].iter().collect();
    if matches!(aug, Aug::Ordered | Aug::OrderedNoLabel) {
        edges.sort_by_key(|e| e.dir == Dir::In); // stable: own and two-way edges first
    }
    for e in edges {
        match (e.dir, aug) {
            (Dir::Out | Dir::Both, Aug::OrderedNoLabel) | (Dir::In, Aug::OrderedNoLabel) => {
                parts.push(g.nodes[e.peer].title.clone())
            }
            (Dir::Out | Dir::Both, _) => {
                parts.push(format!("{} {}", e.label, g.nodes[e.peer].title))
            }
            (Dir::In, Aug::All | Aug::Ordered) => {
                parts.push(format!("{} {} it", g.nodes[e.peer].title, e.label))
            }
            _ => {}
        }
    }
    parts.truncate(8);
    if parts.is_empty() {
        n.desc.clone()
    } else {
        format!("{} {}", n.desc, parts.join(". "))
    }
}

struct Variant {
    name: &'static str,
    store: Store,
    root: PathBuf,
    ids: Vec<u64>,
    ix_of: BTreeMap<u64, usize>,
    docs: Vec<(u64, QuantizedVec)>,
    text_bytes: usize,
}

fn embed_doc(model: &GemmaEmbedder, t: &str, d: &str) -> QuantizedVec {
    let v = model.embed_tagged(&document_text(t, d), false).unwrap().1;
    QuantizedVec::from_f32(&apply_mrl(v, Some(256)).unwrap())
}
fn embed_query(model: &GemmaEmbedder, q: &str) -> QuantizedVec {
    let v = model.embed_tagged(q, true).unwrap().1;
    QuantizedVec::from_f32(&apply_mrl(v, Some(256)).unwrap())
}

fn build_variant(name: &'static str, g: &Graph, aug: Aug, model: &GemmaEmbedder) -> Variant {
    let root = std::env::temp_dir().join(format!("memb-edge-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let store = Store::open(&root).unwrap();
    let (mut ids, mut ix_of, mut docs, mut text_bytes) = (vec![], BTreeMap::new(), vec![], 0usize);
    for (ix, n) in g.nodes.iter().enumerate() {
        let desc = augmented(g, ix, aug);
        let parents: Vec<u64> = n.parents.iter().map(|p| ids[*p]).collect();
        let id = store
            .remember(Draft {
                title: n.title.clone(),
                desc: desc.clone(),
                form: n.form,
                edges: edges_to(&parents),
                properties: BTreeMap::new(),
            })
            .unwrap()
            .id;
        ids.push(id);
        ix_of.insert(id, ix);
        text_bytes += n.title.len() + desc.len();
        // every node is embedded (the T062 decision), topics included
        docs.push((id, embed_doc(model, &n.title, &desc)));
    }
    Variant {
        name,
        store,
        root,
        ids,
        ix_of,
        docs,
        text_bytes,
    }
}

// ---------------------------------------------------------------------------------------------
// ranking layers

/// The shipped scoring: top-10 lexical and top-10 vector hits fused by `fuse_scores`.
fn base_scores(v: &Variant, text: &str, qv: &QuantizedVec) -> BTreeMap<u64, f64> {
    let lexical: Vec<(u64, f64)> = v
        .store
        .search_lexical_scored(text, 10)
        .unwrap()
        .into_iter()
        .map(|(id, s)| (v.ix_of[&id] as u64, s))
        .collect();
    let mut vs: Vec<(f32, usize)> = v
        .docs
        .iter()
        .map(|(id, nv)| (qv.cosine(nv), v.ix_of[id]))
        .filter(|(s, _)| *s > FLOOR)
        .collect();
    vs.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    vs.truncate(10);
    let vectors: Vec<(u64, f32)> = vs.into_iter().map(|(s, ix)| (ix as u64, s)).collect();
    fuse_scores(&lexical, &vectors, FLOOR, &FusionParams::default())
}

#[derive(Clone, Debug)]
struct Prop {
    w_out: f64,
    w_in: f64,
    w_both: f64,
    depth: usize,
    decay: f64,
    /// a node that is not a candidate may enter through an edge
    adds: bool,
    /// the five best candidates stay as they are; edges only compete for the slots after them
    fill: bool,
    /// with `fill`: candidates are boosted by their neighbours too
    boost: bool,
    follow: Option<Vec<&'static str>>,
}

impl Prop {
    fn undirected(w: f64, adds: bool) -> Prop {
        Prop {
            w_out: w,
            w_in: w,
            w_both: w,
            depth: 1,
            decay: 0.5,
            adds,
            fill: false,
            boost: false,
            follow: None,
        }
    }
}

fn ranked(base: &BTreeMap<u64, f64>, g: &Graph, p: Option<&Prop>) -> Vec<usize> {
    let mut total: BTreeMap<usize, f64> = base.iter().map(|(k, v)| (*k as usize, *v)).collect();
    let cand: BTreeSet<usize> = total.keys().copied().collect();
    let mut extra: BTreeMap<usize, f64> = BTreeMap::new();
    if let Some(p) = p {
        let mut frontier = total.clone();
        for hop in 1..=p.depth {
            let mut next: BTreeMap<usize, f64> = BTreeMap::new();
            for (n, s) in &frontier {
                for e in &g.adj[*n] {
                    if p.follow.as_ref().is_some_and(|f| !f.contains(&e.label)) {
                        continue;
                    }
                    let w = match e.dir {
                        Dir::Out => p.w_out,
                        Dir::In => p.w_in,
                        Dir::Both => p.w_both,
                    };
                    if w > 0.0 {
                        *next.entry(e.peer).or_default() +=
                            w * s * if hop > 1 { p.decay } else { 1.0 };
                    }
                }
            }
            for (m, v) in &next {
                if cand.contains(m) {
                    if !p.fill || p.boost {
                        *total.entry(*m).or_default() += v;
                    }
                } else if p.fill {
                    *extra.entry(*m).or_default() += v;
                } else if p.adds {
                    *total.entry(*m).or_default() += v;
                }
            }
            frontier = next;
        }
    }
    let sort = |m: BTreeMap<usize, f64>| -> Vec<(usize, f64)> {
        let mut v: Vec<(usize, f64)> = m.into_iter().collect();
        v.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        v
    };
    let cands = sort(total);
    if p.is_some_and(|p| p.fill) {
        let mut out: Vec<usize> = cands.iter().take(SEED_K).map(|(i, _)| *i).collect();
        let mut rest: BTreeMap<usize, f64> =
            cands.iter().skip(SEED_K).map(|(i, s)| (*i, *s)).collect();
        for (i, s) in extra {
            *rest.entry(i).or_default() += s;
        }
        out.extend(sort(rest).into_iter().map(|(i, _)| i));
        out.truncate(10);
        out
    } else {
        cands.into_iter().take(10).map(|(i, _)| i).collect()
    }
}

/// What search returns today: the five best, then the parent facts of claims and the first
/// claims of facts until eight are listed (`expand_one_hop`).
fn production_shape(list: &[usize], g: &Graph) -> Vec<usize> {
    let mut out: Vec<usize> = list.iter().copied().take(SEED_K).collect();
    let seeds = out.clone();
    for s in seeds {
        match g.nodes[s].form {
            Form::Claim => {
                for p in &g.nodes[s].parents {
                    if out.len() < PROD_MAX && !out.contains(p) {
                        out.push(*p);
                    }
                }
            }
            Form::Lesson => {}
            Form::Fact => {
                let kids: Vec<usize> = g.adj[s]
                    .iter()
                    .filter(|e| e.label == "backs" && e.dir == Dir::In)
                    .map(|e| e.peer)
                    .take(CLAIMS_PER_FACT)
                    .collect();
                for k in kids {
                    if out.len() < PROD_MAX && !out.contains(&k) {
                        out.push(k);
                    }
                }
            }
            Form::Topic | Form::Custom(_) => {}
        }
    }
    out.truncate(PROD_MAX);
    out
}

/// `list` listed in rank order; recall@5, recall@10, MRR@10, nDCG@10 and the share of the answer
/// found in the production-shaped list.
fn metrics(list: &[usize], prod: &[usize], rel: &BTreeSet<usize>) -> [f64; 6] {
    let hits = |k: usize| list.iter().take(k).filter(|i| rel.contains(i)).count() as f64;
    let r5 = hits(5) / rel.len().min(5) as f64;
    let r10 = hits(10) / rel.len().min(10) as f64;
    let mrr = list
        .iter()
        .take(10)
        .position(|i| rel.contains(i))
        .map_or(0.0, |p| 1.0 / (p as f64 + 1.0));
    let dcg: f64 = list
        .iter()
        .take(10)
        .enumerate()
        .filter(|(_, i)| rel.contains(i))
        .map(|(p, _)| 1.0 / (p as f64 + 2.0).log2())
        .sum();
    let idcg: f64 = (0..rel.len().min(10))
        .map(|p| 1.0 / (p as f64 + 2.0).log2())
        .sum();
    let r8 = hits(PROD_MAX) / rel.len().min(PROD_MAX) as f64;
    let p8 =
        prod.iter().filter(|i| rel.contains(i)).count() as f64 / rel.len().min(PROD_MAX) as f64;
    [r5, r10, mrr, dcg / idcg, r8, p8]
}

struct Prepared {
    base: Vec<BTreeMap<u64, f64>>,
}

fn prepare(v: &Variant, qs: &[Query], qvs: &[QuantizedVec]) -> Prepared {
    Prepared {
        base: qs
            .iter()
            .zip(qvs)
            .map(|(q, qv)| base_scores(v, &q.text, qv))
            .collect(),
    }
}

type Row = BTreeMap<&'static str, [f64; 6]>; // class -> mean metrics

/// `prop_for` may depend on the query (the oracle follow list).
fn evaluate(
    g: &Graph,
    qs: &[Query],
    prep: &Prepared,
    prop_for: &dyn Fn(&Query) -> Option<Prop>,
) -> (Row, f64) {
    let mut acc: BTreeMap<&'static str, ([f64; 6], f64)> = BTreeMap::new();
    let mut off_results: (f64, f64) = (0.0, 0.0);
    for (q, base) in qs.iter().zip(&prep.base) {
        let p = prop_for(q);
        let list = ranked(base, g, p.as_ref());
        let prod = production_shape(&list, g);
        if q.class == "offtopic" {
            off_results.0 += prod.len() as f64;
            off_results.1 += 1.0;
            continue;
        }
        let m = metrics(&list, &prod, &q.rel);
        let e = acc.entry(q.class).or_default();
        for (slot, v) in e.0.iter_mut().zip(m.iter()) {
            *slot += *v;
        }
        e.1 += 1.0;
    }
    let row = acc
        .into_iter()
        .map(|(c, (s, n))| {
            (
                c,
                [s[0] / n, s[1] / n, s[2] / n, s[3] / n, s[4] / n, s[5] / n],
            )
        })
        .collect();
    (row, off_results.0 / off_results.1.max(1.0))
}

fn macro_mean(row: &Row, k: usize) -> f64 {
    CLASSES.iter().map(|c| row[c][k]).sum::<f64>() / CLASSES.len() as f64
}

/// The bench's baseline ranker must equal the shipped search on every query, or the layers are
/// measured against something that is not the product.
fn assert_baseline_matches_shipped(
    g: &Graph,
    qs: &[Query],
    qvs: &[QuantizedVec],
    v0: &Variant,
) -> usize {
    let mut same = 0;
    for (q, qv) in qs.iter().zip(qvs) {
        let real: Vec<usize> = hybrid_search_with(
            &v0.store,
            &q.text,
            Some(qv),
            &v0.docs,
            10,
            FLOOR,
            &FusionParams::default(),
        )
        .unwrap()
        .into_iter()
        .map(|n| v0.ix_of[&n.id])
        .collect();
        let mine = ranked(&base_scores(v0, &q.text, qv), g, None);
        assert!(
            real.iter().take(mine.len()).eq(mine.iter()),
            "baseline differs from the shipped search on {:?}: {real:?} against {mine:?}",
            q.text
        );
        same += 1;
    }
    same
}

// ---------------------------------------------------------------------------------------------

#[test]
#[ignore = "needs MEMB_BENCH_GEMMA_DIR with an installed model"]
fn edge_aware_search_spike() {
    let started = Instant::now();
    let mut report = String::new();
    macro_rules! line {
        ($($arg:tt)*) => {{ let l = format!($($arg)*); println!("{l}"); let _ = writeln!(report, "{l}"); }};
    }
    let seed: u64 = std::env::var("MEMB_BENCH_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0x7066_0001);
    let (g, qs) = build_graph(&mut Rng(seed));
    let (g2, qs2) = build_graph(&mut Rng(seed));
    let (hash, hash2) = (corpus_hash(&g, &qs), corpus_hash(&g2, &qs2));
    assert_eq!(hash, hash2, "the generator is deterministic");
    let count = |f: Form| g.nodes.iter().filter(|n| n.form == f).count();
    let edges: usize = g.adj.iter().map(Vec::len).sum::<usize>() / 2;
    let mut per_class: BTreeMap<&str, usize> = BTreeMap::new();
    for q in &qs {
        *per_class.entry(q.class).or_default() += 1;
    }
    line!("# Edge-aware search spike (T066): measurements\n");
    line!("Corpus hash {hash:016x} (seed {seed:#x}). {} topics, {} facts, {} claims, {edges} edges ({} `about`, {} `backs`, {} `needs`, {} `related`).", count(Form::Topic), count(Form::Fact), count(Form::Claim),
        g.adj.iter().flatten().filter(|e| e.label == "about" && e.dir == Dir::Out).count(),
        g.adj.iter().flatten().filter(|e| e.label == "backs" && e.dir == Dir::Out).count(),
        g.adj.iter().flatten().filter(|e| e.label == "needs" && e.dir == Dir::Out).count(),
        g.adj.iter().flatten().filter(|e| e.label == "related").count() / 2);
    line!(
        "Queries: {}.",
        per_class
            .iter()
            .map(|(c, n)| format!("{c} {n}"))
            .collect::<Vec<_>>()
            .join(", ")
    );

    let model = GemmaEmbedder::new(PathBuf::from(
        std::env::var_os("MEMB_BENCH_GEMMA_DIR").expect("MEMB_BENCH_GEMMA_DIR"),
    ));
    let t0 = Instant::now();
    let qvs: Vec<QuantizedVec> = qs.iter().map(|q| embed_query(&model, &q.text)).collect();
    let v0 = build_variant("plain", &g, Aug::None, &model);
    println!("embedded the plain variant in {:?}", t0.elapsed());
    let v1 = build_variant("out", &g, Aug::Out, &model);
    let v2 = build_variant("all", &g, Aug::All, &model);
    let v3 = build_variant("ordered", &g, Aug::Ordered, &model);
    println!("three variants built in {:?}", t0.elapsed());

    let same = assert_baseline_matches_shipped(&g, &qs, &qvs, &v0);
    line!("\nBaseline check (asserted): the layered ranker with no layer matches the ranked seeds of `hybrid_search_with` (compared over the length of the ranker's list; the shipped call may append expansion after fewer than ten seeds) on {same} of {} queries.", qs.len());

    let (p0, p1, p2, p3) = (
        prepare(&v0, &qs, &qvs),
        prepare(&v1, &qs, &qvs),
        prepare(&v2, &qs, &qvs),
        prepare(&v3, &qs, &qvs),
    );

    let header = |title: &str| {
        format!("\n### {title}\n\n| class (n) | r@5 | r@10 | MRR | nDCG@10 | r@8 of the list | answer in today's 8 |\n|---|---|---|---|---|---|---|")
    };
    let table = |row: &Row, off: f64, base: Option<&Row>| -> String {
        let mut s = String::new();
        for c in CLASSES {
            let r = row[c];
            let d = |k: usize| base.map_or(String::new(), |b| format!(" ({:+.2})", r[k] - b[c][k]));
            let _ = writeln!(
                s,
                "| {c} ({}) | {:.2}{} | {:.2}{} | {:.2}{} | {:.2}{} | {:.2}{} | {:.2}{} |",
                per_class[c],
                r[0],
                d(0),
                r[1],
                d(1),
                r[2],
                d(2),
                r[3],
                d(3),
                r[4],
                d(4),
                r[5],
                d(5)
            );
        }
        let m = |k: usize| macro_mean(row, k);
        let dm = |k: usize| {
            base.map_or(String::new(), |b| {
                format!(" ({:+.2})", m(k) - macro_mean(b, k))
            })
        };
        let _ = writeln!(
            s,
            "| **macro mean** | {:.2}{} | {:.2}{} | {:.2}{} | {:.2}{} | {:.2}{} | {:.2}{} |",
            m(0),
            dm(0),
            m(1),
            dm(1),
            m(2),
            dm(2),
            m(3),
            dm(3),
            m(4),
            dm(4),
            m(5),
            dm(5)
        );
        let _ = writeln!(
            s,
            "\nOff-topic questions (20): {off:.1} nodes listed on average in today's shape."
        );
        s
    };

    // ---- M0 baseline
    let (base_row, base_off) = evaluate(&g, &qs, &p0, &|_| None);
    line!("\n## M0 Baseline: shipped hybrid scoring, no edges\n");
    line!("Top-10 lexical and vector hits fused by `fuse_scores` (vector weight 1, lexical 0.6, lexical gate 0.5, floor 0.60), every node embedded; the list is the 10 best by score. `r@8 of the list` is the first eight of the ranked list; `answer in today's 8` is today's shape (five seeds, then `expand_one_hop` adds the parent facts of claims and the first claims of facts up to eight), computed from the same ranked list.{}", header("M0 baseline"));
    line!("{}", table(&base_row, base_off, None));

    // ---- M1 propagation
    line!("\n## M1 Neighbour score propagation (boost candidates, one hop)\n");
    let cfgs: Vec<(&str, Prop)> = vec![
        (
            "M1a undirected 0.3, candidates only",
            Prop::undirected(0.3, false),
        ),
        (
            "M1b undirected 0.3, edges may add nodes",
            Prop::undirected(0.3, true),
        ),
        (
            "M1c along the arrow only (out 0.3, two-way 0.3)",
            Prop {
                w_out: 0.3,
                w_in: 0.0,
                w_both: 0.3,
                ..Prop::undirected(0.0, true)
            },
        ),
        (
            "M1d against the arrow only (in 0.3, two-way 0.3)",
            Prop {
                w_out: 0.0,
                w_in: 0.3,
                w_both: 0.3,
                ..Prop::undirected(0.0, true)
            },
        ),
        (
            "M1e along 0.3 / against 0.1 / two-way 0.3",
            Prop {
                w_out: 0.3,
                w_in: 0.1,
                w_both: 0.3,
                ..Prop::undirected(0.0, true)
            },
        ),
        (
            "M1f along 0.3, two hops (decay 0.5)",
            Prop {
                w_out: 0.3,
                w_in: 0.0,
                w_both: 0.3,
                depth: 2,
                decay: 0.5,
                ..Prop::undirected(0.0, true)
            },
        ),
        (
            "M1g undirected 0.3, two hops (decay 0.5)",
            Prop {
                depth: 2,
                decay: 0.5,
                ..Prop::undirected(0.3, true)
            },
        ),
    ];
    for (name, p) in &cfgs {
        let (row, off) = evaluate(&g, &qs, &p0, &|_| Some(p.clone()));
        line!("{}", header(name));
        line!("{}", table(&row, off, Some(&base_row)));
    }

    // ---- M1 sensitivity
    line!("\n### M1 weight sensitivity: macro-mean MRR (class min / max change against the baseline), edges may add nodes, one hop\n");
    line!("| along w | against w | two-way w | macro MRR | worst class change | best class change | macro r@5 |");
    line!("|---|---|---|---|---|---|---|");
    for w_out in [0.0, 0.1, 0.3, 0.5, 1.0] {
        for w_in in [0.0, 0.1, 0.3, 0.5] {
            let p = Prop {
                w_out,
                w_in,
                w_both: 0.3,
                ..Prop::undirected(0.0, true)
            };
            let (row, _) = evaluate(&g, &qs, &p0, &|_| Some(p.clone()));
            let deltas: Vec<f64> = CLASSES.iter().map(|c| row[c][2] - base_row[c][2]).collect();
            let worst = deltas.iter().cloned().fold(f64::MAX, f64::min);
            let best = deltas.iter().cloned().fold(f64::MIN, f64::max);
            line!(
                "| {w_out} | {w_in} | 0.3 | {:.3} | {worst:+.2} | {best:+.2} | {:.3} |",
                macro_mean(&row, 2),
                macro_mean(&row, 0)
            );
        }
    }

    // ---- M2 context expansion (fill)
    line!("\n## M2 Scored context expansion: the five best stay, edges only compete for the remaining slots\n");
    for (name, p) in [
        (
            "M2a all edges, undirected 0.5",
            Prop {
                fill: true,
                ..Prop::undirected(0.5, true)
            },
        ),
        (
            "M2b along the arrow only (0.5)",
            Prop {
                fill: true,
                w_in: 0.0,
                ..Prop::undirected(0.5, true)
            },
        ),
        (
            "M2c against the arrow only (0.5)",
            Prop {
                fill: true,
                w_out: 0.0,
                ..Prop::undirected(0.5, true)
            },
        ),
    ] {
        let (row, off) = evaluate(&g, &qs, &p0, &|_| Some(p.clone()));
        line!("{}", header(name));
        line!("{}", table(&row, off, Some(&base_row)));
    }

    // ---- M3 label and peer-title indexing
    line!("\n## M3 Edge label and peer title added to the node's indexed text\n");
    let bytes = |v: &Variant| v.text_bytes;
    line!("Text indexed: plain {} bytes; out and two-way edges {} bytes ({:+.1}%); all edges {} bytes ({:+.1}%); all edges, own first {} bytes ({:+.1}%). Every node is re-embedded when it changes, and a node's text now also changes when a peer's title changes.", bytes(&v0), bytes(&v1), 100.0 * (bytes(&v1) as f64 / bytes(&v0) as f64 - 1.0), bytes(&v2), 100.0 * (bytes(&v2) as f64 / bytes(&v0) as f64 - 1.0), bytes(&v3), 100.0 * (bytes(&v3) as f64 / bytes(&v0) as f64 - 1.0));
    let avg_deg = g.adj.iter().map(Vec::len).sum::<usize>() as f64 / g.nodes.len() as f64;
    line!("Average degree {avg_deg:.2}; a title edit re-embeds the node and, with M3, its {avg_deg:.1} neighbours on average (topics: up to all their facts, capped at 8 mentions each).");
    for (name, prep) in [
        ("M3a own outgoing and two-way edges", &p1),
        (
            "M3b all edges, both ends (incoming edges listed in edge order)",
            &p2,
        ),
        ("M3d all edges, both ends, own and two-way edges first", &p3),
    ] {
        let (row, off) = evaluate(&g, &qs, prep, &|_| None);
        line!("{}", header(name));
        line!("{}", table(&row, off, Some(&base_row)));
    }
    let along = Prop {
        w_out: 0.3,
        w_in: 0.0,
        w_both: 0.3,
        ..Prop::undirected(0.0, true)
    };
    let (row, off) = evaluate(&g, &qs, &p1, &|_| Some(along.clone()));
    line!(
        "{}",
        header("M3c own-edge text plus M1c (along the arrow 0.3)")
    );
    line!("{}", table(&row, off, Some(&base_row)));
    let (row, off) = evaluate(&g, &qs, &p3, &|_| Some(along.clone()));
    line!(
        "{}",
        header("M3e both-end text (own edges first) plus M1c (along the arrow 0.3)")
    );
    line!("{}", table(&row, off, Some(&base_row)));

    // ---- M6 combined layers on the plain text
    line!("\n## M6 Boost and fill together: candidates are boosted by neighbours, nodes reached only through an edge fill the slots after the five best\n");
    let mk = |w_out: f64, w_in: f64, depth: usize| Prop {
        w_out,
        w_in,
        w_both: w_out,
        depth,
        decay: 0.5,
        adds: true,
        fill: true,
        boost: true,
        follow: None,
    };
    for (name, p) in [
        ("M6a along the arrow (0.4), one hop", mk(0.4, 0.0, 1)),
        ("M6b along 0.4 / against 0.1, one hop", mk(0.4, 0.1, 1)),
        ("M6c undirected 0.4, one hop", mk(0.4, 0.4, 1)),
        ("M6d against the arrow only (0.4), one hop", mk(0.0, 0.4, 1)),
        (
            "M6e along the arrow (0.4), two hops (decay 0.5)",
            mk(0.4, 0.0, 2),
        ),
    ] {
        let (row, off) = evaluate(&g, &qs, &p0, &|_| Some(p.clone()));
        line!("{}", header(name));
        line!("{}", table(&row, off, Some(&base_row)));
    }
    let m6 = mk(0.4, 0.0, 1);
    let (row, off) = evaluate(&g, &qs, &p3, &|_| Some(m6.clone()));
    line!("{}", header("M6f both-end text (own edges first) plus M6a"));
    line!("{}", table(&row, off, Some(&base_row)));

    // ---- M5 follow and depth with the structure known
    line!("\n## M5 `follow` labels and `depth` given by the caller (oracle: the right labels for each class)\n");
    let oracle = |q: &Query| {
        (!q.oracle.0.is_empty()).then(|| Prop {
            w_out: 0.3,
            w_in: 0.3,
            w_both: 0.3,
            depth: q.oracle.1,
            decay: 0.7,
            adds: true,
            fill: false,
            boost: false,
            follow: Some(q.oracle.0.clone()),
        })
    };
    let (row, off) = evaluate(&g, &qs, &p0, &oracle);
    line!("{}", header("M5a boost along and against the named labels (queries with no useful label get no layer)"));
    line!("{}", table(&row, off, Some(&base_row)));
    let oracle_fill = |q: &Query| {
        (!q.oracle.0.is_empty()).then(|| Prop {
            w_out: 0.5,
            w_in: 0.5,
            w_both: 0.5,
            depth: q.oracle.1,
            decay: 0.7,
            adds: true,
            fill: true,
            boost: false,
            follow: Some(q.oracle.0.clone()),
        })
    };
    let (row, off) = evaluate(&g, &qs, &p0, &oracle_fill);
    line!(
        "{}",
        header("M5b fill the slots after the five best from the named labels")
    );
    line!("{}", table(&row, off, Some(&base_row)));

    // ---- M4 grouping: each hit returned with its edges
    line!("\n## M4 Grouping: each of the five best returned with its edges (label, direction, peer id and title)\n");
    line!("The peers are listed inside the hit, not as extra hits. Coverage = share of the answer present in the five hits or their listed peers (up to four peers per hit), against r@10 of the plain list, which spends ten slots.\n");
    line!("| class (n) | r@10 plain | coverage, five hits + peers | listed entries (hits + peers) | peers only that were relevant |");
    line!("|---|---|---|---|---|");
    for c in CLASSES {
        let (mut plain, mut cover, mut size, mut peer_gain, mut n) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for (q, base) in qs.iter().zip(&p0.base).filter(|(q, _)| q.class == c) {
            let list = ranked(base, &g, None);
            let top: Vec<usize> = list.iter().copied().take(5).collect();
            let mut shown: BTreeSet<usize> = top.iter().copied().collect();
            let mut peers_listed = 0usize;
            for h in &top {
                for e in g.adj[*h].iter().take(4) {
                    peers_listed += 1;
                    shown.insert(e.peer);
                }
            }
            let denom = q.rel.len().min(10) as f64;
            plain += list.iter().take(10).filter(|i| q.rel.contains(i)).count() as f64 / denom;
            let found = shown.iter().filter(|i| q.rel.contains(i)).count() as f64;
            cover += (found / denom).min(1.0);
            size += (top.len() + peers_listed) as f64;
            let top_hits = top.iter().filter(|i| q.rel.contains(i)).count() as f64;
            peer_gain += ((found - top_hits) / denom).max(0.0);
            n += 1.0;
        }
        line!(
            "| {c} ({}) | {:.2} | {:.2} | {:.1} | {:.2} |",
            per_class[c],
            plain / n,
            cover / n,
            size / n,
            peer_gain / n
        );
    }

    // ---- latency
    line!("\n## Cost\n");
    let reps = 3;
    let t = Instant::now();
    for _ in 0..reps {
        for (q, qv) in qs.iter().zip(&qvs) {
            let _ = base_scores(&v0, &q.text, qv);
        }
    }
    let base_ms = t.elapsed().as_secs_f64() * 1000.0 / (reps * qs.len()) as f64;
    let t = Instant::now();
    for _ in 0..200 {
        for (q, b) in qs.iter().zip(&p0.base) {
            let _ = ranked(b, &g, Some(&along));
            let _ = q;
        }
    }
    let layer_ms = t.elapsed().as_secs_f64() * 1000.0 / (200 * qs.len()) as f64;
    let t = Instant::now();
    let mut calls = 0;
    for b in &p0.base {
        let ids: Vec<u64> = b.keys().map(|ix| v0.ids[*ix as usize]).collect();
        let _ = v0.store.graph_neighbors(&ids);
        calls += 1;
    }
    let store_ms = t.elapsed().as_secs_f64() * 1000.0 / f64::from(calls);
    line!("Per query on {} nodes: lexical + vector scan + fusion {base_ms:.2} ms (the lexical scorer reads every node); the edge layer itself {layer_ms:.4} ms on an in-memory adjacency; `Store::graph_neighbors` for the candidates of one query (point reads through the adjacency table, one hop, parents and claims only) {store_ms:.2} ms. A store-backed labelled adjacency would cost about the latter per hop.", g.nodes.len());
    line!("Vector index: {} vectors in every variant (every node embedded); M3 changes the text of {} of them.", v0.docs.len(), g.adj.iter().filter(|e| !e.is_empty()).count());
    line!("\nTotal run time {:?}.", started.elapsed());

    for v in [&v0, &v1, &v2, &v3] {
        let _ = std::fs::remove_dir_all(&v.root);
        let _ = v.name;
    }
    if let Some(out) = std::env::var_os("MEMB_BENCH_OUT") {
        std::fs::write(out, report).unwrap();
    }
}

/// Does the label word add anything beyond the peer title? Plain text, both-end text with labels
/// (own edges first) and the same text without the labels.
#[test]
#[ignore = "needs MEMB_BENCH_GEMMA_DIR with an installed model"]
fn label_ablation() {
    let mut report = String::new();
    macro_rules! line {
        ($($arg:tt)*) => {{ let l = format!($($arg)*); println!("{l}"); let _ = writeln!(report, "{l}"); }};
    }
    let seed: u64 = std::env::var("MEMB_BENCH_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0x7066_0001);
    let (g, qs) = build_graph(&mut Rng(seed));
    let model = GemmaEmbedder::new(PathBuf::from(
        std::env::var_os("MEMB_BENCH_GEMMA_DIR").expect("MEMB_BENCH_GEMMA_DIR"),
    ));
    let qvs: Vec<QuantizedVec> = qs.iter().map(|q| embed_query(&model, &q.text)).collect();
    let v0 = build_variant("abl-plain", &g, Aug::None, &model);
    let v3 = build_variant("abl-label", &g, Aug::Ordered, &model);
    let v4 = build_variant("abl-nolabel", &g, Aug::OrderedNoLabel, &model);
    let mut per_class: BTreeMap<&str, usize> = BTreeMap::new();
    for q in &qs {
        *per_class.entry(q.class).or_default() += 1;
    }
    let rows: Vec<(&str, Row)> = [
        ("plain text", &v0),
        ("peer titles with labels", &v3),
        ("peer titles without labels", &v4),
    ]
    .into_iter()
    .map(|(name, v)| {
        let prep = prepare(v, &qs, &qvs);
        (name, evaluate(&g, &qs, &prep, &|_| None).0)
    })
    .collect();
    line!(
        "# Label ablation (seed {seed:#x})
"
    );
    line!("| class (n) | plain MRR / r@10 | with labels MRR / r@10 | without labels MRR / r@10 |");
    line!("|---|---|---|---|");
    for c in CLASSES {
        line!(
            "| {c} ({}) | {:.2} / {:.2} | {:.2} / {:.2} | {:.2} / {:.2} |",
            per_class[c],
            rows[0].1[c][2],
            rows[0].1[c][1],
            rows[1].1[c][2],
            rows[1].1[c][1],
            rows[2].1[c][2],
            rows[2].1[c][1]
        );
    }
    line!(
        "| **macro mean** | {:.3} / {:.3} | {:.3} / {:.3} | {:.3} / {:.3} |",
        macro_mean(&rows[0].1, 2),
        macro_mean(&rows[0].1, 1),
        macro_mean(&rows[1].1, 2),
        macro_mean(&rows[1].1, 1),
        macro_mean(&rows[2].1, 2),
        macro_mean(&rows[2].1, 1)
    );
    for v in [&v0, &v3, &v4] {
        let _ = std::fs::remove_dir_all(&v.root);
    }
    if let Some(out) = std::env::var_os("MEMB_BENCH_OUT") {
        std::fs::write(out, report).unwrap();
    }
}

/// Scored edge fill measured together with today's `expand_one_hop` rules (parents of claims, first
/// claims of facts), in the same eight slots: five seeds, then eight in all.
#[test]
#[ignore = "needs MEMB_BENCH_GEMMA_DIR with an installed model"]
fn fill_with_expand() {
    let started = Instant::now();
    let mut report = String::new();
    macro_rules! line {
        ($($arg:tt)*) => {{ let l = format!($($arg)*); println!("{l}"); let _ = writeln!(report, "{l}"); }};
    }
    let seed: u64 = std::env::var("MEMB_BENCH_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0x7066_0001);
    let (g, qs) = build_graph(&mut Rng(seed));
    let model = GemmaEmbedder::new(PathBuf::from(
        std::env::var_os("MEMB_BENCH_GEMMA_DIR").expect("MEMB_BENCH_GEMMA_DIR"),
    ));
    let qvs: Vec<QuantizedVec> = qs.iter().map(|q| embed_query(&model, &q.text)).collect();
    let v0 = build_variant("fill-expand", &g, Aug::None, &model);
    let same = assert_baseline_matches_shipped(&g, &qs, &qvs, &v0);
    let p0 = prepare(&v0, &qs, &qvs);
    let mut per_class: BTreeMap<&str, usize> = BTreeMap::new();
    for q in &qs {
        *per_class.entry(q.class).or_default() += 1;
    }
    line!("# Fill together with today's expansion (seed {seed:#x})\n");
    line!("Baseline check (asserted): the ranker with no layer matches the shipped search on {same} of {} queries. Every list below is at most eight nodes, five seeds first.\n", qs.len());

    let fill = Prop {
        fill: true,
        ..Prop::undirected(0.5, true)
    };
    let boost = Prop {
        w_out: 0.3,
        w_in: 0.0,
        w_both: 0.3,
        ..Prop::undirected(0.0, true)
    };
    let compose = |parts: &[Vec<usize>]| -> Vec<usize> {
        let mut out: Vec<usize> = vec![];
        for part in parts {
            for i in part {
                if out.len() < PROD_MAX && !out.contains(i) {
                    out.push(*i);
                }
            }
        }
        out
    };
    let lists = |b: &BTreeMap<u64, f64>| -> Vec<(&'static str, Vec<usize>)> {
        let plain = ranked(b, &g, None);
        let seeds: Vec<usize> = plain.iter().copied().take(SEED_K).collect();
        let today = production_shape(&plain, &g);
        let expansion: Vec<usize> = today.iter().copied().skip(SEED_K).collect();
        let filled = ranked(b, &g, Some(&fill));
        let extras: Vec<usize> = filled.iter().copied().skip(SEED_K).collect();
        let boosted = ranked(b, &g, Some(&boost));
        let b_seeds: Vec<usize> = boosted.iter().copied().take(SEED_K).collect();
        let b_today = production_shape(&boosted, &g);
        let b_expansion: Vec<usize> = b_today.iter().copied().skip(SEED_K).collect();
        let parents_of = |seeds: &[usize]| -> Vec<usize> {
            seeds
                .iter()
                .filter(|s| g.nodes[**s].form == Form::Claim)
                .flat_map(|s| g.nodes[*s].parents.clone())
                .collect()
        };
        let children_of = |seeds: &[usize]| -> Vec<usize> {
            seeds
                .iter()
                .filter(|s| g.nodes[**s].form == Form::Fact)
                .flat_map(|s| {
                    g.adj[*s]
                        .iter()
                        .filter(|e| e.label == "backs" && e.dir == Dir::In)
                        .map(|e| e.peer)
                        .take(CLAIMS_PER_FACT)
                        .collect::<Vec<_>>()
                })
                .collect()
        };
        let s7 = compose(&[
            seeds.clone(),
            parents_of(&seeds),
            extras.clone(),
            children_of(&seeds),
        ]);
        let s8 = compose(&[
            b_seeds.clone(),
            parents_of(&b_seeds),
            extras.clone(),
            children_of(&b_seeds),
        ]);
        vec![
            ("S0: today, five seeds + expand_one_hop", today.clone()),
            ("S1: fill alone, five seeds + scored edge fill", compose(std::slice::from_ref(&filled))),
            ("S2: seeds, expansion, then fill for any slots left", compose(&[seeds.clone(), expansion.clone(), extras.clone()])),
            ("S3: seeds, fill, then expansion for any slots left", compose(&[seeds.clone(), extras.clone(), expansion.clone()])),
            ("S4: boost along 0.3, then today's expansion on the new five", b_today),
            ("S5: boost along 0.3, expansion, then fill for any slots left", compose(&[b_seeds.clone(), b_expansion.clone(), extras.clone()])),
            ("S6: boost along 0.3, fill, then expansion for any slots left", compose(&[b_seeds.clone(), extras.clone(), b_expansion])),
            ("S7: seeds, the parent fact of each claim seed, fill, then the claims of fact seeds", s7),
            ("S8: boost along 0.3, then the same order as S7", s8),
        ]
    };
    let names: Vec<&'static str> = lists(&p0.base[0]).into_iter().map(|(n, _)| n).collect();
    // class -> strategy -> [r@5, r@8, MRR]
    let mut acc: BTreeMap<&'static str, Vec<([f64; 3], f64)>> = BTreeMap::new();
    let mut off: Vec<f64> = vec![0.0; names.len()];
    let mut off_n = 0.0;
    for (q, base) in qs.iter().zip(&p0.base) {
        let ls = lists(base);
        if q.class == "offtopic" {
            for (i, (_, l)) in ls.iter().enumerate() {
                off[i] += l.len() as f64;
            }
            off_n += 1.0;
            continue;
        }
        let e = acc
            .entry(q.class)
            .or_insert_with(|| vec![([0.0; 3], 0.0); names.len()]);
        for (i, (_, l)) in ls.iter().enumerate() {
            let m = metrics(l, l, &q.rel);
            e[i].0[0] += m[0];
            e[i].0[1] += m[4];
            e[i].0[2] += m[2];
            e[i].1 += 1.0;
        }
    }
    line!("Cells are r@5 / r@8 / MRR@10 over the same list of at most eight nodes (r@8 is the share of the answer in the eight).\n");
    let mut head = String::from("| class (n) |");
    let mut rule = String::from("|---|");
    for (i, _) in names.iter().enumerate() {
        head.push_str(&format!(" S{i} |"));
        rule.push_str("---|");
    }
    line!("{head}");
    line!("{rule}");
    for c in CLASSES {
        let cells: Vec<String> = acc[c]
            .iter()
            .map(|(s, n)| format!("{:.2} / {:.2} / {:.2}", s[0] / n, s[1] / n, s[2] / n))
            .collect();
        line!("| {c} ({}) | {} |", per_class[c], cells.join(" | "));
    }
    let macro_cells: Vec<String> = (0..names.len())
        .map(|i| {
            let m = |k: usize| {
                CLASSES
                    .iter()
                    .map(|c| acc[c][i].0[k] / acc[c][i].1)
                    .sum::<f64>()
                    / CLASSES.len() as f64
            };
            format!("{:.2} / {:.2} / {:.2}", m(0), m(1), m(2))
        })
        .collect();
    line!("| **macro mean** | {} |", macro_cells.join(" | "));
    line!(
        "\nOff-topic questions (20): nodes listed on average: {}.",
        off.iter()
            .map(|v| format!("{:.1}", v / off_n))
            .collect::<Vec<_>>()
            .join(" / ")
    );
    line!("\nStrategies:");
    for (i, n) in names.iter().enumerate() {
        line!("- S{i}: {}", n.split_once(": ").map_or(*n, |(_, r)| r));
    }
    // cost with nothing else of mine running
    let reps = 3;
    let t = Instant::now();
    for _ in 0..reps {
        for (q, qv) in qs.iter().zip(&qvs) {
            let _ = base_scores(&v0, &q.text, qv);
        }
    }
    line!("\nPer query on {} nodes: lexical + vector scan + fusion {:.2} ms (measured with no other job of this spike running; other load on the machine was not controlled). Total run time {:?}.", g.nodes.len(), t.elapsed().as_secs_f64() * 1000.0 / (reps * qs.len()) as f64, started.elapsed());
    let _ = std::fs::remove_dir_all(&v0.root);
    if let Some(out) = std::env::var_os("MEMB_BENCH_OUT") {
        std::fs::write(out, report).unwrap();
    }
}

// ---------------------------------------------------------------------------------------------
// T067: the implementation in memb-rag, measured against today's search

/// A store holding the synthetic graph with its real edges. `remember` accepts what the built-in
/// forms allow (a fact points at topics, a claim at facts, with the labels of the graph); the
/// `needs` edges between facts and the two-way `related` edges between topics are planted straight
/// into the redb file, the way a custom form would write them after T062 (the built-in forms refuse
/// them, so without the planted edges two of the eight classes could not exist in the store).
struct Real {
    store: Store,
    root: PathBuf,
    ids: Vec<u64>,
    ix_of: BTreeMap<u64, usize>,
}

fn build_real(name: &str, g: &Graph) -> Real {
    let root = std::env::temp_dir().join(format!("memb-real-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let store = Store::open(&root).unwrap();
    let (mut ids, mut ix_of) = (vec![], BTreeMap::new());
    let builtin = |ix: usize, e: &Edge| e.dir == Dir::Out && g.nodes[ix].parents.contains(&e.peer);
    for (ix, n) in g.nodes.iter().enumerate() {
        let edges: Vec<EdgeSpec> = g.adj[ix]
            .iter()
            .filter(|e| builtin(ix, e))
            .map(|e| EdgeSpec {
                to: ids[e.peer],
                label: Some(e.label.to_string()),
                dir: EdgeDir::Out,
            })
            .collect();
        let id = store
            .remember(Draft {
                title: n.title.clone(),
                desc: n.desc.clone(),
                form: n.form,
                edges,
                properties: BTreeMap::new(),
            })
            .unwrap()
            .id;
        ids.push(id);
        ix_of.insert(id, ix);
    }
    // plant the edges the built-in forms refuse: the node declares them (out, and both for a two-way edge)
    let db = redb::Database::create(root.join("memory.redb")).unwrap();
    let w = db.begin_write().unwrap();
    {
        let mut table = w.open_table(memb_store::NODES_TABLE).unwrap();
        for ix in 0..g.nodes.len() {
            let extra: Vec<serde_json::Value> = g.adj[ix]
                .iter()
                .filter(|e| !builtin(ix, e) && matches!(e.dir, Dir::Out | Dir::Both))
                .map(|e| {
                    let mut v = serde_json::json!({"to": ids[e.peer], "label": e.label});
                    if e.dir == Dir::Both {
                        v["dir"] = serde_json::json!("both");
                    }
                    v
                })
                .collect();
            if extra.is_empty() {
                continue;
            }
            let bytes = table.get(ids[ix]).unwrap().unwrap().value().to_vec();
            let mut node: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let list = node
                .as_object_mut()
                .unwrap()
                .entry("edges")
                .or_insert_with(|| serde_json::json!([]));
            list.as_array_mut().unwrap().extend(extra);
            table
                .insert(ids[ix], serde_json::to_vec(&node).unwrap().as_slice())
                .unwrap();
        }
    }
    w.commit().unwrap();
    drop(db);
    Real {
        store,
        root,
        ids,
        ix_of,
    }
}

/// One vector per node: embedded under its stored description, or under the indexed one (own
/// out-edge words added) when `text` is set.
fn real_docs(r: &Real, model: &GemmaEmbedder, text: bool) -> Vec<(u64, QuantizedVec)> {
    let all = r.store.load_all_nodes().unwrap();
    r.ids
        .iter()
        .map(|id| {
            let n = &all[id];
            let desc = if text {
                memb_rag::edges::indexed_desc(&all, n)
            } else {
                n.desc.clone()
            };
            (*id, embed_doc(model, &n.title, &desc))
        })
        .collect()
}

#[test]
#[ignore = "needs MEMB_BENCH_GEMMA_DIR with an installed model"]
fn real_edge_search() {
    let started = Instant::now();
    let mut report = String::new();
    macro_rules! line {
        ($($arg:tt)*) => {{ let l = format!($($arg)*); println!("{l}"); let _ = writeln!(report, "{l}"); }};
    }
    let seed: u64 = std::env::var("MEMB_BENCH_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0x7066_0001);
    let (g, qs) = build_graph(&mut Rng(seed));
    let model = GemmaEmbedder::new(PathBuf::from(
        std::env::var_os("MEMB_BENCH_GEMMA_DIR").expect("MEMB_BENCH_GEMMA_DIR"),
    ));
    let qvs: Vec<QuantizedVec> = qs.iter().map(|q| embed_query(&model, &q.text)).collect();
    let real = build_real("a", &g);
    let (plain, with_text) = (
        real_docs(&real, &model, false),
        real_docs(&real, &model, true),
    );
    println!("embedded both document sets in {:?}", started.elapsed());
    let p = FusionParams::default();
    // (name, edge settings, documents embedded with the edge words, run today's function)
    let configs: Vec<(&str, EdgeSearch, bool, bool)> = vec![
        ("today: hybrid_search_with", EdgeSearch::off(), false, true),
        (
            "boost 0.3 + fill 0.5, plain text (the spike's S8)",
            EdgeSearch {
                boost: 0.3,
                fill: 0.5,
                text: false,
            },
            false,
            false,
        ),
        (
            "own-edge text only",
            EdgeSearch {
                boost: 0.0,
                fill: 0.0,
                text: true,
            },
            true,
            false,
        ),
        (
            "all three, the defaults",
            EdgeSearch::recommended(),
            true,
            false,
        ),
        (
            "boost only, plain text (S4)",
            EdgeSearch {
                boost: 0.3,
                fill: 0.0,
                text: false,
            },
            false,
            false,
        ),
        (
            "fill only, plain text (S7)",
            EdgeSearch {
                boost: 0.0,
                fill: 0.5,
                text: false,
            },
            false,
            false,
        ),
    ];
    let run = |es: &EdgeSearch,
               text_docs: bool,
               today: bool,
               q: &Query,
               qv: &QuantizedVec|
     -> Vec<usize> {
        let docs = if text_docs { &with_text } else { &plain };
        let nodes = if today {
            hybrid_search_with(&real.store, &q.text, Some(qv), docs, 5, FLOOR, &p).unwrap()
        } else {
            hybrid_search_edges(&real.store, &q.text, Some(qv), docs, 5, FLOOR, &p, es).unwrap()
        };
        nodes.iter().map(|n| real.ix_of[&n.id]).collect()
    };
    // exactness: every layer off is the shipped search, query by query
    let mut same = 0;
    for (q, qv) in qs.iter().zip(&qvs) {
        let a = run(&EdgeSearch::off(), false, true, q, qv);
        let b = run(&EdgeSearch::off(), false, false, q, qv);
        assert_eq!(
            a, b,
            "with every layer off the search must equal hybrid_search_with: {:?}",
            q.text
        );
        same += 1;
    }
    let mut per_class: BTreeMap<&str, usize> = BTreeMap::new();
    for q in &qs {
        *per_class.entry(q.class).or_default() += 1;
    }
    line!("# Edge-aware search on the real implementation (T067), seed {seed:#x}\n");
    line!("{} nodes, {} queries. Exactness check (asserted): with every layer off the search equals `hybrid_search_with` on {same} of {} queries. Lists are what a search returns (at most eight nodes, five seeds first). The `needs` edges (fact to fact) and the two-way `related` edges (topic to topic) are planted in the store; the built-in forms accept only fact to topic and claim to fact.\n", g.nodes.len(), qs.len(), qs.len());
    // class -> config -> [r@5, r@8, MRR]
    let mut acc: BTreeMap<&'static str, Vec<([f64; 3], f64)>> = BTreeMap::new();
    let mut off: Vec<(f64, f64)> = vec![(0.0, 0.0); configs.len()];
    let mut timing = vec![0.0f64; configs.len()];
    for (ci, (_, es, text_docs, today)) in configs.iter().enumerate() {
        let t = Instant::now();
        for (q, qv) in qs.iter().zip(&qvs) {
            let list = run(es, *text_docs, *today, q, qv);
            if q.class == "offtopic" {
                off[ci].0 += list.len() as f64;
                off[ci].1 += 1.0;
                continue;
            }
            let m = metrics(&list, &list, &q.rel);
            let e = acc
                .entry(q.class)
                .or_insert_with(|| vec![([0.0; 3], 0.0); configs.len()]);
            e[ci].0[0] += m[0];
            e[ci].0[1] += m[4];
            e[ci].0[2] += m[2];
            e[ci].1 += 1.0;
        }
        timing[ci] = t.elapsed().as_secs_f64() * 1000.0 / qs.len() as f64;
    }
    line!("Cells are r@5 / r@8 / MRR@10 over the returned list (r@8 is the share of the answer in the list).\n");
    let mut head = String::from("| class (n) |");
    let mut rule = String::from("|---|");
    for i in 0..configs.len() {
        head.push_str(&format!(" C{i} |"));
        rule.push_str("---|");
    }
    line!("{head}");
    line!("{rule}");
    for c in CLASSES {
        let cells: Vec<String> = acc[c]
            .iter()
            .map(|(s, n)| format!("{:.2} / {:.2} / {:.2}", s[0] / n, s[1] / n, s[2] / n))
            .collect();
        line!("| {c} ({}) | {} |", per_class[c], cells.join(" | "));
    }
    let macro_of = |classes: &[&str], i: usize, k: usize| {
        classes
            .iter()
            .map(|c| acc[c][i].0[k] / acc[c][i].1)
            .sum::<f64>()
            / classes.len() as f64
    };
    let eight: Vec<String> = (0..configs.len())
        .map(|i| {
            format!(
                "{:.2} / {:.2} / {:.2}",
                macro_of(&CLASSES, i, 0),
                macro_of(&CLASSES, i, 1),
                macro_of(&CLASSES, i, 2)
            )
        })
        .collect();
    line!("| **macro mean, 8 classes** | {} |", eight.join(" | "));
    // the classes the built-in forms can hold without planted edges
    let six = ["fact", "claim", "claimlike", "topic", "hint", "hint2"];
    let six_cells: Vec<String> = (0..configs.len())
        .map(|i| {
            format!(
                "{:.2} / {:.2} / {:.2}",
                macro_of(&six, i, 0),
                macro_of(&six, i, 1),
                macro_of(&six, i, 2)
            )
        })
        .collect();
    line!(
        "| macro mean, the 6 classes with built-in edges only | {} |",
        six_cells.join(" | ")
    );
    line!(
        "\nOff-topic questions (20): nodes listed on average: {}.",
        off.iter()
            .map(|(s, n)| format!("{:.1}", s / n.max(1.0)))
            .collect::<Vec<_>>()
            .join(" / ")
    );
    line!("\nConfigurations:");
    for (i, (n, _, _, _)) in configs.iter().enumerate() {
        line!("- C{i}: {n}");
    }
    line!("\nPer query on {} nodes, the search call only (store read, keyword search, vector scan, layers; vectors and the query embedding excluded), ms: {}. Not measured under controlled load.", g.nodes.len(), timing.iter().map(|t| format!("{t:.1}")).collect::<Vec<_>>().join(" / "));
    line!("Total run time {:?}.", started.elapsed());
    let _ = std::fs::remove_dir_all(&real.root);
    if let Some(out) = std::env::var_os("MEMB_BENCH_OUT") {
        std::fs::write(out, report).unwrap();
    }
}
