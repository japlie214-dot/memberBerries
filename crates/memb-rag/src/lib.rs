use memb_core::Node;
use memb_embed::QuantizedVec;
use memb_store::Store;

pub mod edges;
pub mod lesson;
pub mod project;
pub use edges::{EdgeSearch, DEFAULT_EDGE_BOOST, DEFAULT_EDGE_FILL};

/// The tests that change the process environment hold this lock.
#[cfg(test)]
pub(crate) static TEST_ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// What kept a search answer from being complete (T069). Each flag is raised by the code that
/// does the cutting, so a reply can say so in fixed words. `embed_offline` generalises the T060
/// keyword-only notice; the others are new.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Signals {
    /// The answer is keyword matching only although an embedding backend was chosen (it was
    /// unreachable, timed out or refused). Not raised when no backend was chosen or embeddings
    /// are switched off: that lexical search is what was asked for.
    pub embed_offline: bool,
    /// Some nodes have no vector under the current text recipe yet (the T067 backfill is still
    /// running, or has not started): they are ranked by an older vector or by keywords only.
    pub embed_pending: bool,
    /// The listing ran out of slots while arrows from listed nodes still led to nodes it did not
    /// list (the parent fact of a claim, or a neighbour the edge fill would have added).
    pub edges_capped: bool,
    /// A fact the search started from has active claims that are not in the listing (the limit
    /// per fact, or the slots, ran out).
    pub claims_capped: bool,
}

impl Signals {
    /// The fixed machine-readable flag names, in this order: the order of `degraded` in a reply.
    pub const NAMES: [&'static str; 4] = [
        "embed_offline",
        "embed_pending",
        "edges_capped",
        "claims_capped",
    ];

    /// True exactly when some flag is raised.
    pub fn partial(&self) -> bool {
        self.embed_offline || self.embed_pending || self.edges_capped || self.claims_capped
    }

    /// The raised flags by name, in the fixed order of `NAMES`.
    pub fn degraded(&self) -> Vec<&'static str> {
        [
            self.embed_offline,
            self.embed_pending,
            self.edges_capped,
            self.claims_capped,
        ]
        .iter()
        .zip(Self::NAMES)
        .filter_map(|(on, name)| on.then_some(name))
        .collect()
    }
}

/// Why a candidate is in the ranking (T071): the list it came from and the score the ranking used.
/// Only nodes that matched the query on their own text are here; a node a search lists only
/// because an edge led to it has no entry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HitTrace {
    /// The keyword search counted it (in a search with vectors: at or above the keyword floor).
    pub keyword: bool,
    /// The vector search counted it (above the score floor).
    pub meaning: bool,
    /// The score it was ranked by: keyword and meaning fused, plus what arrows from other
    /// candidates passed to it when the boost is on. Only comparable within one search.
    pub score: f64,
}

/// The candidates of one search by id (T071). See `HitTrace`.
pub type Trace = std::collections::BTreeMap<u64, HitTrace>;

thread_local! {
    /// The flags of the search running on this thread (a background build runs on its own
    /// thread and never touches them).
    static SIGNALS: std::cell::Cell<Signals> = const { std::cell::Cell::new(Signals { embed_offline: false, embed_pending: false, edges_capped: false, claims_capped: false }) };
    /// The candidates of the search running on this thread, set by the ranking step.
    static TRACE: std::cell::RefCell<Trace> = const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
}

/// What a search is limited to (0.46.0). A node is a candidate only if it has this form and
/// every one of these properties. A property equals a value when the stored value is equal, or
/// is a list that holds it; numbers compare by value. Nodes an arrow leads to are not filtered:
/// they are listed as related, not as hits.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Filter {
    /// A form name (`topic`, `fact`, `claim` or a custom form of the pocket).
    pub form: Option<String>,
    /// Property name to the value it must hold.
    pub props: std::collections::BTreeMap<String, serde_json::Value>,
    /// Nodes the reader has in front of them already, with the update time of what they saw. One
    /// that did not change since is left out, also where an arrow leads to it.
    pub seen: std::collections::BTreeMap<u64, u64>,
}

impl Filter {
    pub fn is_empty(&self) -> bool {
        self.form.is_none() && self.props.is_empty() && self.seen.is_empty()
    }

    fn saw(&self, node: &Node) -> bool {
        self.seen
            .get(&node.id)
            .is_some_and(|at| *at >= node.updated_at_ms)
    }

    pub fn matches(&self, node: &Node) -> bool {
        use serde_json::Value;
        if self.saw(node) {
            return false;
        }
        if let Some(form) = &self.form {
            let name = serde_json::to_value(node.form).ok();
            if name.as_ref().and_then(Value::as_str) != Some(form.as_str()) {
                return false;
            }
        }
        let same = |a: &Value, b: &Value| match (a.as_f64(), b.as_f64()) {
            (Some(x), Some(y)) if a.is_number() && b.is_number() => x == y,
            _ => a == b,
        };
        self.props
            .iter()
            .all(|(key, want)| match node.properties.get(key) {
                Some(Value::Array(items)) => items.iter().any(|v| same(v, want)),
                Some(have) => same(have, want),
                None => false,
            })
    }
}

thread_local! {
    /// The filter of the search running on this thread.
    static FILTER: std::cell::RefCell<Option<Filter>> = const { std::cell::RefCell::new(None) };
}

fn active_filter() -> Option<Filter> {
    FILTER
        .with(|f| f.borrow().clone())
        .filter(|f| !f.is_empty())
}

/// `search_explained`, limited to nodes that pass `filter`. The limit applies before ranking, so
/// the best `top_k` matching nodes are listed, not the best nodes of which some pass.
pub fn search_filtered(
    store: &Store,
    query: &str,
    filter: &Filter,
) -> Result<(Vec<Node>, Signals, Trace), String> {
    with_filter(filter, || search_explained(store, query))
}

/// Runs `run` with `filter` set for this thread. The filter is cleared when `run` ends, also when
/// it panics, so a later search on the thread cannot inherit it.
fn with_filter<T>(filter: &Filter, run: impl FnOnce() -> T) -> T {
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            FILTER.with(|f| *f.borrow_mut() = None);
        }
    }
    FILTER.with(|f| *f.borrow_mut() = Some(filter.clone()));
    let _clear = Clear;
    run()
}

fn set_trace(trace: Trace) {
    TRACE.with(|t| *t.borrow_mut() = trace);
}

/// The trace of keyword and vector candidates with the scores the ranking used.
fn trace_of(
    lexical: &[(u64, f64)],
    vectors: &[(u64, f32)],
    scores: &[(u64, f64)],
    min_lex: Option<f64>,
) -> Trace {
    let keyword: std::collections::BTreeSet<u64> = lexical
        .iter()
        .filter(|(_, s)| min_lex.is_none_or(|m| *s >= m))
        .map(|(id, _)| *id)
        .collect();
    let meaning: std::collections::BTreeSet<u64> = vectors.iter().map(|(id, _)| *id).collect();
    scores
        .iter()
        .filter(|(id, _)| keyword.contains(id) || meaning.contains(id))
        .map(|(id, score)| {
            (
                *id,
                HitTrace {
                    keyword: keyword.contains(id),
                    meaning: meaning.contains(id),
                    score: *score,
                },
            )
        })
        .collect()
}

fn raise(f: impl FnOnce(&mut Signals)) {
    SIGNALS.with(|s| {
        let mut v = s.get();
        f(&mut v);
        s.set(v);
    });
}

/// Answers lexically because the chosen embedding backend gave no vector, and remembers that.
fn lexical_fallback(store: &Store, query: &str) -> Result<Vec<Node>, String> {
    raise(|s| s.embed_offline = true);
    hybrid_search(store, query, None, &[])
}

/// `search`, plus what kept the answer from being complete (T069). A caller that shows the
/// answer to a model or a person can say so.
pub fn search_report(store: &Store, query: &str) -> Result<(Vec<Node>, Signals), String> {
    search_explained(store, query).map(|(nodes, signals, _)| (nodes, signals))
}

/// `search_report`, plus why each listed node that matched on its own text is there (T071): the
/// list it came from and its ranking score. The listing and its order are exactly `search`'s.
pub fn search_explained(store: &Store, query: &str) -> Result<(Vec<Node>, Signals, Trace), String> {
    SIGNALS.with(|s| s.set(Signals::default()));
    set_trace(Trace::new());
    let nodes = search(store, query);
    let signals = SIGNALS.with(|s| s.replace(Signals::default()));
    let trace = TRACE.with(|t| std::mem::take(&mut *t.borrow_mut()));
    Ok((nodes?, signals, trace))
}

/// How close every node was to the last query of this thread that had a vector.
struct Closeness {
    backend: Backend,
    mean: f32,
    cosine: std::collections::BTreeMap<u64, f32>,
}

thread_local! {
    static CLOSENESS: std::cell::RefCell<Option<Closeness>> = const { std::cell::RefCell::new(None) };
}

/// Recall nobody asked for (the prompt hook) must be worth its place, so it needs one of these:
/// a keyword match at least this good,
const RECALL_KEYWORD: f64 = 0.45;
/// or a best node this far above the average node. EmbeddingGemma gives small talk about 0.7
/// against everything, so the score itself says little; how far the best one stands out does.
/// Measured on a real graph of 131 nodes with 33 prompts (the example `recall_probe`): prompts
/// that need no memory 0.066 to 0.118, prompts that need one 0.091 to 0.267.
const RECALL_STANDS_OUT: f32 = 0.12;
/// In a short prompt a keyword match must also stand out a little: two common words can match a
/// title by chance ("no, the other one").
const RECALL_KEYWORD_STANDS_OUT: f32 = 0.085;
/// What counts as short. Without vectors such a prompt says too little to match on words alone.
const RECALL_SHORT_PROMPT: usize = 100;
/// The other nodes of an answer stand out at least this far.
const RECALL_KEEP: f32 = 0.08;
/// Below this many nodes an average says nothing: the best score itself decides.
const RECALL_SMALL_GRAPH: usize = 20;
const RECALL_SMALL_SCORE: f32 = 0.75;
/// See `FusionParams::project_bonus`. Measured through `search` on a real graph of 162 nodes with 67
/// vague requests of two to four words (the example `project_bonus`): without a project the wanted
/// node came first in 43 % and among the first five in 72 %; from its own project's folder in 46 %
/// and 76 %; from other folders in 41 % and 70 %. A larger bonus helps a little more at home and
/// costs more elsewhere. For 20 messages of small talk recall showed the same with and without it.
pub const PROJECT_BONUS: f64 = 0.15;

/// `search` for a prompt that did not ask for memory: the nodes that are really about it, or
/// none. A node that is linked to the best one comes along (a claim on a rule matters as much as
/// the rule); a topic only when it matched itself. The flag says whether meaning was compared, or
/// only words because the model was not ready.
/// `seen` (node id and the update time of what was shown) is what the conversation holds already: it
/// is left out before the ranking, so that it takes no place from what is new.
pub fn recall(
    store: &Store,
    query: &str,
    seen: &std::collections::BTreeMap<u64, u64>,
) -> Result<Recalled, String> {
    recall_in(store, query, seen, project::current())
}

fn recall_in(
    store: &Store,
    query: &str,
    seen: &std::collections::BTreeMap<u64, u64>,
    here: Option<project::Project>,
) -> Result<Recalled, String> {
    CLOSENESS.with(|c| c.borrow_mut().take());
    let all = store.load_all_nodes()?;
    let mut filter = Filter {
        seen: seen.clone(),
        ..Filter::default()
    };
    // A lesson of another project is no help here, nor is another memory of one that the prompt does
    // not name: left out before the ranking, like what was seen, so that they take no place either.
    let label = here.as_ref().map(|p| p.label.as_str());
    let lessons = all
        .values()
        .filter(|n| n.form == memb_core::Form::Lesson && !memb_core::lesson_counts_in(n, label));
    filter.seen.extend(lessons.map(|n| (n.id, u64::MAX)));
    let elsewhere = here.map_or_else(Default::default, |here| {
        project::elsewhere(&all, &here, query)
    });
    filter
        .seen
        .extend(elsewhere.iter().map(|id| (*id, u64::MAX)));
    let found = with_filter(&filter, || search(store, query))?;
    let close = CLOSENESS.with(|c| c.borrow_mut().take());
    let mut answer = Recalled {
        by_meaning: close.is_some(),
        ..Recalled::default()
    };
    let short = query.chars().count() < RECALL_SHORT_PROMPT;
    if (close.is_none() && short) || (found.is_empty() && seen.is_empty() && elsewhere.is_empty()) {
        return Ok(answer);
    }
    let known: Vec<&Node> = all.values().filter(|n| filter.saw(n)).collect();
    let mut keyword: std::collections::BTreeMap<u64, f64> =
        Store::lexical_scored_in(&all, query, 10 + known.len(), None)?
            .into_iter()
            .filter(|(_, s)| *s >= RECALL_KEYWORD)
            .collect();
    // A long prompt dilutes the keyword score, but naming a whole title is never an accident.
    let words = |text: &str| -> std::collections::BTreeSet<String> {
        text.split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 4)
            .map(str::to_lowercase)
            .collect()
    };
    let asked = words(query);
    for n in found.iter().chain(known.iter().copied()) {
        let title = words(&n.title);
        if title.len() >= 2 && title.is_subset(&asked) {
            keyword.insert(n.id, 1.0);
        }
    }
    // What was shown does not open the door for weaker ones: the new ones must stand out themselves.
    let is_known = |id: &u64| all.get(id).is_some_and(|n| filter.saw(n));
    let bar = Bar::new(close.as_ref(), &keyword, short, &is_known);
    answer.nodes = worth_recalling(found, &bar);
    // They stand out by themselves too, whatever this project has.
    let bar = Bar::new(close.as_ref(), &keyword, short, &|id| {
        !elsewhere.contains(id)
    });
    answer.hints = hints(&all, &elsewhere, seen, &bar);
    let bar = Bar::new(close.as_ref(), &keyword, short, &|_| false);
    answer.already = known
        .iter()
        .filter(|n| {
            n.status == memb_core::NodeStatus::Active && seen.contains_key(&n.id) && bar.passes(n)
        })
        .count();
    Ok(answer)
}

/// Most topics of other projects that one prompt points to.
const MOST_HINTS: usize = 2;

/// Work of another project that may save doing it again: the topic, and what matched in it.
#[derive(Debug, Clone, PartialEq)]
pub struct Hint {
    pub topic: Node,
    /// The title of the memory under the topic that matched, unless the topic did itself.
    pub because: Option<String>,
}

/// The topics of the memories in `elsewhere` that pass, the closest first, each topic once.
fn hints(
    all: &std::collections::BTreeMap<u64, Node>,
    elsewhere: &std::collections::BTreeSet<u64>,
    seen: &std::collections::BTreeMap<u64, u64>,
    bar: &Bar,
) -> Vec<Hint> {
    let mut matched: Vec<&Node> = elsewhere
        .iter()
        .filter_map(|id| all.get(id))
        .filter(|n| !seen.contains_key(&n.id) && bar.passes(n))
        .collect();
    matched.sort_by(|a, b| bar.cosine(b).total_cmp(&bar.cosine(a)));
    let mut found: Vec<Hint> = Vec::new();
    for n in matched {
        let Some(topic) = topic_among(all, elsewhere, n) else {
            continue;
        };
        if seen.contains_key(&topic.id) || found.iter().any(|h| h.topic.id == topic.id) {
            continue;
        }
        found.push(Hint {
            topic: topic.clone(),
            because: (topic.id != n.id).then(|| n.title.clone()),
        });
        if found.len() == MOST_HINTS {
            break;
        }
    }
    found
}

/// The topic that a memory hangs under, by a fact in between for a claim, if it is one of `among`.
fn topic_among<'a>(
    all: &'a std::collections::BTreeMap<u64, Node>,
    among: &std::collections::BTreeSet<u64>,
    node: &'a Node,
) -> Option<&'a Node> {
    let mut level = vec![node];
    // A claim, its fact, the topic.
    for _ in 0..3 {
        let topic = |n: &&&Node| n.form == memb_core::Form::Topic && among.contains(&n.id);
        if let Some(topic) = level.iter().find(topic) {
            return Some(topic);
        }
        let above = level.iter().flat_map(|n| n.edges.iter());
        level = above.filter_map(|e| all.get(&e.to)).collect();
    }
    None
}

/// What `recall` found for a prompt.
#[derive(Debug, Default)]
pub struct Recalled {
    pub nodes: Vec<Node>,
    /// Whether meaning was compared, or only words because the model was not ready.
    pub by_meaning: bool,
    /// How many would have been shown too, but the conversation holds them already.
    pub already: usize,
    /// Where another project has something like what the prompt is about.
    pub hints: Vec<Hint>,
}

/// What a node needs to be shown to someone who did not ask for it.
struct Bar<'a> {
    close: Option<&'a Closeness>,
    keyword: &'a std::collections::BTreeMap<u64, f64>,
    least: f32,
    words_count: bool,
}

impl<'a> Bar<'a> {
    fn new(
        close: Option<&'a Closeness>,
        keyword: &'a std::collections::BTreeMap<u64, f64>,
        short: bool,
        known: &dyn Fn(&u64) -> bool,
    ) -> Self {
        let mut least = f32::INFINITY;
        let mut words_count = true;
        if let Some(c) = close {
            let new = c.cosine.iter().filter(|(id, _)| !known(id));
            let best = new.map(|(_, s)| *s).fold(f32::NEG_INFINITY, f32::max);
            // The scores of the other backends keep unrelated nodes below their floor.
            if c.backend != Backend::Gemma {
                least = default_score_floor(c.backend);
            } else if c.cosine.len() < RECALL_SMALL_GRAPH {
                if best >= RECALL_SMALL_SCORE {
                    least = RECALL_SMALL_SCORE - 0.05;
                }
            } else {
                words_count = !short || best - c.mean >= RECALL_KEYWORD_STANDS_OUT;
                if best - c.mean >= RECALL_STANDS_OUT {
                    least = c.mean + RECALL_KEEP;
                }
            }
        }
        Bar {
            close,
            keyword,
            least,
            words_count,
        }
    }

    fn cosine(&self, node: &Node) -> f32 {
        self.close
            .and_then(|c| c.cosine.get(&node.id))
            .copied()
            .unwrap_or(f32::NEG_INFINITY)
    }

    fn passes(&self, node: &Node) -> bool {
        (self.words_count && self.keyword.contains_key(&node.id)) || self.cosine(node) >= self.least
    }
}

fn worth_recalling(found: Vec<Node>, bar: &Bar) -> Vec<Node> {
    // The one that is closest by itself, not the one a bonus put first; the first among equals.
    let best = found.iter().filter(|n| bar.passes(n)).reduce(|a, b| {
        if bar.cosine(b) > bar.cosine(a) {
            b
        } else {
            a
        }
    });
    let Some(best) = best.cloned() else {
        return Vec::new();
    };
    let linked = |n: &Node| {
        // A lesson is about a situation: sharing a topic with the best one says nothing about it.
        !matches!(n.form, memb_core::Form::Topic | memb_core::Form::Lesson)
            && (n.edges.iter().any(|e| e.to == best.id) || best.edges.iter().any(|e| e.to == n.id))
    };
    found
        .into_iter()
        .filter(|n| bar.passes(n) || linked(n))
        .collect()
}

/// Embeds every node that has no vector yet, so that a memory written a moment ago can be found:
/// the hook never embeds one itself. Waits at most `timeout`; true when the index is complete.
pub fn complete_index(store: &Store, timeout: std::time::Duration) -> bool {
    let before = BACKGROUND_BUILD.swap(true, std::sync::atomic::Ordering::Relaxed);
    let asked = search(store, "index").is_ok();
    let done = asked && wait_for_background_builds(timeout);
    BACKGROUND_BUILD.store(before, std::sync::atomic::Ordering::Relaxed);
    done
}

/// `search`, plus whether the answer is keyword matching only because the embedding backend that
/// was chosen was unavailable. A caller that shows the answer to a model or a person can say so.
pub fn search_with_notice(store: &Store, query: &str) -> Result<(Vec<Node>, bool), String> {
    search_report(store, query).map(|(nodes, signals)| (nodes, signals.embed_offline))
}

/// Embeddings are opt-in. Set MEMB_EMBED_PORT for a loopback server and
/// MEMB_EMBED_MODEL_ID to a stable model/version identifier to enable caches.
pub fn search(store: &Store, query: &str) -> Result<Vec<Node>, String> {
    memb_core::validate_query(query).map_err(|e| e.to_string())?;
    // `embeddings.enabled = false` in config.toml (or MEMB_EMBED_DISABLE=1) forces lexical search.
    if std::env::var("MEMB_EMBED_DISABLE").ok().as_deref() == Some("1") {
        return hybrid_search(store, query, None, &[]);
    }
    if let Some(directory) = std::env::var_os("MEMB_GEMMA_MODEL_DIR").filter(|p| !p.is_empty()) {
        return search_with_gemma(store, query, std::path::PathBuf::from(directory));
    }
    let port = std::env::var("MEMB_EMBED_PORT")
        .ok()
        .and_then(|p| p.parse::<u16>().ok())
        .filter(|p| *p != 0);
    let model = std::env::var("MEMB_EMBED_MODEL_ID")
        .ok()
        .filter(|s| !s.trim().is_empty() && s.len() <= 512);
    if let Some(port) = port {
        return search_with_server(store, query, port, model.as_deref());
    }
    // Cloud embeddings only when the user configured Snowflake and nothing local was chosen.
    if let Ok(Some(client)) = snowflake_client() {
        return search_with_snowflake(store, query, &client);
    }
    // Supervision is deliberately disabled: reserving a port and then spawning
    // a child cannot establish that the responding listener belongs to it.
    // Never probe or send node content to an unauthenticated child endpoint.
    hybrid_search(store, query, None, &[])
}

type ModelMap = std::sync::Mutex<
    std::collections::HashMap<std::path::PathBuf, std::sync::Arc<memb_embed::gemma::GemmaEmbedder>>,
>;

/// How this process reaches the embedding model. Set once at start by `memb` itself; a
/// library user or a test that never sets it loads the model in-process.
#[derive(Debug, Clone)]
pub struct ServiceConfig {
    /// The service's pipe name (see `memb_embed::service::pipe_name`).
    pub name: String,
    /// The executable that is started as `<exe> embed-service` when no service is running.
    pub exe: std::path::PathBuf,
    /// `Wait`: start it and wait for the answer (MCP server, CLI). `Kick`: start it for next
    /// time and answer lexically now (hooks, which must not wait for a model to load).
    pub start: StartMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartMode {
    Wait,
    Kick,
}

static SERVICE: std::sync::OnceLock<ServiceConfig> = std::sync::OnceLock::new();

/// Set by a `Kick` (hook) process after its first failed or timed-out service request.
static SERVICE_GAVE_UP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn configure_service(config: ServiceConfig) {
    let _ = SERVICE.set(config);
}

/// Starts `<exe> embed-service` detached from this process. It first asks to leave this
/// process's job object (a host-started memb would otherwise take the shared service down
/// with it when it exits); if that is refused it starts the service the ordinary way.
pub fn start_service(exe: &std::path::Path) -> std::io::Result<()> {
    // No inherited handles: otherwise a caller that captures this process's output (a host,
    // a shell, a hook runner) would wait for the service to exit before seeing end-of-output.
    memb_win::spawn::spawn_detached(exe, &["embed-service"], true)
        .or_else(|_| memb_win::spawn::spawn_detached(exe, &["embed-service"], false))
}

/// How long one request to a running service may take. A hook must answer within its host's
/// timeout (10 s in Claude Code). A service whose model was unloaded while idle needs about 3 s
/// to load it again, and the first prompt after a pause is as likely to need a memory as any
/// other, so a hook waits a little longer than that. A slower machine gets a lexical answer now;
/// the request has already made the service start loading, so the next one is fast.
pub fn call_deadline(mode: StartMode) -> std::time::Duration {
    match mode {
        StartMode::Kick => std::time::Duration::from_millis(4_500),
        StartMode::Wait => std::time::Duration::from_secs(90),
    }
}

/// Embeds through the shared service. `Err` means "no vector now": the callers fall back
/// to lexical search, they never load the model themselves.
fn service_embed(
    config: &ServiceConfig,
    text: &str,
    is_query: bool,
) -> Result<(String, Vec<f32>), String> {
    use memb_embed::service::{call, CallError, Request};
    use std::time::{Duration, Instant};
    let request = Request::Embed {
        text: text.to_owned(),
        query: is_query,
    };
    let answer = |r: memb_embed::service::Response| {
        if r.ok {
            match (r.tag, r.vector) {
                (Some(tag), Some(vector)) => Ok((tag, vector)),
                _ => Err("the embedding service answered without a vector".to_string()),
            }
        } else {
            Err(r
                .error
                .unwrap_or_else(|| "the embedding service failed".into()))
        }
    };
    // A hook embeds several texts; once one request has failed or timed out the rest would each
    // wait the full deadline again, so they are answered lexically at once.
    if config.start == StartMode::Kick && SERVICE_GAVE_UP.load(std::sync::atomic::Ordering::Relaxed)
    {
        return Err(
            "the embedding service is not answering in time; lexical search for now".into(),
        );
    }
    // A node being written (see `embed_after_write`) waits a short bound for a running service
    // and never starts one.
    let at_write = WRITE_EMBED.with(|c| c.get());
    let deadline = if at_write {
        WRITE_EMBED_BOUND
    } else {
        call_deadline(config.start)
    };
    match call(&config.name, &request, deadline) {
        Ok(r) => answer(r),
        Err(CallError::Failed(reason)) => {
            if config.start == StartMode::Kick {
                SERVICE_GAVE_UP.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            Err(reason)
        }
        Err(CallError::NotRunning) if at_write => {
            Err("the embedding service is not running".into())
        }
        Err(CallError::NotRunning) => {
            start_service(&config.exe)
                .map_err(|e| format!("cannot start the embedding service: {e}"))?;
            if config.start == StartMode::Kick {
                return Err(
                    "the embedding service was just started; lexical search for now".into(),
                );
            }
            // The pipe appears within a moment; the first embedding then waits for the model to load.
            let deadline = Instant::now() + Duration::from_secs(20);
            while Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
                match call(&config.name, &request, Duration::from_secs(120)) {
                    Err(CallError::NotRunning) => continue,
                    Ok(r) => return answer(r),
                    Err(CallError::Failed(reason)) => return Err(reason),
                }
            }
            Err("the embedding service did not come up in time".into())
        }
    }
}

/// One embedding by the local model: through the service when this process was configured
/// for it (and is not the service itself), otherwise in this process (the service, tests,
/// `MEMB_EMBED_SERVICE=0`).
fn gemma_embed(
    directory: &std::path::Path,
    text: &str,
    is_query: bool,
) -> Result<(String, Vec<f32>), String> {
    let in_process = std::env::var("MEMB_IN_SERVICE").ok().as_deref() == Some("1")
        || std::env::var("MEMB_EMBED_SERVICE").ok().as_deref() == Some("0");
    if !in_process {
        if let Some(config) = SERVICE.get() {
            return service_embed(config, text, is_query);
        }
    }
    gemma_model(directory.to_path_buf())
        .ok_or("embedding model unavailable")?
        .embed_tagged(text, is_query)
}

fn model_map() -> &'static ModelMap {
    static MODELS: std::sync::OnceLock<ModelMap> = std::sync::OnceLock::new();
    MODELS.get_or_init(Default::default)
}

fn query_cache() -> &'static std::sync::Mutex<memb_embed::QueryLru> {
    static QUERIES: std::sync::OnceLock<std::sync::Mutex<memb_embed::QueryLru>> =
        std::sync::OnceLock::new();
    QUERIES
        .get_or_init(|| std::sync::Mutex::new(memb_embed::QueryLru::new(memb_embed::QUERY_LRU_CAP)))
}

fn clear_query_cache() {
    if let Ok(mut cache) = query_cache().lock() {
        cache.clear();
    }
}

/// Drops every in-process embedding model that has been unused for `idle` (the memory is
/// returned; the next search loads it again). Returns how many were dropped.
pub fn unload_idle_models(idle: std::time::Duration) -> usize {
    let Ok(models) = model_map().lock() else {
        return 0;
    };
    models.values().filter(|m| m.unload_if_idle(idle)).count()
}

/// Memory pressure: drops every in-process embedding model and the query cache now.
/// Returns how many models were dropped.
pub fn trim_caches() -> usize {
    let dropped = model_map()
        .lock()
        .map(|models| models.values().filter(|m| m.unload()).count())
        .unwrap_or(0);
    clear_query_cache();
    if let Ok(mut hot) = hot_cache().lock() {
        hot.clear();
    }
    dropped
}

/// One embedding model per directory, loaded on first use and unloaded when idle.
fn gemma_model(
    directory: std::path::PathBuf,
) -> Option<std::sync::Arc<memb_embed::gemma::GemmaEmbedder>> {
    use std::sync::Arc;
    let mut models = model_map().lock().ok()?;
    Some(
        models
            .entry(directory.clone())
            .or_insert_with(|| Arc::new(memb_embed::gemma::GemmaEmbedder::new(directory)))
            .clone(),
    )
}

/// Embeds one text with the configured backend, the same selection `search` uses
/// (`MEMB_EMBED_DISABLE`, then `MEMB_GEMMA_MODEL_DIR`, then `MEMB_EMBED_PORT`).
/// Returns the vector with a tag naming the exact model and truncation, so vectors from
/// different models are never compared. `Ok(None)` means no usable backend is
/// configured (lexical-only), which is not an error. The loopback-server path needs
/// `MEMB_EMBED_MODEL_ID`, because without a stable identity the vector cannot be tagged.
pub fn embed_text(text: &str, is_query: bool) -> Result<Option<(String, QuantizedVec)>, String> {
    if std::env::var("MEMB_EMBED_DISABLE").ok().as_deref() == Some("1") {
        return Ok(None);
    }
    let mrl = memb_embed::mrl_dim_from_env()?;
    if let Some(directory) = std::env::var_os("MEMB_GEMMA_MODEL_DIR").filter(|p| !p.is_empty()) {
        let (tag, v) = gemma_embed(std::path::Path::new(&directory), text, is_query)?;
        return Ok(Some((
            memb_embed::mrl_tag(&tag, mrl),
            QuantizedVec::from_f32(&memb_embed::apply_mrl(v, mrl)?),
        )));
    }
    let port = std::env::var("MEMB_EMBED_PORT")
        .ok()
        .and_then(|p| p.parse::<u16>().ok())
        .filter(|p| *p != 0);
    let model = std::env::var("MEMB_EMBED_MODEL_ID")
        .ok()
        .filter(|s| !s.trim().is_empty() && s.len() <= 512);
    match (port, model) {
        (Some(port), Some(model)) => {
            // The same prompt formats as `search`: the query or document prefix of EmbeddingGemma.
            let sent = if is_query {
                memb_embed::server_query_text(text)
            } else {
                format!("{}{text}", memb_embed::gemma::DOC_PREFIX)
            };
            let v = memb_embed::local_embedding(port, &sent)?;
            Ok(Some((server_tag(&model, mrl), v)))
        }
        _ => match snowflake_client()? {
            Some(client) => {
                let mrl = memb_embed::mrl_dim_from_env()?;
                let sent = if is_query {
                    format!(
                        "{}{text}",
                        memb_embed::snowflake::query_prefix(client.model())
                    )
                } else {
                    text.to_owned()
                };
                let v = embed_snowflake(&client, &[sent], mrl)?
                    .pop()
                    .ok_or("Snowflake returned no vector")?;
                Ok(Some((
                    memb_embed::mrl_tag(&memb_embed::snowflake::identity(client.model()), mrl),
                    v,
                )))
            }
            None => Ok(None),
        },
    }
}

type SnowflakeSlot =
    std::sync::Mutex<Option<(String, std::sync::Arc<memb_embed::snowflake::Client>)>>;

/// The Snowflake client for this process (the key is read once), or `None` when Snowflake is
/// not configured. A broken configuration is an error.
fn snowflake_client() -> Result<Option<std::sync::Arc<memb_embed::snowflake::Client>>, String> {
    static CLIENT: std::sync::OnceLock<SnowflakeSlot> = std::sync::OnceLock::new();
    let Some(cfg) = memb_embed::snowflake::config_from_env()? else {
        return Ok(None);
    };
    let id = format!("{cfg:?}");
    let mut guard = CLIENT
        .get_or_init(Default::default)
        .lock()
        .map_err(|_| "snowflake client lock poisoned".to_string())?;
    if let Some((key, client)) = guard.as_ref() {
        if *key == id {
            return Ok(Some(client.clone()));
        }
    }
    let client = std::sync::Arc::new(memb_embed::snowflake::Client::new(cfg)?);
    *guard = Some((id, client.clone()));
    Ok(Some(client))
}

fn embed_snowflake(
    client: &memb_embed::snowflake::Client,
    texts: &[String],
    mrl: Option<usize>,
) -> Result<Vec<QuantizedVec>, String> {
    client
        .embed_batch(texts)?
        .into_iter()
        .map(|v| Ok(QuantizedVec::from_f32(&memb_embed::apply_mrl(v, mrl)?)))
        .collect()
}

fn search_with_snowflake(
    store: &Store,
    query: &str,
    client: &std::sync::Arc<memb_embed::snowflake::Client>,
) -> Result<Vec<Node>, String> {
    let Ok(mrl) = memb_embed::mrl_dim_from_env() else {
        return lexical_fallback(store, query);
    };
    let tag = memb_embed::mrl_tag(&memb_embed::snowflake::identity(client.model()), mrl);
    let cache = query_cache();
    let key = format!("sf:{tag}:{}:{query}", query.len());
    let cached = cache.lock().ok().and_then(|mut c| c.get(&key).cloned());
    let q = match cached {
        Some(v) => v,
        None => {
            let sent = format!(
                "{}{query}",
                memb_embed::snowflake::query_prefix(client.model())
            );
            match embed_snowflake(client, &[sent], mrl)
                .ok()
                .and_then(|mut v| v.pop())
            {
                Some(v) => v,
                None => return lexical_fallback(store, query),
            }
        }
    };
    if let Ok(mut c) = cache.lock() {
        c.insert(key, q.clone());
    }
    // Nodes that are not cached yet go out in batches (one statement per 16), not one by one.
    let (client, width) = (client.clone(), q.data.len());
    let embed: NodeEmbedder = std::sync::Arc::new(move |nodes: &[&Node]| {
        let texts: Vec<String> = nodes
            .iter()
            .map(|n| memb_embed::snowflake::document_text(&n.title, &n.desc))
            .collect();
        embed_snowflake(&client, &texts, mrl)
            .ok()
            .filter(|v| v.iter().all(|x| x.data.len() == width))
    });
    search_with_index(
        store,
        query,
        &q,
        Backend::Snowflake,
        hot_set_nowait_with(store, &tag, TextRecipe::from_env(), embed)?,
    )
}

thread_local! {
    /// Set on the thread that embeds a node right after it was written: a short deadline, and a
    /// service that is not running is not started.
    static WRITE_EMBED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// How long a write waits for the embedding of the node it just saved (T062 P2).
pub const WRITE_EMBED_BOUND: std::time::Duration = std::time::Duration::from_secs(3);

/// What became of the embedding of a node that was just written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteEmbed {
    /// The node has its vector now.
    Embedded,
    /// No embedding backend is configured: nothing is pending, search is by keyword.
    NoBackend,
    /// A backend is configured but gave no vector in time (not running, timed out, failed). The
    /// node is saved; it has no vector for the current model yet, and the next search that finds
    /// the backend working fills it in.
    Pending,
}

/// Best-effort embedding of node `id` of `store`, right after its write was committed (outside the
/// store lock). It waits at most `WRITE_EMBED_BOUND`, never starts the embedding service, and
/// never fails the write: the answer only says whether the node has a vector. The vector is
/// stored under the same key search uses (model tag, title and the indexed description), so a
/// later search finds it in the durable cache.
pub fn embed_after_write(store: &Store, id: u64) -> WriteEmbed {
    embed_after_write_within(store, id, WRITE_EMBED_BOUND)
}

/// `embed_after_write` with the bound given (the tests use a short one).
pub fn embed_after_write_within(store: &Store, id: u64, bound: std::time::Duration) -> WriteEmbed {
    let (tx, rx) = std::sync::mpsc::channel();
    let store = store.clone();
    std::thread::spawn(move || {
        WRITE_EMBED.with(|c| c.set(true));
        let _ = tx.send(embed_written(&store, id));
    });
    rx.recv_timeout(bound).unwrap_or(WriteEmbed::Pending)
}

fn embed_written(store: &Store, id: u64) -> WriteEmbed {
    let Ok(nodes) = store.load_all_nodes() else {
        return WriteEmbed::Pending;
    };
    let Some(node) = nodes.get(&id) else {
        return WriteEmbed::Pending;
    };
    if node.status != memb_core::NodeStatus::Active {
        return WriteEmbed::Embedded;
    }
    let desc = match TextRecipe::from_env() {
        TextRecipe::Plain => node.desc.clone(),
        TextRecipe::Edges => edges::indexed_desc(&nodes, node),
    };
    match embed_node(&node.title, &desc) {
        Ok(None) => WriteEmbed::NoBackend,
        Ok(Some((tag, vector))) => {
            let key = memb_embed::document_key(&tag, &node.title, &desc);
            match store.with_db(|db| memb_embed::put_document_vectors(db, &[(key, vector)])) {
                Ok(()) => WriteEmbed::Embedded,
                Err(_) => WriteEmbed::Pending,
            }
        }
        Err(_) => WriteEmbed::Pending,
    }
}

/// Two nodes this close say nearly the same. Measured with EmbeddingGemma (the example
/// `near_probe`): four rewordings 0.90 to 0.93, the closest of 121 different memories 0.88. Other
/// backends were not measured; there it names fewer.
const NEARLY_SAME: f32 = 0.89;

/// The active nodes of the same form whose vector is nearly that of node `id`, closest first.
/// Compares vectors that exist; for a node just written by `embed_after_write`.
pub fn nearly_same(store: &Store, id: u64) -> Result<Vec<u64>, String> {
    let Some((tag, _)) = embed_text("memb", false)? else {
        return Ok(Vec::new());
    };
    let nodes = store.load_all_nodes()?;
    let Some(form) = nodes.get(&id).map(|n| n.form) else {
        return Ok(Vec::new());
    };
    let (ids, keys): (Vec<u64>, Vec<[u8; 32]>) = indexed_nodes(&nodes, TextRecipe::from_env())
        .iter()
        .filter(|n| n.form == form)
        .map(|n| (n.id, memb_embed::document_key(&tag, &n.title, &n.desc)))
        .unzip();
    let vectors = store.with_db(|db| memb_embed::get_document_vectors(db, &keys))?;
    let of = |i: u64| {
        let at = ids.iter().position(|x| *x == i)?;
        vectors.get(&keys[at])
    };
    let Some(own) = of(id) else {
        return Ok(Vec::new());
    };
    let mut close: Vec<(f32, u64)> = ids
        .iter()
        .filter(|i| **i != id)
        .filter_map(|i| Some((own.cosine(of(*i)?), *i)))
        .filter(|(s, _)| {
            *s >= if form == memb_core::Form::Lesson {
                memb_core::LESSONS_ALIKE
            } else {
                NEARLY_SAME
            }
        })
        .collect();
    close.sort_by(|a, b| b.0.total_cmp(&a.0));
    Ok(close.into_iter().map(|c| c.1).collect())
}

/// The active lessons whose meaning is near that of a lesson not saved yet, closest first; `None`
/// without an embedding backend.
pub fn lessons_near(
    nodes: &std::collections::BTreeMap<u64, Node>,
    title: &str,
    desc: &str,
) -> Result<Option<Vec<u64>>, String> {
    let Some((tag, own)) = embed_node(title, desc)? else {
        return Ok(None);
    };
    let mut near = Vec::new();
    for n in nodes
        .values()
        .filter(|n| n.form == memb_core::Form::Lesson && n.status == memb_core::NodeStatus::Active)
    {
        match embed_node(&n.title, &n.desc)? {
            Some((t, v)) if t == tag && v.data.len() == own.data.len() => {
                near.push((own.cosine(&v), n.id));
            }
            _ => return Ok(None),
        }
    }
    near.retain(|(s, _)| *s >= memb_core::LESSON_NEAR);
    near.sort_by(|a, b| b.0.total_cmp(&a.0));
    Ok(Some(near.into_iter().map(|n| n.1).collect()))
}

/// A fact or claim this close to one of the graph may say it again. Measured with EmbeddingGemma
/// on made-up memories of nine kinds and three languages (the example `repeat_probe`): it asks for
/// 12 of 12 repeats, 4 of 5 changed values and 1 of 14 neighbours; at 0.84 it missed four repeats.
/// Four repeats a real graph had saved scored 0.856 to 0.879. It only asks for a second look, so
/// it is lower than `NEARLY_SAME`.
const MEMORY_NEAR: f32 = 0.80;

/// The active facts and claims whose meaning is near that of one not saved yet, closest first;
/// `None` without an embedding backend.
pub fn memories_near(
    store: &Store,
    nodes: &std::collections::BTreeMap<u64, Node>,
    title: &str,
    desc: &str,
) -> Result<Option<Vec<u64>>, String> {
    let Some((tag, own)) = embed_node(title, desc)? else {
        return Ok(None);
    };
    let Some((theirs, vectors)) = node_vectors(store)? else {
        return Ok(None);
    };
    if theirs != tag {
        return Ok(None);
    }
    let mut near: Vec<(f32, u64)> = vectors
        .iter()
        .filter(|(id, v)| {
            v.data.len() == own.data.len()
                && nodes.get(id).is_some_and(|n| {
                    matches!(n.form, memb_core::Form::Fact | memb_core::Form::Claim)
                })
        })
        .map(|(id, v)| (own.cosine(v), *id))
        .filter(|(s, _)| *s >= MEMORY_NEAR)
        .collect();
    near.sort_by(|a, b| b.0.total_cmp(&a.0));
    Ok(Some(near.into_iter().map(|n| n.1).collect()))
}

/// Which of `others` (title and text) mean nearly the same as this one, by the measure of
/// [`memories_near`]; `None` without an embedding backend.
pub fn says_nearly(
    title: &str,
    desc: &str,
    others: &[(&str, &str)],
) -> Result<Option<Vec<usize>>, String> {
    let Some((tag, own)) = embed_node(title, desc)? else {
        return Ok(None);
    };
    let mut near = Vec::new();
    for (i, (title, desc)) in others.iter().enumerate() {
        let Some((theirs, v)) = embed_node(title, desc)? else {
            return Ok(None);
        };
        if theirs == tag && v.data.len() == own.data.len() && own.cosine(&v) >= MEMORY_NEAR {
            near.push(i);
        }
    }
    Ok(Some(near))
}

/// What a node is embedded as by the active backend, with the tag of the vector.
/// `Ok(None)` when no embedding backend is configured.
pub fn embed_node(title: &str, desc: &str) -> Result<Option<(String, QuantizedVec)>, String> {
    let local = std::env::var_os("MEMB_GEMMA_MODEL_DIR").is_some_and(|p| !p.is_empty())
        || std::env::var("MEMB_EMBED_PORT")
            .ok()
            .and_then(|p| p.parse::<u16>().ok())
            .is_some_and(|p| p != 0);
    if !local
        && std::env::var("MEMB_EMBED_DISABLE").ok().as_deref() != Some("1")
        && snowflake_client()?.is_some()
    {
        return embed_text(&memb_embed::snowflake::document_text(title, desc), false);
    }
    embed_text(&memb_embed::document_text(title, desc), false)
}

/// The model tag and the `(node id, vector)` pairs `node_vectors` returns.
pub type NodeVectors = (String, Vec<(u64, QuantizedVec)>);

/// Embeds a batch of nodes, or answers `None` when the backend gave nothing.
pub type DocEmbedder = std::sync::Arc<dyn Fn(&[&Node]) -> Option<Vec<QuantizedVec>> + Send + Sync>;

/// Vectors of every active knowledge and claim node, embedded with the configured
/// backend, for linking chunks to nodes. Uses and fills the same durable document cache
/// as search, so unchanged nodes are never embedded twice. Returns the model tag the
/// vectors carry (chunk summary vectors with the same tag are comparable), or `Ok(None)`
/// when no embedding backend is configured. A node that fails to embed is skipped.
pub fn node_vectors(store: &Store) -> Result<Option<NodeVectors>, String> {
    // The tag depends on the model and truncation, so ask the backend once with a tiny text.
    let Some((tag, probe)) = embed_text("memb", false)? else {
        return Ok(None);
    };
    let nodes = store.load_all_nodes()?;
    let wanted: Vec<&Node> = nodes
        .values()
        .filter(|n| {
            n.status == memb_core::NodeStatus::Active
                && matches!(
                    n.form,
                    memb_core::Form::Fact | memb_core::Form::Claim | memb_core::Form::Lesson
                )
        })
        .collect();
    let keys: Vec<[u8; 32]> = wanted
        .iter()
        .map(|n| memb_embed::document_key(&tag, &n.title, &n.desc))
        .collect();
    let cached = store
        .with_db(|db| memb_embed::get_document_vectors(db, &keys))
        .unwrap_or_default();
    let mut fresh = Vec::new();
    let mut out = Vec::new();
    for (node, key) in wanted.iter().zip(&keys) {
        if let Some(v) = cached.get(key).filter(|v| v.data.len() == probe.data.len()) {
            out.push((node.id, v.clone()));
            continue;
        }
        match embed_node(&node.title, &node.desc) {
            Ok(Some((t, v))) if t == tag && v.data.len() == probe.data.len() => {
                fresh.push((*key, v.clone()));
                out.push((node.id, v));
            }
            _ => continue,
        }
    }
    if !fresh.is_empty() {
        let _ = store.with_db(|db| memb_embed::put_document_vectors(db, &fresh));
    }
    Ok(Some((tag, out)))
}

type HotVectors = std::sync::Arc<Vec<(u64, QuantizedVec)>>;
type HotCache =
    std::sync::Mutex<std::collections::HashMap<(std::path::PathBuf, String), (u64, HotVectors)>>;

fn hot_cache() -> &'static HotCache {
    static HOT: std::sync::OnceLock<HotCache> = std::sync::OnceLock::new();
    HOT.get_or_init(Default::default)
}

/// The in-process copy of a hot set, if it was built at exactly `version`.
pub fn hot_cache_lookup(root: &std::path::Path, tag: &str, version: u64) -> Option<HotVectors> {
    let cache = hot_cache().lock().ok()?;
    cache
        .get(&(root.to_path_buf(), tag.to_owned()))
        .filter(|(v, _)| *v == version)
        .map(|(_, h)| h.clone())
}

fn hot_cache_store(root: &std::path::Path, tag: &str, version: u64, hot: HotVectors) {
    if let Ok(mut cache) = hot_cache().lock() {
        cache.insert((root.to_path_buf(), tag.to_owned()), (version, hot));
    }
}

/// How `hot_set` found its answer (for tests and diagnostics).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotSource {
    Memory,
    Disk,
    Rebuilt { embedded: usize },
}

/// The working set for one model tag: the i8 vector of every active node, valid for one
/// `project_kb_version`. Looks in this process first, then in the persisted row; only when
/// the knowledge base changed since either was built are the nodes read again, and then
/// only nodes whose content hash is not in the document cache are embedded. `embed_doc`
/// returns `None` when a node cannot be embedded, which makes the whole call `Ok(None)`
/// (the caller then falls back to lexical search rather than ranking a partial set).
pub fn hot_set(
    store: &Store,
    tag: &str,
    mut embed_doc: impl FnMut(&Node) -> Option<QuantizedVec>,
) -> Result<Option<(HotVectors, HotSource)>, String> {
    hot_set_batch(store, tag, |nodes| {
        nodes
            .iter()
            .map(|n| embed_doc(n))
            .collect::<Option<Vec<_>>>()
    })
}

/// Like `hot_set`, but the nodes that are not cached are handed over in one list, so a
/// backend with a per-request cost (Snowflake) can embed them in batches. `embed_docs` must
/// return one vector per node, in order, or `None`.
pub fn hot_set_batch(
    store: &Store,
    tag: &str,
    embed_docs: impl FnMut(&[&Node]) -> Option<Vec<QuantizedVec>>,
) -> Result<Option<(HotVectors, HotSource)>, String> {
    hot_set_batch_with(store, tag, TextRecipe::Plain, embed_docs)
}

/// Which text a node is embedded under. `Plain` is the stored title and description; `Edges`
/// adds the words of the node's own out-edges (T067). The recipe is part of the tag of the
/// persisted hot set, so a set built under one recipe is never taken for the other, and a
/// program that knows only `Plain` keeps finding its own set untouched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextRecipe {
    Plain,
    Edges,
}

impl TextRecipe {
    /// The recipe the configuration asks for (`retrieval.edge_text`).
    pub fn from_env() -> TextRecipe {
        if EdgeSearch::from_env().text {
            TextRecipe::Edges
        } else {
            TextRecipe::Plain
        }
    }

    /// The tag the hot set of this recipe is stored under.
    pub fn row_tag(self, model_tag: &str) -> String {
        match self {
            TextRecipe::Plain => model_tag.to_owned(),
            TextRecipe::Edges => format!("{model_tag}|{}", edges::TEXT_RECIPE),
        }
    }
}

/// The active nodes as they are indexed under `recipe`: a node with edge words carries them in
/// its description (a copy; nothing is stored), every other node is the stored node itself.
fn indexed_nodes<'a>(
    nodes: &'a std::collections::BTreeMap<u64, Node>,
    recipe: TextRecipe,
) -> Vec<std::borrow::Cow<'a, Node>> {
    nodes
        .values()
        .filter(|n| n.status == memb_core::NodeStatus::Active)
        .map(|n| {
            if recipe == TextRecipe::Plain {
                return std::borrow::Cow::Borrowed(n);
            }
            let desc = edges::indexed_desc(nodes, n);
            if desc == n.desc {
                std::borrow::Cow::Borrowed(n)
            } else {
                let mut copy = n.clone();
                copy.desc = desc;
                std::borrow::Cow::Owned(copy)
            }
        })
        .collect()
}

/// `hot_set_batch` for a text recipe. The embedder is handed nodes whose description is the
/// indexed one; document keys use the model tag and that description, so a node with no edge
/// words shares the vector it already has and only nodes whose indexed text changed are embedded.
pub fn hot_set_batch_with(
    store: &Store,
    tag: &str,
    recipe: TextRecipe,
    mut embed_docs: impl FnMut(&[&Node]) -> Option<Vec<QuantizedVec>>,
) -> Result<Option<(HotVectors, HotSource)>, String> {
    let row = recipe.row_tag(tag);
    let version = store.kb_version()?;
    if let Some(hit) = hot_cache_lookup(store.root(), &row, version) {
        return Ok(Some((hit, HotSource::Memory)));
    }
    if let Some((built, entries)) = store.with_db(|db| memb_embed::read_hot_set(db, &row))? {
        if built == version {
            let hot = std::sync::Arc::new(entries);
            hot_cache_store(store.root(), &row, version, hot.clone());
            return Ok(Some((hot, HotSource::Disk)));
        }
    }
    let nodes = store.load_all_nodes()?;
    let indexed = indexed_nodes(&nodes, recipe);
    let active: Vec<&Node> = indexed.iter().map(|c| c.as_ref()).collect();
    let keys: Vec<[u8; 32]> = active
        .iter()
        .map(|n| memb_embed::document_key(tag, &n.title, &n.desc))
        .collect();
    let mut all = store
        .with_db(|db| memb_embed::get_document_vectors(db, &keys))
        .unwrap_or_default();
    let missing: Vec<(&Node, [u8; 32])> = active
        .iter()
        .zip(&keys)
        .filter(|(_, k)| !all.contains_key(*k))
        .map(|(n, k)| (*n, *k))
        .collect();
    // Nodes are embedded in chunks and every chunk is saved at once, so a build that is
    // interrupted (a failed embedding, a killed process) resumes from the nodes already done.
    let mut embedded = 0usize;
    for chunk in missing.chunks(HOT_CHUNK) {
        let nodes: Vec<&Node> = chunk.iter().map(|(n, _)| *n).collect();
        let vectors = match embed_docs(&nodes) {
            Some(v) if v.len() == chunk.len() => v,
            _ => return Ok(None),
        };
        let done: Vec<([u8; 32], QuantizedVec)> =
            chunk.iter().map(|(_, k)| *k).zip(vectors).collect();
        let _ = store.with_db(|db| memb_embed::put_document_vectors(db, &done));
        embedded += done.len();
        all.extend(done);
    }
    let mut entries: Vec<(u64, QuantizedVec)> = Vec::new();
    for (node, key) in active.iter().zip(&keys) {
        let vector = all
            .get(key)
            .ok_or("batch embedding ran out of vectors")?
            .clone();
        if entries
            .first()
            .is_some_and(|(_, f)| f.data.len() != vector.data.len())
        {
            return Ok(None);
        }
        entries.push((node.id, vector));
    }
    let _ = store.with_db(|db| memb_embed::write_hot_set(db, &row, version, &entries));
    let hot = std::sync::Arc::new(entries);
    hot_cache_store(store.root(), &row, version, hot.clone());
    Ok(Some((hot, HotSource::Rebuilt { embedded })))
}

/// One saved vector index (hot set) of a pocket set against the nodes the store holds (T070).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexRow {
    /// The tag the set is stored under (the model tag, plus the text recipe when it is not plain).
    pub tag: String,
    /// The knowledge-base version the set was built at.
    pub built_version: u64,
    /// Whether `built_version` is the store's current version.
    pub current: bool,
    /// Vectors in the set.
    pub entries: usize,
    /// Vectors in the set whose node is not an active node of the store.
    pub orphans: usize,
    /// Active nodes the set has no vector for.
    pub missing: usize,
    /// Active nodes with no saved document vector under this set's text recipe (what a build
    /// still has to embed).
    pub pending: usize,
}

/// Whether the vector index and the store agree: the saved sets, one row each, and the saved
/// document vectors. Reads only; it never embeds and never needs a backend.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IndexHealth {
    pub kb_version: u64,
    pub active: usize,
    pub cached_vectors: usize,
    pub rows: Vec<IndexRow>,
}

impl IndexHealth {
    /// A saved set built for the current store that disagrees with it: it holds a vector for a
    /// node that is not active, or lacks one for an active node. (A set built at an older
    /// version is only behind: any write makes every set older until the next build.)
    pub fn disagrees(&self) -> bool {
        self.rows
            .iter()
            .any(|r| r.current && (r.orphans > 0 || r.missing > 0))
    }

    /// Active nodes that still need a vector, by the most complete row (0 when a current set
    /// covers them all).
    pub fn pending(&self) -> usize {
        self.rows
            .iter()
            .map(|r| r.pending)
            .min()
            .unwrap_or(self.active)
    }
}

/// Reads the vector index of `store` and compares it with the store's nodes (T070).
pub fn index_health(store: &Store) -> Result<IndexHealth, String> {
    let kb_version = store.kb_version()?;
    let status = store.with_db(memb_embed::index_status)?;
    let nodes = store.load_all_nodes()?;
    let active: std::collections::BTreeSet<u64> = nodes
        .values()
        .filter(|n| n.status == memb_core::NodeStatus::Active)
        .map(|n| n.id)
        .collect();
    let mut health = IndexHealth {
        kb_version,
        active: active.len(),
        cached_vectors: status.cached_vectors,
        rows: Vec::new(),
    };
    for (tag, built_version, entries) in &status.hot_sets {
        let (recipe, model_tag) = match tag.strip_suffix(&format!("|{}", edges::TEXT_RECIPE)) {
            Some(base) => (TextRecipe::Edges, base),
            None => (TextRecipe::Plain, tag.as_str()),
        };
        let ids: std::collections::BTreeSet<u64> =
            match store.with_db(|db| memb_embed::read_hot_set(db, tag))? {
                Some((_, vectors)) => vectors.iter().map(|(id, _)| *id).collect(),
                None => std::collections::BTreeSet::new(),
            };
        let indexed = indexed_nodes(&nodes, recipe);
        let keys: Vec<[u8; 32]> = indexed
            .iter()
            .map(|n| memb_embed::document_key(model_tag, &n.title, &n.desc))
            .collect();
        let cached = store
            .with_db(|db| memb_embed::get_document_vectors(db, &keys))
            .unwrap_or_default();
        health.rows.push(IndexRow {
            tag: tag.clone(),
            built_version: *built_version,
            current: *built_version == kb_version,
            entries: *entries,
            orphans: ids.iter().filter(|id| !active.contains(id)).count(),
            missing: active.iter().filter(|id| !ids.contains(id)).count(),
            pending: keys.iter().filter(|k| !cached.contains_key(*k)).count(),
        });
    }
    Ok(health)
}

/// How many nodes are embedded (and saved) at a time while a hot set is built.
pub const HOT_CHUNK: usize = 16;

static BACKGROUND_BUILD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Long-lived processes (the MCP server, the daemon) call this so that a search that finds
/// the hot set missing starts building it in the background. Short-lived ones (hooks, the
/// CLI) leave it off: they answer from what is cached and never wait for, or start, a build.
pub fn set_background_build(on: bool) {
    BACKGROUND_BUILD.store(on, std::sync::atomic::Ordering::Relaxed);
}

type BuildGuard = std::sync::Mutex<std::collections::HashSet<(std::path::PathBuf, String)>>;

fn builds_in_progress() -> &'static BuildGuard {
    static BUILDS: std::sync::OnceLock<BuildGuard> = std::sync::OnceLock::new();
    BUILDS.get_or_init(Default::default)
}

/// Blocks until no background hot-set build is running in this process (or `timeout`
/// passes); true if none is. For benchmarks and tools that need the complete index.
pub fn wait_for_background_builds(timeout: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if builds_in_progress()
            .lock()
            .map(|b| b.is_empty())
            .unwrap_or(true)
        {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Whether a background build of this set is running in this process.
pub fn build_in_progress(root: &std::path::Path, tag: &str) -> bool {
    builds_in_progress()
        .lock()
        .map(|b| b.contains(&(root.to_path_buf(), tag.to_owned())))
        .unwrap_or(false)
}

/// What `hot_set_nowait` could give a search right now.
pub enum HotAnswer {
    /// The complete set for the current knowledge base.
    Complete(HotVectors, HotSource),
    /// The vectors that exist already (nodes not embedded yet are missing): rank with these
    /// plus lexical search. `building` says whether a background build is running.
    Partial {
        vectors: HotVectors,
        embedded: usize,
        total: usize,
        building: bool,
    },
}

/// Like `hot_set_batch`, but it never embeds on the caller's thread. A complete set (memory,
/// disk, or every vector already cached) is returned as it is; otherwise the cached vectors
/// are returned at once and, when `set_background_build(true)`, the missing ones are embedded
/// in a background thread that saves its progress chunk by chunk.
pub fn hot_set_nowait(
    store: &Store,
    tag: &str,
    embed_docs: DocEmbedder,
) -> Result<HotAnswer, String> {
    hot_set_nowait_with(store, tag, TextRecipe::Plain, embed_docs)
}

/// `hot_set_nowait` for a text recipe (T067). This is the backfill of stale embeddings: after
/// the edge words enter the indexed text, a node whose indexed text changed has no vector under
/// its new key. A search never embeds it on the caller's thread; it ranks with the vector the
/// node had under its plain text (stale, but the node stays reachable) until a background build
/// in a long-lived process, or a later search, has embedded it. The build embeds in chunks of
/// `HOT_CHUNK`, saves each chunk, and resumes where it stopped. `embedded` counts the nodes that
/// already have a vector under the current recipe.
pub fn hot_set_nowait_with(
    store: &Store,
    tag: &str,
    recipe: TextRecipe,
    embed_docs: DocEmbedder,
) -> Result<HotAnswer, String> {
    let row = recipe.row_tag(tag);
    let version = store.kb_version()?;
    if let Some(hit) = hot_cache_lookup(store.root(), &row, version) {
        return Ok(HotAnswer::Complete(hit, HotSource::Memory));
    }
    if let Some((built, entries)) = store.with_db(|db| memb_embed::read_hot_set(db, &row))? {
        if built == version {
            let hot = std::sync::Arc::new(entries);
            hot_cache_store(store.root(), &row, version, hot.clone());
            return Ok(HotAnswer::Complete(hot, HotSource::Disk));
        }
    }
    let nodes = store.load_all_nodes()?;
    let indexed = indexed_nodes(&nodes, recipe);
    let active: Vec<&Node> = indexed.iter().map(|c| c.as_ref()).collect();
    let keys: Vec<[u8; 32]> = active
        .iter()
        .map(|n| memb_embed::document_key(tag, &n.title, &n.desc))
        .collect();
    let cached = store
        .with_db(|db| memb_embed::get_document_vectors(db, &keys))
        .unwrap_or_default();
    if cached.len() >= active.len() && keys.iter().all(|k| cached.contains_key(k)) {
        // Nothing to embed (a node was retracted, or reworded to text that is already cached):
        // assembling the set embeds nothing, so the embedder is never called.
        return match hot_set_batch_with(store, tag, recipe, |_| None)? {
            Some((hot, source)) => Ok(HotAnswer::Complete(hot, source)),
            None => Err("the hot set could not be assembled from cached vectors".into()),
        };
    }
    let mut entries: Vec<(u64, QuantizedVec)> = Vec::with_capacity(active.len());
    let mut stale: Vec<(u64, [u8; 32])> = Vec::new();
    for (node, key) in active.iter().zip(&keys) {
        match cached.get(key) {
            Some(v) => entries.push((node.id, v.clone())),
            None => {
                // Under the edge recipe a node whose text gained edge words still has the vector
                // of its plain text: use it until the current one exists.
                if let Some(plain) = nodes.get(&node.id).filter(|p| p.desc != node.desc) {
                    stale.push((
                        node.id,
                        memb_embed::document_key(tag, &plain.title, &plain.desc),
                    ));
                }
            }
        }
    }
    let embedded = entries.len();
    if !stale.is_empty() {
        let plain_keys: Vec<[u8; 32]> = stale.iter().map(|(_, k)| *k).collect();
        let older = store
            .with_db(|db| memb_embed::get_document_vectors(db, &plain_keys))
            .unwrap_or_default();
        for (id, k) in stale {
            if let Some(v) = older.get(&k) {
                entries.push((id, v.clone()));
            }
        }
    }
    let total = active.len();
    let mut building = build_in_progress(store.root(), &row);
    if !building && BACKGROUND_BUILD.load(std::sync::atomic::Ordering::Relaxed) {
        let key = (store.root().to_path_buf(), row.clone());
        let started = builds_in_progress()
            .lock()
            .map(|mut b| b.insert(key.clone()))
            .unwrap_or(false);
        if started {
            building = true;
            let (store, tag) = (store.clone(), tag.to_owned());
            std::thread::spawn(move || {
                struct Done((std::path::PathBuf, String));
                impl Drop for Done {
                    fn drop(&mut self) {
                        if let Ok(mut b) = builds_in_progress().lock() {
                            b.remove(&self.0);
                        }
                    }
                }
                let _done = Done(key);
                let _ = hot_set_batch_with(&store, &tag, recipe, |nodes| embed_docs(nodes));
            });
        }
    }
    Ok(HotAnswer::Partial {
        vectors: std::sync::Arc::new(entries),
        embedded,
        total,
        building,
    })
}

fn search_with_gemma(
    store: &Store,
    query: &str,
    directory: std::path::PathBuf,
) -> Result<Vec<Node>, String> {
    // An unsupported MEMB_EMBED_MRL_DIM or a failed embedding degrades to lexical search.
    let Ok(mrl) = memb_embed::mrl_dim_from_env() else {
        return lexical_fallback(store, query);
    };
    let (tag, q) = match gemma_embed(&directory, query, true).and_then(|(tag, v)| {
        Ok((
            memb_embed::mrl_tag(&tag, mrl),
            memb_embed::apply_mrl(v, mrl)?,
        ))
    }) {
        Ok((tag, v)) => (tag, QuantizedVec::from_f32(&v)),
        Err(_) => return lexical_fallback(store, query),
    };
    let embed: NodeEmbedder = {
        let (tag, width) = (tag.clone(), q.data.len());
        std::sync::Arc::new(move |nodes: &[&Node]| {
            nodes
                .iter()
                .map(|node| {
                    let (doc_tag, v) = gemma_embed(
                        &directory,
                        &memb_embed::document_text(&node.title, &node.desc),
                        false,
                    )
                    .ok()?;
                    let v = memb_embed::apply_mrl(v, mrl).ok()?;
                    (memb_embed::mrl_tag(&doc_tag, mrl) == tag && v.len() == width)
                        .then(|| QuantizedVec::from_f32(&v))
                })
                .collect()
        })
    };
    search_with_index(
        store,
        query,
        &q,
        Backend::Gemma,
        hot_set_nowait_with(store, &tag, TextRecipe::from_env(), embed)?,
    )
}

/// Embeds a list of nodes; `None` when any of them cannot be embedded.
type NodeEmbedder = std::sync::Arc<dyn Fn(&[&Node]) -> Option<Vec<QuantizedVec>> + Send + Sync>;

/// Ranks with whatever vectors exist: the complete set, or the cached part of one that is
/// still being built (the rest is found by lexical search until the build finishes).
fn search_with_index(
    store: &Store,
    query: &str,
    q: &QuantizedVec,
    backend: Backend,
    hot: HotAnswer,
) -> Result<Vec<Node>, String> {
    let index = match &hot {
        HotAnswer::Complete(index, _) => index,
        HotAnswer::Partial { vectors, .. } => vectors,
    };
    let cosine: std::collections::BTreeMap<u64, f32> =
        index.iter().map(|(id, v)| (*id, q.cosine(v))).collect();
    CLOSENESS.with(|c| {
        *c.borrow_mut() = Some(Closeness {
            backend,
            mean: cosine.values().sum::<f32>() / cosine.len().max(1) as f32,
            cosine,
        })
    });
    match hot {
        HotAnswer::Complete(index, _) => fuse(store, query, Some(q), &index, true, backend),
        HotAnswer::Partial {
            vectors: index,
            embedded,
            total,
            ..
        } => {
            // Some nodes have no vector under the current recipe yet (T069).
            if embedded < total {
                raise(|s| s.embed_pending = true);
            }
            fuse(store, query, Some(q), &index, true, backend)
        }
    }
}

/// The tag of vectors made by a loopback server: the model identity, the prompt format
/// (so vectors made without the EmbeddingGemma prefixes are never reused) and the truncation.
pub fn server_tag(model: &str, mrl: Option<usize>) -> String {
    memb_embed::mrl_tag(&format!("{model}|prompt:gemma-v1"), mrl)
}

fn search_with_server(
    store: &Store,
    query: &str,
    port: u16,
    model: Option<&str>,
) -> Result<Vec<Node>, String> {
    let Ok(mrl) = memb_embed::mrl_dim_from_env() else {
        return lexical_fallback(store, query);
    };
    // Without a stable model identity a vector cannot be tagged or cached, and embedding
    // every node on every query is not an option: lexical search only.
    let Some(model) = model else {
        return hybrid_search(store, query, None, &[]);
    };
    let tag = server_tag(model, mrl);
    let cache = query_cache();
    let key = format!("{port}:{tag}:{}:{query}", query.len());
    let cached = cache.lock().ok().and_then(|mut c| c.get(&key).cloned());
    let query_vec = match cached
        .or_else(|| memb_embed::local_embedding(port, &memb_embed::server_query_text(query)).ok())
    {
        Some(v) => v,
        None => return lexical_fallback(store, query),
    };
    if let Ok(mut c) = cache.lock() {
        c.insert(key, query_vec.clone());
    }
    let width = query_vec.data.len();
    let embed: NodeEmbedder = std::sync::Arc::new(move |nodes: &[&Node]| {
        nodes
            .iter()
            .map(|node| {
                memb_embed::local_embedding(
                    port,
                    &memb_embed::server_document_text(&node.title, &node.desc),
                )
                .ok()
                .filter(|v| v.data.len() == width)
            })
            .collect()
    });
    search_with_index(
        store,
        query,
        &query_vec,
        Backend::Loopback,
        hot_set_nowait_with(store, &tag, TextRecipe::from_env(), embed)?,
    )
}

/// Hybrid retrieval combining lexical ranking + quantized vector scan by weighted score (`FusionParams`) + 1-hop graph expansion.
/// Gracefully degrades to pure lexical search when `query_vec` is None (e.g. llama-server unavailable).
/// `hot_index` may hold nodes that are no longer active; they are filtered out here.
pub fn hybrid_search(
    store: &Store,
    query: &str,
    query_vec: Option<&QuantizedVec>,
    hot_index: &[(u64, QuantizedVec)],
) -> Result<Vec<Node>, String> {
    fuse(store, query, query_vec, hot_index, false, Backend::Other)
}

/// Nodes a search starts from (before one-hop expansion) when `MEMB_RETRIEVAL_TOP_K` is unset.
pub const DEFAULT_TOP_K: usize = 5;
/// The embedding backend a vector score came from: cosine ranges differ per model, so the
/// default score floor is chosen per backend (T032, T045).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// The local EmbeddingGemma model (in this process or through the shared service).
    Gemma,
    /// Snowflake `AI_EMBED`.
    Snowflake,
    /// A loopback llama-server.
    Loopback,
    /// Vectors handed in by a library caller: nothing is known about their scores.
    Other,
}

/// A vector match scoring at or below this cosine is dropped for a backend that was
/// measured with the `injection_floor_sweep` benches. EmbeddingGemma q4 at 256 dimensions:
/// unrelated nodes score about 0.6 there, so the older 0.25 filtered nothing
/// (evidence/t032-injection-floor.md).
pub const GEMMA_SCORE_FLOOR: f32 = 0.60;
/// Snowflake `AI_EMBED` (snowflake-arctic-embed-m-v1.5, 768-wide i8) scores much lower than
/// the local model: right nodes 0.239 to 0.577, the best off-topic match 0.260, so a floor of
/// 0.60 would drop every vector hit (hybrid recall@5 falls from 1.00 to 0.63). 0.25 keeps 29 of
/// 30 right nodes and lets 1 of 12 off-topic questions through (evidence/t045-score-floor-per-backend.md).
pub const SNOWFLAKE_SCORE_FLOOR: f32 = 0.25;
/// A loopback llama-server (EmbeddingGemma 300M Q8_0, `--embedding --pooling mean`): right
/// nodes 0.206 to 0.657 and the best off-topic match 0.166 at 768 wide, right nodes 0.313 to 0.690
/// and the best off-topic match 0.296 at 256 wide; 0.25 keeps 29 and 30 of 30 right nodes and gives
/// hybrid recall@5 1.00 and 0.97 (evidence/t045-score-floor-per-backend.md).
pub const LOOPBACK_SCORE_FLOOR: f32 = 0.25;
/// The floor for a backend whose scores were not measured: permissive on purpose, so an
/// unmeasured backend can never lose all its vector hits to a floor tuned for another model.
pub const UNMEASURED_SCORE_FLOOR: f32 = 0.25;

/// The score floor used for `backend` when `[retrieval] score_floor` / `MEMB_RETRIEVAL_SCORE_FLOOR`
/// does not set one.
pub fn default_score_floor(backend: Backend) -> f32 {
    match backend {
        Backend::Gemma => GEMMA_SCORE_FLOOR,
        Backend::Snowflake => SNOWFLAKE_SCORE_FLOOR,
        Backend::Loopback => LOOPBACK_SCORE_FLOOR,
        Backend::Other => UNMEASURED_SCORE_FLOOR,
    }
}

/// `(top_k, score floor)` for a search that used `backend`: from the environment (`memb`
/// fills it from `[retrieval]` in config.toml; an unset or invalid value means the default,
/// and the default floor depends on the backend).
pub fn retrieval_params(backend: Backend) -> (usize, f32) {
    parse_params(
        std::env::var("MEMB_RETRIEVAL_TOP_K").ok().as_deref(),
        std::env::var("MEMB_RETRIEVAL_SCORE_FLOOR").ok().as_deref(),
        backend,
    )
}

fn parse_params(top_k: Option<&str>, floor: Option<&str>, backend: Backend) -> (usize, f32) {
    let top_k = top_k
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|k| (1..=20).contains(k))
        .unwrap_or(DEFAULT_TOP_K);
    let floor = floor
        .and_then(|v| v.parse::<f32>().ok())
        .filter(|f| (-1.0..=1.0).contains(f))
        .unwrap_or_else(|| default_score_floor(backend));
    (top_k, floor)
}

/// `index_is_active`: every id in `hot_index` is an active node (a hot set is built from
/// active nodes at the current version), so no node needs to be read to check it.
fn fuse(
    store: &Store,
    query: &str,
    query_vec: Option<&QuantizedVec>,
    hot_index: &[(u64, QuantizedVec)],
    index_is_active: bool,
    backend: Backend,
) -> Result<Vec<Node>, String> {
    let (top_k, floor) = retrieval_params(backend);
    let edges = EdgeSearch::from_env();
    if edges.is_active() {
        return fuse_edges(
            store,
            query,
            query_vec,
            hot_index,
            top_k,
            floor,
            &FusionParams::default(),
            &edges,
        );
    }
    fuse_with(
        store,
        query,
        query_vec,
        hot_index,
        index_is_active,
        top_k,
        floor,
    )
}

/// `hybrid_search_with` with the edge layers of `edges` (T067): the keyword search also sees
/// the words of each node's own out-edges, candidates are boosted along the arrows, and the
/// slots after the seeds are filled from edge neighbours. `EdgeSearch::off()` is exactly
/// `hybrid_search_with`. For benchmarks and tuning; the product reads `EdgeSearch::from_env()`.
#[allow(clippy::too_many_arguments)]
pub fn hybrid_search_edges(
    store: &Store,
    query: &str,
    query_vec: Option<&QuantizedVec>,
    hot_index: &[(u64, QuantizedVec)],
    top_k: usize,
    floor: f32,
    params: &FusionParams,
    edges: &EdgeSearch,
) -> Result<Vec<Node>, String> {
    if edges.is_active() {
        fuse_edges(
            store, query, query_vec, hot_index, top_k, floor, params, edges,
        )
    } else {
        fuse_with_params(
            store, query, query_vec, hot_index, false, top_k, floor, params,
        )
    }
}

/// The search with edges: the same lexical and vector candidates and fusion as `fuse_with_params`,
/// then the layers of `edges::select`. Every node is read once and shared by the keyword search,
/// the adjacency and the listing.
#[allow(clippy::too_many_arguments)]
fn fuse_edges(
    store: &Store,
    query: &str,
    query_vec: Option<&QuantizedVec>,
    hot_index: &[(u64, QuantizedVec)],
    top_k: usize,
    floor: f32,
    params: &FusionParams,
    es: &EdgeSearch,
) -> Result<Vec<Node>, String> {
    // Version first, nodes second (see `edges::adjacency`).
    let version = store.kb_version().ok();
    let all = store.load_all_nodes()?;
    let mentions = es.text.then(|| edges::mention_map(&all));
    let filter = active_filter();
    let passes = |id: &u64| {
        filter
            .as_ref()
            .is_none_or(|f| all.get(id).is_some_and(|n| f.matches(n)))
    };
    let mut lexical = Store::lexical_scored_in(
        &all,
        query,
        if filter.is_some() {
            all.len().max(10)
        } else {
            10
        },
        mentions.as_ref(),
    )?;
    if filter.is_some() {
        lexical.retain(|(id, _)| passes(id));
        lexical.truncate(10);
    }
    let is_active = |id: &u64| {
        all.get(id)
            .is_some_and(|n| n.status == memb_core::NodeStatus::Active)
            && passes(id)
    };
    let mut vectors: Vec<(u64, f32)> = Vec::new();
    let mut base: std::collections::BTreeMap<u64, f64> = match query_vec {
        Some(qv) => {
            let mut vec_scored: Vec<(f32, u64)> = hot_index
                .iter()
                .filter(|(id, _)| is_active(id))
                .map(|(id, nv)| (qv.cosine(nv), *id))
                .filter(|(s, _)| *s > floor)
                .collect();
            vec_scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            vec_scored.truncate(10);
            vectors = vec_scored.into_iter().map(|(s, id)| (id, s)).collect();
            fuse_scores(&lexical, &vectors, floor, params)
        }
        // No vectors: the keyword hits are the candidates, as in the search without edges.
        None => lexical.iter().copied().collect(),
    };
    prefer_project(&all, &mut base, params);
    let mut all = all;
    let adj = match &filter {
        Some(f) if !f.seen.is_empty() => {
            all.retain(|_, n| !f.saw(n));
            // Not the arrows of the whole graph, so it must not be kept for another search.
            edges::adjacency(store, &all, None)
        }
        _ => edges::adjacency(store, &all, version),
    };
    // The scores the ranking used: with the boost, what arrows from other candidates passed on.
    let ranked = if es.boost > 0.0 {
        edges::boosted(&base, &adj, es.boost)
    } else {
        edges::rank(&base)
    };
    set_trace(trace_of(
        &lexical,
        &vectors,
        &ranked,
        query_vec.map(|_| params.min_lex_score),
    ));
    let (nodes, caps) = edges::select_report(&all, &adj, &base, es, top_k);
    raise(|s| {
        s.edges_capped |= caps.edges;
        s.claims_capped |= caps.claims;
    });
    Ok(nodes)
}

/// How the lexical list, the vector list and the graph edges are combined into one ranking.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FusionParams {
    /// Weight of the vector list: a vector match counts by how far its cosine is above the floor.
    pub vec_weight: f64,
    /// Weight of the lexical list: a keyword match counts by its score between 0 and 1.
    pub lex_weight: f64,
    /// A lexical hit scoring below this is ignored (weak keyword overlap is noise next to a
    /// vector match; a question quoting a node's own words scores high).
    pub min_lex_score: f64,
    /// Fraction of a candidate's score passed to each node one edge away (a claim's parent
    /// knowledge node, a knowledge node's claims); 0 turns the graph off.
    pub graph_weight: f64,
    /// Whether a node that is not a candidate itself may enter the ranking through the graph.
    pub graph_adds_nodes: bool,
    /// How much the score of a memory about the project of the working folder grows (a share).
    pub project_bonus: f64,
}

impl Default for FusionParams {
    fn default() -> Self {
        FusionParams {
            vec_weight: 1.0,
            lex_weight: 0.6,
            min_lex_score: 0.5,
            graph_weight: 0.0,
            graph_adds_nodes: false,
            project_bonus: PROJECT_BONUS,
        }
    }
}

/// The candidates about the project of the working folder count a little more, so that they come
/// first among those that match about as well. No candidate is added.
fn prefer_project(
    all: &std::collections::BTreeMap<u64, Node>,
    scores: &mut std::collections::BTreeMap<u64, f64>,
    params: &FusionParams,
) {
    if params.project_bonus > 0.0 && !scores.is_empty() {
        if let Some(project) = project::current() {
            project::lift(scores, &project.members(all), params.project_bonus);
        }
    }
}

/// Combines a scored lexical list (scores 0..1) and a scored vector list (cosines above the
/// floor), both best first, into one score per candidate.
pub fn fuse_scores(
    lexical: &[(u64, f64)],
    vectors: &[(u64, f32)],
    floor: f32,
    p: &FusionParams,
) -> std::collections::BTreeMap<u64, f64> {
    let mut scores: std::collections::BTreeMap<u64, f64> = std::collections::BTreeMap::new();
    for (id, score) in lexical.iter().filter(|(_, s)| *s >= p.min_lex_score) {
        *scores.entry(*id).or_default() += p.lex_weight * score;
    }
    for (id, cosine) in vectors {
        *scores.entry(*id).or_default() += p.vec_weight * f64::from((cosine - floor).max(0.0))
            / f64::from((1.0 - floor).max(0.05));
    }
    scores
}

/// Passes `graph_weight` of each candidate's score to its neighbours, so a node whose claims
/// (or whose knowledge node) also matched ranks above one that matched alone. Best first,
/// ties by id.
pub fn apply_graph(
    base: &std::collections::BTreeMap<u64, f64>,
    neighbors: &std::collections::BTreeMap<u64, Vec<u64>>,
    p: &FusionParams,
) -> Vec<(u64, f64)> {
    let mut total = base.clone();
    if p.graph_weight > 0.0 {
        for (id, score) in base {
            for near in neighbors.get(id).into_iter().flatten() {
                if p.graph_adds_nodes || base.contains_key(near) {
                    *total.entry(*near).or_default() += p.graph_weight * score;
                }
            }
        }
    }
    let mut ranked: Vec<(u64, f64)> = total.into_iter().collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ranked
}

fn fuse_with(
    store: &Store,
    query: &str,
    query_vec: Option<&QuantizedVec>,
    hot_index: &[(u64, QuantizedVec)],
    index_is_active: bool,
    top_k: usize,
    floor: f32,
) -> Result<Vec<Node>, String> {
    fuse_with_params(
        store,
        query,
        query_vec,
        hot_index,
        index_is_active,
        top_k,
        floor,
        &FusionParams::default(),
    )
}

/// `hybrid_search` with every knob given: the seeds are the `top_k` best nodes by
/// `FusionParams`, then one-hop expansion adds their context. For benchmarks and tuning.
pub fn hybrid_search_with(
    store: &Store,
    query: &str,
    query_vec: Option<&QuantizedVec>,
    hot_index: &[(u64, QuantizedVec)],
    top_k: usize,
    floor: f32,
    params: &FusionParams,
) -> Result<Vec<Node>, String> {
    fuse_with_params(
        store, query, query_vec, hot_index, false, top_k, floor, params,
    )
}

#[allow(clippy::too_many_arguments)]
fn fuse_with_params(
    store: &Store,
    query: &str,
    query_vec: Option<&QuantizedVec>,
    hot_index: &[(u64, QuantizedVec)],
    index_is_active: bool,
    top_k: usize,
    floor: f32,
    params: &FusionParams,
) -> Result<Vec<Node>, String> {
    let filter = active_filter();
    let filter_nodes = if filter.is_some() {
        Some(store.load_all_nodes()?)
    } else {
        None
    };
    let passes = |id: &u64| match (&filter, &filter_nodes) {
        (Some(f), Some(all)) => all.get(id).is_some_and(|n| f.matches(n)),
        _ => true,
    };
    let mut lexical = store
        .search_lexical_scored(query, filter_nodes.as_ref().map_or(10, |a| a.len().max(10)))?;
    if filter.is_some() {
        lexical.retain(|(id, _)| passes(id));
        lexical.truncate(10);
    }
    let fused_seeds: Vec<u64> = if let Some(qv) = query_vec {
        let all = if index_is_active {
            None
        } else {
            Some(store.load_all_nodes()?)
        };
        let mut vec_scored: Vec<(f32, u64)> = hot_index
            .iter()
            .filter(|(id, _)| {
                all.as_ref().is_none_or(|all| {
                    all.get(id)
                        .is_some_and(|n| n.status == memb_core::NodeStatus::Active)
                })
            })
            .filter(|(id, _)| passes(id))
            .map(|(id, nv)| (qv.cosine(nv), *id))
            .filter(|(s, _)| *s > floor)
            .collect();
        vec_scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        vec_scored.truncate(10);
        // A node retracted after the hot set was built must not take a seed slot.
        let vectors: Vec<(u64, f32)> = if index_is_active {
            let ids: Vec<u64> = vec_scored.iter().map(|(_, id)| *id).collect();
            let active: std::collections::BTreeSet<u64> =
                store.filter_active(&ids)?.into_iter().collect();
            vec_scored
                .into_iter()
                .filter(|(_, id)| active.contains(id))
                .map(|(s, id)| (id, s))
                .collect()
        } else {
            vec_scored.into_iter().map(|(s, id)| (id, s)).collect()
        };
        let mut base = fuse_scores(&lexical, &vectors, floor, params);
        if project::current().is_some() {
            prefer_project(&store.load_all_nodes()?, &mut base, params);
        }
        let ids: Vec<u64> = base.keys().copied().collect();
        let neighbors = if params.graph_weight > 0.0 {
            store.graph_neighbors(&ids)?
        } else {
            Default::default()
        };
        let ranked = apply_graph(&base, &neighbors, params);
        set_trace(trace_of(
            &lexical,
            &vectors,
            &ranked,
            Some(params.min_lex_score),
        ));
        ranked.into_iter().take(top_k).map(|(id, _)| id).collect()
    } else {
        let mut base = lexical.iter().copied().collect();
        if project::current().is_some() {
            prefer_project(&store.load_all_nodes()?, &mut base, params);
        }
        let ranked = edges::rank(&base);
        set_trace(trace_of(&lexical, &[], &ranked, None));
        ranked.into_iter().take(top_k).map(|(id, _)| id).collect()
    };
    // What was seen takes no place from what is new.
    let most = 8.max(top_k);
    let seen = filter.as_ref().map_or(0, |f| f.seen.len());
    let (mut nodes, caps) = store.expand_one_hop_capped(&fused_seeds, most + seen)?;
    if let Some(f) = &filter {
        nodes.retain(|n| !f.saw(n));
    }
    nodes.truncate(most);
    raise(|s| {
        s.edges_capped |= caps.edges;
        s.claims_capped |= caps.claims;
    });
    Ok(nodes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use memb_core::{Draft, Form};
    use std::collections::BTreeMap;

    #[test]
    fn a_panicking_search_does_not_leave_its_filter_on_the_thread() {
        let filter = Filter {
            form: Some("fact".into()),
            ..Filter::default()
        };
        assert!(active_filter().is_none());
        let seen = with_filter(&filter, active_filter);
        assert_eq!(seen, Some(filter.clone()));
        assert!(active_filter().is_none(), "cleared after a normal end");
        let caught = std::panic::catch_unwind(|| {
            with_filter(&filter, || -> () { panic!("search blew up") })
        });
        assert!(caught.is_err());
        assert!(active_filter().is_none(), "cleared after a panic");
    }

    #[test]
    fn a_weak_keyword_hit_cannot_outvote_a_confident_vector_match_but_a_strong_one_can() {
        let p = FusionParams::default();
        let floor = 0.60;
        let vectors = [(1u64, 0.85f32), (2, 0.66)];
        // Weak lexical overlap (below the gate) on node 3 is ignored; a strong one lifts node 3
        // above the weaker vector match but not above the confident one.
        let weak = fuse_scores(&[(3, 0.3)], &vectors, floor, &p);
        assert!(!weak.contains_key(&3), "below the gate: ignored");
        let strong = fuse_scores(&[(3, 0.9)], &vectors, floor, &p);
        assert!(
            strong[&3] > strong[&2] && strong[&3] < strong[&1],
            "{strong:?}"
        );
        // With no vectors (no backend) a lexical hit above the gate still ranks.
        assert!(fuse_scores(&[(3, 0.9)], &[], floor, &p).contains_key(&3));
        // A vector at or below the floor contributes nothing.
        assert_eq!(fuse_scores(&[], &[(4, 0.55)], floor, &p)[&4], 0.0);
    }

    /// What the conversation holds already takes no place, neither as a match nor as a neighbour.
    #[test]
    fn what_was_seen_makes_room_for_the_next_match() {
        let dir = std::env::temp_dir().join(format!("memb-rag-seen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::open(&dir).unwrap();
        let add = |title: String, form: Form, to: Option<u64>| {
            let edges = to.map(memb_core::EdgeSpec::to).into_iter().collect();
            let draft = Draft {
                title,
                desc: "Where the ferry timetable is kept.".into(),
                form,
                edges,
                properties: BTreeMap::new(),
            };
            store.remember(draft).unwrap()
        };
        let topic = add("Harbour".into(), Form::Topic, None);
        let facts: Vec<Node> = (0..14)
            .map(|i| add(format!("Ferry timetable {i}"), Form::Fact, Some(topic.id)))
            .collect();
        let question = "the ferry timetable ".repeat(8);
        let seen: BTreeMap<u64, u64> = facts[..12]
            .iter()
            .map(|n| (n.id, n.updated_at_ms))
            .collect();
        let ids = |r: &Recalled| r.nodes.iter().map(|n| n.id).collect::<Vec<_>>();
        let search = |seen: &BTreeMap<u64, u64>| {
            let filter = Filter {
                seen: seen.clone(),
                ..Filter::default()
            };
            let found = with_filter(&filter, || hybrid_search(&store, &question, None, &[]));
            let nodes = found.unwrap();
            Recalled {
                nodes,
                ..Recalled::default()
            }
        };
        let fresh = ids(&search(&seen));
        assert!(fresh.contains(&facts[12].id) && fresh.contains(&facts[13].id));
        assert!(fresh.iter().all(|id| !seen.contains_key(id)), "{fresh:?}");
        // Changed since it was seen: new again.
        let mut older = seen.clone();
        older.insert(facts[0].id, facts[0].updated_at_ms - 1);
        assert!(ids(&search(&older)).contains(&facts[0].id));
        // The next search of the process still has every arrow.
        assert!(ids(&search(&BTreeMap::new())).len() >= 5);
        // Lessons of another project take no place and do not count as shown before; a general one
        // is found like anything else.
        let facts_of = |r: &Recalled| r.nodes.iter().filter(|n| n.form == Form::Fact).count();
        let before = recall(&store, &question, &BTreeMap::new()).unwrap();
        let lesson = |i: usize, projects: &[&str]| {
            let props = serde_json::json!({"when": "Reading the ferry timetable", "aim": "On time", "projects": projects});
            let draft = Draft {
                title: format!("Ferry timetable {i}"),
                desc: "Read the ferry timetable first.".into(),
                form: Form::Lesson,
                edges: vec![memb_core::EdgeSpec::to(topic.id)],
                properties: serde_json::from_value(props).unwrap(),
            };
            store.remember(draft).unwrap().id
        };
        (20..26).for_each(|i| {
            lesson(i, &["dock"]);
        });
        let after = recall(&store, &question, &BTreeMap::new()).unwrap();
        assert!(facts_of(&before) >= 5, "{before:?}");
        assert_eq!(facts_of(&after), facts_of(&before));
        assert_eq!(after.already, 0);
        assert!(after.nodes.iter().all(|n| n.form != Form::Lesson));
        let general = lesson(30, &[]);
        let filter: BTreeMap<u64, u64> = facts.iter().map(|n| (n.id, n.updated_at_ms)).collect();
        assert!(ids(&recall(&store, &question, &filter).unwrap()).contains(&general));
        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// What is about another project takes no place from what is about this one, and counts as
    /// neither found nor shown before.
    #[test]
    fn recall_leaves_other_projects_out_until_they_are_named() {
        let dir = std::env::temp_dir().join(format!("memb-rag-away-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::open(&dir).unwrap();
        let add = |i: usize, project: &str| {
            let projects = ("projects".to_owned(), serde_json::json!([project]));
            let draft = Draft {
                title: format!("Tide table {i}"),
                desc: "Where the tide table is kept.".into(),
                form: Form::Topic,
                edges: vec![],
                properties: BTreeMap::from([projects]),
            };
            store.remember(draft).unwrap().id
        };
        let there: Vec<u64> = (0..12).map(|i| add(i, "saltMarsh")).collect();
        let ours = add(12, "dockYard");
        let ask = |prompt: &str, folder: Option<&str>| {
            let here = folder.and_then(|f| project::Project::of(&dir.join(f)));
            let found = recall_in(&store, prompt, &BTreeMap::new(), here).unwrap();
            assert_eq!(found.already, 0);
            found.nodes.iter().map(|n| n.id).collect::<Vec<_>>()
        };
        let prompt = "where is the tide table kept ".repeat(4);
        assert_eq!(ask(&prompt, Some("dockYard")), [ours]);
        let named = ask(&format!("for salt marsh: {prompt}"), Some("dockYard"));
        assert!(named.iter().any(|id| there.contains(id)), "{named:?}");
        // Not named: their topics are pointed to, the memory that matched beside its topic.
        let here = || project::Project::of(&dir.join("dockYard"));
        let hints = |seen: &BTreeMap<u64, u64>, prompt: &str| {
            let found = recall_in(&store, prompt, seen, here()).unwrap().hints;
            let ids = found.iter().map(|h| (h.topic.id, h.because.clone()));
            ids.collect::<Vec<_>>()
        };
        let two = hints(&BTreeMap::new(), &prompt);
        assert_eq!(two.len(), MOST_HINTS);
        assert!(two
            .iter()
            .all(|(id, why)| there.contains(id) && why.is_none()));
        // Once in a conversation, and not when the project is named or is this one.
        let shown = there.iter().map(|id| (*id, u64::MAX)).collect();
        assert_eq!(hints(&shown, &prompt), []);
        assert_eq!(
            hints(&BTreeMap::new(), &format!("for salt marsh: {prompt}")),
            []
        );
        let under = |form: Form, title: &str, to: u64| {
            let draft = Draft {
                title: title.into(),
                desc: title.into(),
                form,
                edges: vec![memb_core::EdgeSpec::to(to)],
                properties: BTreeMap::new(),
            };
            store.remember(draft).unwrap().id
        };
        let fact = under(Form::Fact, "Nothing alike at all", there[3]);
        under(Form::Claim, "Buoys glow green after midnight", fact);
        let buoys = "which buoys glow green after midnight and who has to look after them when the wind turns to the north again";
        let why = Some("Buoys glow green after midnight".to_string());
        assert_eq!(hints(&BTreeMap::new(), buoys), [(there[3], why)]);
        // Without a project nobody can say what is another one.
        assert!(ask(&prompt, None).iter().any(|id| there.contains(id)));
        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The search as it ships (edges on), not only the plain one beside it.
    #[test]
    fn the_default_search_prefers_the_project_of_the_working_folder() {
        let dir = std::env::temp_dir().join(format!("memb-rag-bonus-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::open(&dir).unwrap();
        let add = |title: &str, desc: &str, project: &str| {
            let projects = ("projects".to_owned(), serde_json::json!([project]));
            let draft = Draft {
                title: title.into(),
                desc: desc.into(),
                form: Form::Topic,
                edges: vec![],
                properties: BTreeMap::from([projects]),
            };
            store.remember(draft).unwrap().id
        };
        let same = "Where the ferry timetable is kept.";
        let a = add("Ferry timetable one", same, "bonusville");
        let b = add("Ferry timetable two", same, "harbourton");
        add("Nothing alike", "Something else.", "bonusville");
        let v = |x: f32, y: f32| QuantizedVec::from_f32(&[x, y]);
        let index = [(a, v(1.0, 0.0)), (b, v(1.0, 0.0))];
        let q = v(1.0, 0.0);
        for (folder, best) in [("bonusville", a), ("harbourton", b)] {
            project::work_in(Some(&dir.join(folder)));
            for query in [Some(&q), None] {
                let found = hybrid_search(&store, "ferry timetable", query, &index).unwrap();
                let ids: Vec<u64> = found.iter().map(|n| n.id).collect();
                assert_eq!((ids.len(), ids[0]), (2, best), "{folder}: {ids:?}");
            }
        }
        project::work_in(None);
        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn graph_scoring_is_off_by_default_and_only_adds_nodes_when_asked() {
        use std::collections::BTreeMap;
        let base: BTreeMap<u64, f64> = [(1, 0.5), (2, 0.4)].into_iter().collect();
        let near: BTreeMap<u64, Vec<u64>> = [(1, vec![2, 9])].into_iter().collect();
        let off = FusionParams::default();
        assert_eq!(
            off.graph_weight, 0.0,
            "measured: graph scoring lowered recall@1 (evidence/t039-hybrid-fusion.md)"
        );
        assert_eq!(
            apply_graph(&base, &near, &off)
                .iter()
                .map(|(id, _)| *id)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
        let candidates_only = FusionParams {
            graph_weight: 0.5,
            ..off
        };
        let ranked = apply_graph(&base, &near, &candidates_only);
        assert_eq!(
            ranked.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            vec![2, 1],
            "9 is not a candidate; node 2 passed node 1"
        );
        assert!(
            (ranked[0].1 - 0.65).abs() < 1e-9,
            "node 2 got half of node 1's score: {ranked:?}"
        );
        let adds = FusionParams {
            graph_adds_nodes: true,
            ..candidates_only
        };
        assert!(apply_graph(&base, &near, &adds)
            .iter()
            .any(|(id, _)| *id == 9));
    }

    #[test]
    fn a_hook_gives_up_on_a_slow_service_far_sooner_than_the_hook_timeout() {
        let hook = call_deadline(StartMode::Kick);
        assert!(
            hook <= std::time::Duration::from_secs(5),
            "well inside the 10 s hook timeout"
        );
        assert!(
            call_deadline(StartMode::Wait) >= std::time::Duration::from_secs(60),
            "a search waits for the model to load"
        );
    }

    /// A real pipe service whose model "takes 6 s to load": a hook (kick mode) must give up
    /// after its 4.5 s deadline and then skip the service at once, while a search (wait mode)
    /// gets the answer.
    #[test]
    fn a_slow_service_makes_a_hook_give_up_after_the_deadline_and_a_search_wait_for_the_answer() {
        use memb_embed::service::{call, serve, Request, Response};
        use std::time::{Duration, Instant};
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let name = format!("memb-rag-slow-{}-{nanos}", std::process::id());
        let slow = |request: Request| match request {
            Request::Embed { query, .. } => {
                std::thread::sleep(Duration::from_secs(6));
                Response {
                    ok: true,
                    tag: Some(if query { "slow|query" } else { "slow|doc" }.into()),
                    vector: Some(vec![1.0, 2.0]),
                    ..Response::default()
                }
            }
            _ => Response {
                ok: true,
                version: Some("test".into()),
                ..Response::default()
            },
        };
        let server = {
            let name = name.clone();
            std::thread::spawn(move || {
                serve(&name, std::sync::Arc::new(slow), Duration::from_secs(5))
            })
        };
        let mut up = false;
        for _ in 0..100 {
            if call(&name, &Request::Ping, Duration::from_secs(2)).is_ok() {
                up = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(up, "the test service came up");
        let config = |start| ServiceConfig {
            name: name.clone(),
            exe: std::path::PathBuf::from("not-started-by-this-test"),
            start,
        };

        SERVICE_GAVE_UP.store(false, std::sync::atomic::Ordering::Relaxed);
        let started = Instant::now();
        let first = service_embed(&config(StartMode::Kick), "hello", true);
        let first_took = started.elapsed();
        assert!(
            first.is_err(),
            "a hook does not wait for the slow service: {first:?}"
        );
        assert!(
            first_took >= Duration::from_millis(4300) && first_took < Duration::from_millis(5500),
            "it gave up at its 4.5 s deadline, took {first_took:?}"
        );

        let started = Instant::now();
        let second = service_embed(&config(StartMode::Kick), "world", false);
        assert!(second.is_err());
        assert!(
            started.elapsed() < Duration::from_millis(300),
            "after the first failure the rest of the hook skips the service, took {:?}",
            started.elapsed()
        );
        SERVICE_GAVE_UP.store(false, std::sync::atomic::Ordering::Relaxed);

        let started = Instant::now();
        let waited = service_embed(&config(StartMode::Wait), "hello", true)
            .expect("a search waits for the answer");
        assert_eq!(waited, ("slow|query".to_string(), vec![1.0, 2.0]));
        assert!(
            started.elapsed() >= Duration::from_millis(2900),
            "it really waited for the slow handler, took {:?}",
            started.elapsed()
        );
        drop(server);
    }

    /// The environment is process-wide: serialize the tests that change it.
    use crate::TEST_ENV as ENV;

    /// Waits until no background hot-set build is running in this process.
    fn wait_for_builds() {
        wait_for_builds_within(30);
    }

    fn wait_for_builds_within(seconds: u64) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
        while builds_in_progress()
            .lock()
            .map(|b| !b.is_empty())
            .unwrap_or(false)
        {
            assert!(
                std::time::Instant::now() < deadline,
                "a background build did not finish"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// A store with a topic and `n` knowledge nodes (`n + 1` active nodes).
    fn store_with_nodes(label: &str, n: usize) -> Store {
        let root = std::env::temp_dir().join(format!(
            "memb-rag-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let store = Store::open(&root).unwrap();
        let draft = |title: String, desc: String, form: Form, parents: Vec<u64>| Draft {
            title,
            desc,
            form,
            edges: memb_core::edges_to(&parents),
            properties: BTreeMap::new(),
        };
        let topic = store
            .remember(draft("topic".into(), "root".into(), Form::Topic, vec![]))
            .unwrap();
        for i in 0..n {
            store
                .remember(draft(
                    format!("node {i}"),
                    format!("description of node {i} about subject {}", i % 7),
                    Form::Fact,
                    vec![topic.id],
                ))
                .unwrap();
        }
        store
    }

    /// A node embedder that takes `delay` per node and counts the nodes it was asked for.
    fn slow_embedder(
        delay: std::time::Duration,
        count: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) -> NodeEmbedder {
        std::sync::Arc::new(move |nodes: &[&Node]| {
            let mut out = Vec::new();
            for n in nodes {
                std::thread::sleep(delay);
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                out.push(fake_vector(&memb_embed::document_text(&n.title, &n.desc)));
            }
            Some(out)
        })
    }

    #[test]
    fn index_health_compares_the_saved_sets_with_the_nodes_and_never_embeds() {
        let store = store_with_nodes("health", 3); // topic 1, facts 2 to 4
        let none = index_health(&store).unwrap();
        assert_eq!(
            (none.active, none.cached_vectors, none.rows.len()),
            (4, 0, 0)
        );
        assert!(
            !none.disagrees() && none.pending() == 4,
            "nothing built: everything is pending, nothing disagrees"
        );

        let version = store.kb_version().unwrap();
        let v = QuantizedVec::from_f32(&[1.0, 0.0]);
        // A set at the current version that lists the topic and two facts, and a node that is not active.
        let entries = vec![
            (1, v.clone()),
            (2, v.clone()),
            (3, v.clone()),
            (99, v.clone()),
        ];
        store
            .with_db(|db| memb_embed::write_hot_set(db, "m|2", version, &entries))
            .unwrap();
        // Document vectors for two of the four nodes (plain text recipe).
        let nodes = store.load_all_nodes().unwrap();
        let keys: Vec<([u8; 32], QuantizedVec)> = [1u64, 2]
            .iter()
            .map(|id| {
                (
                    memb_embed::document_key("m|2", &nodes[id].title, &nodes[id].desc),
                    v.clone(),
                )
            })
            .collect();
        store
            .with_db(|db| memb_embed::put_document_vectors(db, &keys))
            .unwrap();
        let h = index_health(&store).unwrap();
        assert_eq!(h.rows.len(), 1);
        let row = &h.rows[0];
        assert_eq!(
            (row.tag.as_str(), row.current, row.entries),
            ("m|2", true, 4)
        );
        assert_eq!(
            (row.orphans, row.missing, row.pending),
            (1, 1, 2),
            "99 is no active node, node 4 has no vector, two nodes have no saved document vector"
        );
        assert!(h.disagrees());
        assert_eq!((h.cached_vectors, h.pending()), (2, 2));

        // The same set one version behind is only behind: it never counts as a disagreement.
        store
            .with_db(|db| memb_embed::write_hot_set(db, "m|2", version - 1, &entries))
            .unwrap();
        let h = index_health(&store).unwrap();
        assert!(!h.rows[0].current && !h.disagrees());

        // A set under the edge recipe is read with that recipe's text: the tag suffix says which.
        store
            .with_db(|db| {
                memb_embed::write_hot_set(
                    db,
                    &TextRecipe::Edges.row_tag("m|2"),
                    version,
                    &entries[..3],
                )
            })
            .unwrap();
        let h = index_health(&store).unwrap();
        let edge_row = h.rows.iter().find(|r| r.tag.ends_with("|etext1")).unwrap();
        assert_eq!(
            (edge_row.current, edge_row.orphans, edge_row.missing),
            (true, 0, 1)
        );
        // The edge words change the facts' indexed text, so the plain vectors saved above do not count for them.
        assert!(
            edge_row.pending >= row.pending,
            "{} vs {}",
            edge_row.pending,
            row.pending
        );

        // Dropping the saved sets leaves the document vectors.
        assert_eq!(store.with_db(memb_embed::clear_hot_sets).unwrap(), 2);
        let h = index_health(&store).unwrap();
        assert_eq!((h.rows.len(), h.cached_vectors), (0, 2));
        assert_eq!(
            store.with_db(memb_embed::clear_hot_sets).unwrap(),
            0,
            "nothing left to drop"
        );
    }

    #[test]
    fn a_search_never_waits_for_the_vector_index_and_the_background_build_completes_it() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{Duration, Instant};
        let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let store = store_with_nodes("nowait", 40);
        let tag = "nowait-model|768";
        let count = std::sync::Arc::new(AtomicUsize::new(0));
        // 41 nodes at 150 ms each: a blocking build would take about 6 s, so a search that
        // returns within 2 s (generous: the machine may be busy) cannot have waited for it.
        let embed = slow_embedder(Duration::from_millis(150), count.clone());
        set_background_build(true);

        let started = Instant::now();
        let first = hot_set_nowait(&store, tag, embed.clone()).unwrap();
        let first_took = started.elapsed();
        // Wall-clock limits are unreliable on a busy machine, so the proof that the search did
        // not wait is the state at the moment it returned: the build is still running and most
        // nodes are not embedded yet (a search that waited would see all 41 done).
        assert!(
            count.load(Ordering::SeqCst) < 41,
            "the build had already finished when the search returned (took {first_took:?})"
        );
        assert!(
            build_in_progress(store.root(), tag),
            "the build runs in the background (took {first_took:?})"
        );
        assert!(
            first_took < Duration::from_secs(5),
            "the first search took far too long: {first_took:?}"
        );
        match first {
            HotAnswer::Partial {
                vectors,
                embedded,
                total,
                building,
            } => {
                assert_eq!((vectors.len(), embedded, total), (0, 0, 41));
                assert!(building, "the build runs in the background");
            }
            HotAnswer::Complete(..) => panic!("nothing was cached, the set cannot be complete yet"),
        }
        // A second search while the build runs neither waits nor starts a second build.
        let started = Instant::now();
        let again = hot_set_nowait(&store, tag, embed.clone()).unwrap();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(matches!(
            again,
            HotAnswer::Partial { .. } | HotAnswer::Complete(..)
        ));

        // Results improve once the build has finished: the complete set appears.
        let deadline = Instant::now() + Duration::from_secs(60);
        let complete = loop {
            match hot_set_nowait(&store, tag, embed.clone()).unwrap() {
                HotAnswer::Complete(hot, source) => break (hot, source),
                HotAnswer::Partial { .. } if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(100))
                }
                HotAnswer::Partial {
                    embedded, total, ..
                } => panic!("the build did not finish: {embedded} of {total}"),
            }
        };
        assert_eq!(complete.0.len(), 41);
        assert_eq!(
            count.load(Ordering::SeqCst),
            41,
            "every node was embedded exactly once, by one build"
        );
        // The set is saved before the build thread's in-progress flag is cleared, so a search can
        // see the complete set an instant before the flag drops: wait for the thread to end.
        wait_for_builds();
        assert!(!build_in_progress(store.root(), tag));
        set_background_build(false);
    }

    #[test]
    fn without_background_building_a_search_uses_cached_vectors_and_starts_no_build() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;
        let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
        set_background_build(false);
        let store = store_with_nodes("nobuild", 20);
        let tag = "nobuild-model|768";
        let count = std::sync::Arc::new(AtomicUsize::new(0));
        let embed = slow_embedder(Duration::from_millis(5), count.clone());
        // Part of the nodes are cached already (an earlier, interrupted build).
        let nodes = store.load_all_nodes().unwrap();
        let some: Vec<&Node> = nodes.values().take(8).collect();
        let keys: Vec<[u8; 32]> = some
            .iter()
            .map(|n| memb_embed::document_key(tag, &n.title, &n.desc))
            .collect();
        let vectors: Vec<QuantizedVec> = some
            .iter()
            .map(|n| fake_vector(&memb_embed::document_text(&n.title, &n.desc)))
            .collect();
        let entries: Vec<_> = keys.into_iter().zip(vectors).collect();
        store
            .with_db(|db| memb_embed::put_document_vectors(db, &entries))
            .unwrap();

        match hot_set_nowait(&store, tag, embed.clone()).unwrap() {
            HotAnswer::Partial {
                vectors,
                embedded,
                total,
                building,
            } => {
                assert_eq!(
                    (vectors.len(), embedded, total, building),
                    (8, 8, 21, false)
                );
            }
            HotAnswer::Complete(..) => panic!("13 nodes have no vector"),
        }
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(
            count.load(Ordering::SeqCst),
            0,
            "a hook or CLI search embeds nothing and starts nothing"
        );
        assert!(!build_in_progress(store.root(), tag));
    }

    #[test]
    fn an_interrupted_build_resumes_without_embedding_the_finished_nodes_again() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let store = store_with_nodes("resume", 40);
        let tag = "resume-model|768";
        // 41 nodes go out in chunks of 16, 16 and 9. The second chunk fails: the build stops there.
        let calls = AtomicUsize::new(0);
        let done = AtomicUsize::new(0);
        let interrupted = hot_set_batch(&store, tag, |nodes| {
            if calls.fetch_add(1, Ordering::SeqCst) == 1 {
                return None;
            }
            done.fetch_add(nodes.len(), Ordering::SeqCst);
            Some(
                nodes
                    .iter()
                    .map(|n| fake_vector(&memb_embed::document_text(&n.title, &n.desc)))
                    .collect(),
            )
        })
        .unwrap();
        assert!(
            interrupted.is_none(),
            "an embedding failure leaves no hot set"
        );
        assert_eq!(
            done.load(Ordering::SeqCst),
            HOT_CHUNK,
            "the first chunk was embedded and saved"
        );
        assert!(store
            .with_db(|db| memb_embed::read_hot_set(db, tag))
            .unwrap()
            .is_none());

        // The next build only embeds what is still missing.
        let again = AtomicUsize::new(0);
        let (hot, source) = hot_set_batch(&store, tag, |nodes| {
            again.fetch_add(nodes.len(), Ordering::SeqCst);
            Some(
                nodes
                    .iter()
                    .map(|n| fake_vector(&memb_embed::document_text(&n.title, &n.desc)))
                    .collect(),
            )
        })
        .unwrap()
        .unwrap();
        assert_eq!(hot.len(), 41);
        assert_eq!(
            source,
            HotSource::Rebuilt {
                embedded: 41 - HOT_CHUNK
            }
        );
        assert_eq!(
            again.load(Ordering::SeqCst),
            41 - HOT_CHUNK,
            "the finished nodes were not embedded again"
        );
    }

    fn fake_vector(text: &str) -> QuantizedVec {
        let mut x = text.bytes().fold(1469598103934665603u64, |h, b| {
            (h ^ b as u64).wrapping_mul(1099511628211)
        });
        let v: Vec<f32> = (0..768)
            .map(|_| {
                x = x
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                ((x >> 33) as f32 / (1u64 << 31) as f32) - 0.5
            })
            .collect();
        QuantizedVec::from_f32(&v)
    }

    #[test]
    fn the_hot_set_is_small_persistent_version_keyed_and_never_re_embeds_unchanged_nodes() {
        use memb_core::{Draft, Form, NodePatch};
        use std::collections::BTreeMap;
        use std::time::Instant;
        let root = std::env::temp_dir().join(format!(
            "memb-rag-hot-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let store = Store::open(&root).unwrap();
        let draft = |title: String, desc: String, form: Form, parents: Vec<u64>| Draft {
            title,
            desc,
            form,
            edges: memb_core::edges_to(&parents),
            properties: BTreeMap::new(),
        };
        let topic = store
            .remember(draft("topic".into(), "root".into(), Form::Topic, vec![]))
            .unwrap();
        let mut ids = vec![topic.id];
        for i in 0..300 {
            ids.push(
                store
                    .remember(draft(
                        format!("node {i}"),
                        format!("description of node {i} about subject {}", i % 37),
                        Form::Fact,
                        vec![topic.id],
                    ))
                    .unwrap()
                    .id,
            );
        }
        let tag = "test-model|768";
        let embedded = std::cell::Cell::new(0usize);
        let embed = |n: &Node| {
            embedded.set(embedded.get() + 1);
            Some(fake_vector(&memb_embed::document_text(&n.title, &n.desc)))
        };

        // First use builds the set: every active node is embedded once.
        let (hot, source) = hot_set(&store, tag, embed).unwrap().unwrap();
        assert_eq!(source, HotSource::Rebuilt { embedded: 301 });
        assert_eq!((hot.len(), embedded.get()), (301, 301));
        let bytes = memb_embed::hot_set_bytes(hot.len(), 768);
        eprintln!(
            "T023 hot set: {} nodes x 768 dims = {} bytes ({:.2} MB)",
            hot.len(),
            bytes,
            bytes as f64 / 1e6
        );
        assert!(bytes < 5_000_000, "{bytes}");
        // The persisted row is exactly that size plus its 16-byte header.
        let stored = store
            .with_db(|db| {
                let r = db.begin_read().map_err(|e| e.to_string())?;
                let t = r
                    .open_table(memb_embed::HOT_SET)
                    .map_err(|e| e.to_string())?;
                let v = t.get(tag).map_err(|e| e.to_string())?.unwrap();
                Ok(v.value().len())
            })
            .unwrap();
        assert_eq!(stored, 16 + bytes);

        // Unchanged knowledge base: answered from memory, no scan, no embedding.
        let scans = memb_store::full_scan_count();
        let started = Instant::now();
        for _ in 0..200 {
            let (_, source) = hot_set(&store, tag, embed).unwrap().unwrap();
            assert_eq!(source, HotSource::Memory);
        }
        let with_version_check = started.elapsed() / 200;
        let version = store.kb_version().unwrap();
        let started = Instant::now();
        for _ in 0..10_000 {
            assert!(hot_cache_lookup(store.root(), tag, version).is_some());
        }
        let lookup = started.elapsed() / 10_000;
        eprintln!("T023 cache hit: lookup {lookup:?}; with the version check (opens the database) {with_version_check:?}");
        assert!(lookup < std::time::Duration::from_millis(1), "{lookup:?}");
        assert_eq!(memb_store::full_scan_count(), scans, "a hit reads no nodes");
        assert_eq!(embedded.get(), 301);

        // After a restart (nothing in memory): read from the persisted row, still no scan or embedding.
        hot_cache().lock().unwrap().clear();
        let started = Instant::now();
        let (_, source) = hot_set(&store, tag, embed).unwrap().unwrap();
        eprintln!("T023 persisted hot set load: {:?}", started.elapsed());
        assert_eq!(source, HotSource::Disk);
        assert_eq!(memb_store::full_scan_count(), scans);
        assert_eq!(embedded.get(), 301);

        // One node changes: the version moves, and exactly that node is embedded again.
        store
            .update(
                ids[10],
                NodePatch {
                    desc: Some("rewritten".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let (_, source) = hot_set(&store, tag, embed).unwrap().unwrap();
        assert_eq!(source, HotSource::Rebuilt { embedded: 1 });
        assert_eq!(embedded.get(), 302);
        // A new node with the same text as an existing one is a content-hash hit, whatever its id.
        let twin = store
            .remember(draft(
                "node 20".into(),
                "description of node 20 about subject 20".into(),
                Form::Fact,
                vec![topic.id],
            ))
            .unwrap();
        let (hot, source) = hot_set(&store, tag, embed).unwrap().unwrap();
        assert_eq!(source, HotSource::Rebuilt { embedded: 0 });
        assert!(hot.iter().any(|(id, _)| *id == twin.id) && hot.len() == 302);
        // A retracted node leaves the set; nothing is embedded.
        store.retract(ids[5], None, false).unwrap();
        let (hot, source) = hot_set(&store, tag, embed).unwrap().unwrap();
        assert_eq!(source, HotSource::Rebuilt { embedded: 0 });
        assert!(hot.iter().all(|(id, _)| *id != ids[5]) && hot.len() == 301);
        // Another model or truncation is a different set with its own vectors.
        let (_, source) = hot_set(&store, "other-model|768", embed).unwrap().unwrap();
        assert_eq!(source, HotSource::Rebuilt { embedded: 301 });
        // A node that cannot be embedded makes the whole set unavailable (the caller goes lexical).
        store
            .remember(draft(
                "fresh".into(),
                "unembeddable".into(),
                Form::Fact,
                vec![topic.id],
            ))
            .unwrap();
        assert!(hot_set(&store, tag, |_| None).unwrap().is_none());
        // Ranking from the persisted set finds the node by its own vector.
        let (hot, _) = hot_set(&store, tag, embed).unwrap().unwrap();
        let q = fake_vector(&memb_embed::document_text(
            "node 7",
            "description of node 7 about subject 7",
        ));
        let best = hot
            .iter()
            .max_by(|a, b| q.cosine(&a.1).total_cmp(&q.cosine(&b.1)))
            .unwrap()
            .0;
        assert_eq!(best, ids[8]);
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_loopback_server_without_a_model_identity_is_lexical_only_and_embeds_nothing() {
        let root = std::env::temp_dir().join(format!("memb-rag-nomodel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let store = Store::open(&root).unwrap();
        store
            .remember(memb_core::Draft {
                title: "apples".into(),
                desc: "fruit".into(),
                form: memb_core::Form::Topic,
                edges: vec![],
                properties: Default::default(),
            })
            .unwrap();
        // A listener that records every connection: lexical-only means nobody connects.
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let found = search_with_server(&store, "apples", port, None).unwrap();
        assert_eq!(found.len(), 1);
        assert!(
            listener.accept().is_err(),
            "no embedding request may be sent without a model identity"
        );
        // Control: with a model identity the same call does connect (and then falls back to lexical).
        let found = search_with_server(&store, "apples", port, Some("m")).unwrap();
        assert_eq!(found.len(), 1);
        assert!(
            listener.accept().is_ok(),
            "the control must reach the listener, or the check above proves nothing"
        );
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A loopback stand-in for Snowflake's SQL API that "embeds" by hashing words into 64
    /// buckets (so related texts get similar vectors) and records every request body.
    fn mock_snowflake() -> (
        u16,
        std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) {
        use std::io::{Read, Write};
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc, Mutex,
        };
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let fail = Arc::new(AtomicBool::new(false));
        let (seen, failing) = (bodies.clone(), fail.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut request = Vec::new();
                let mut buf = [0u8; 8192];
                loop {
                    let n = stream.read(&mut buf).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    request.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&request).into_owned();
                    if let Some(split) = text.find("\r\n\r\n") {
                        let length = text[..split]
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length: ")
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        if request.len() >= split + 4 + length {
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&request).into_owned();
                let body: serde_json::Value = text
                    .split("\r\n\r\n")
                    .nth(1)
                    .and_then(|b| serde_json::from_str(b).ok())
                    .unwrap_or_default();
                if failing.load(Ordering::SeqCst) {
                    let _ = stream.write_all(
                        b"HTTP/1.1 500 X\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                    );
                    continue;
                }
                let mut rows = Vec::new();
                let count = body["bindings"].as_object().map_or(0, |b| b.len());
                for i in 1..=count {
                    let text = body["bindings"][i.to_string()]["value"]
                        .as_str()
                        .unwrap_or("");
                    let text = text
                        .strip_prefix("Represent this sentence for searching relevant passages: ")
                        .unwrap_or(text);
                    let mut v = vec![0f32; 64];
                    for word in text
                        .to_lowercase()
                        .split(|c: char| !c.is_alphanumeric())
                        .filter(|w| !w.is_empty())
                    {
                        let bucket = word
                            .bytes()
                            .fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)))
                            % 64;
                        v[bucket as usize] += 1.0;
                    }
                    rows.push(serde_json::json!([serde_json::to_string(&v).unwrap()]));
                }
                seen.lock().unwrap().push(body);
                let reply = serde_json::json!({"data": rows}).to_string();
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len());
            }
        });
        (port, bodies, fail)
    }

    #[test]
    fn snowflake_search_embeds_nodes_in_batches_once_and_falls_back_to_lexical_when_it_fails() {
        use memb_core::{Draft, Form, NodePatch};
        use std::collections::BTreeMap;
        let _guard = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let keys = [
            "MEMB_EMBED_DISABLE",
            "MEMB_GEMMA_MODEL_DIR",
            "MEMB_EMBED_PORT",
            "MEMB_EMBED_MODEL_ID",
            "MEMB_EMBED_MRL_DIM",
            "MEMB_SNOWFLAKE_ACCOUNT",
            "MEMB_SNOWFLAKE_USER",
            "MEMB_SNOWFLAKE_ROLE",
            "MEMB_SNOWFLAKE_WAREHOUSE",
            "MEMB_SNOWFLAKE_MODEL",
            "MEMB_SNOWFLAKE_KEY",
            "MEMB_SNOWFLAKE_BASE_URL",
        ];
        let saved: Vec<_> = keys.iter().map(|k| (*k, std::env::var_os(k))).collect();
        for k in keys {
            std::env::remove_var(k);
        }
        let root = std::env::temp_dir().join(format!("memb-rag-snowflake-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let key = root.join("key.p8");
        std::fs::write(
            &key,
            include_str!("../../memb-embed/tests/fixtures/snowflake_test_key.p8"),
        )
        .unwrap();
        let store = Store::open(&root.join("data")).unwrap();
        let topics = [
            "scarlet apples",
            "database locks",
            "release gate",
            "windows tasks",
        ];
        let mut ids = Vec::new();
        #[allow(clippy::needless_range_loop)] // i also numbers the filler nodes
        for i in 0..20 {
            let title = if i < 4 {
                topics[i].to_string()
            } else {
                format!("filler node {i}")
            };
            let desc = if i < 4 {
                format!("all about {}", topics[i])
            } else {
                format!("unrelated filler text number {i}")
            };
            ids.push(
                store
                    .remember(Draft {
                        title,
                        desc,
                        form: Form::Topic,
                        edges: vec![],
                        properties: BTreeMap::new(),
                    })
                    .unwrap()
                    .id,
            );
        }
        let (port, bodies, fail) = mock_snowflake();
        std::env::set_var("MEMB_SNOWFLAKE_ACCOUNT", "ab14212.ap-southeast-1");
        std::env::set_var("MEMB_SNOWFLAKE_USER", "SOMEONE");
        std::env::set_var("MEMB_SNOWFLAKE_WAREHOUSE", "WH");
        std::env::set_var("MEMB_SNOWFLAKE_KEY", &key);
        std::env::set_var(
            "MEMB_SNOWFLAKE_BASE_URL",
            format!("http://127.0.0.1:{port}"),
        );

        // The first search answers at once from lexical search (one statement, for the query);
        // the 20 nodes (16 + 4) are embedded by the background build in two more statements.
        set_background_build(true);
        let _ = search(&store, "scarlet apples").unwrap();
        wait_for_builds();
        let found = search(&store, "scarlet apples").unwrap();
        assert_eq!(
            found.first().map(|n| n.id),
            Some(ids[0]),
            "the vector match comes first: {found:?}"
        );
        let sent = bodies.lock().unwrap().clone();
        assert_eq!(sent.len(), 3, "query + 2 node batches");
        let query_text = sent[0]["bindings"]["1"]["value"].as_str().unwrap();
        assert_eq!(
            query_text, "Represent this sentence for searching relevant passages: scarlet apples",
            "arctic-embed-m takes the retrieval prefix"
        );
        assert!(sent[0]["statement"]
            .as_str()
            .unwrap()
            .contains("AI_EMBED('snowflake-arctic-embed-m-v1.5'"));
        let doc_texts: Vec<&str> = sent[1..]
            .iter()
            .flat_map(|b| {
                b["bindings"]
                    .as_object()
                    .unwrap()
                    .values()
                    .map(|v| v["value"].as_str().unwrap())
            })
            .collect();
        assert_eq!(doc_texts.len(), 20);
        assert!(
            doc_texts.contains(&"scarlet apples: all about scarlet apples"),
            "documents go out as `title: desc`"
        );
        // A different query reuses the stored vectors: one statement.
        let (found, fell_back) = search_with_notice(&store, "release gate").unwrap();
        assert_eq!(found.first().map(|n| n.id), Some(ids[2]));
        assert!(!fell_back, "a search that used the vectors is not flagged");
        assert_eq!(bodies.lock().unwrap().len(), 4);
        // The same query again is served from the query cache: no statement at all.
        search(&store, "release gate").unwrap();
        assert_eq!(bodies.lock().unwrap().len(), 4);
        // One edited node: its vector alone is embedded again (query + a batch of one).
        store
            .update(
                ids[3],
                NodePatch {
                    desc: Some("tasks that run on windows".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        search(&store, "windows tasks").unwrap();
        wait_for_builds();
        let sent = bodies.lock().unwrap().clone();
        assert_eq!(sent.len(), 6);
        assert_eq!(sent[5]["bindings"].as_object().unwrap().len(), 1);
        // The tag names the model and prompt policy, so it never mixes with other vectors.
        let (tag, _) = embed_text("anything", true).unwrap().unwrap();
        assert_eq!(
            tag,
            "snowflake|snowflake-arctic-embed-m-v1.5|prompt:retrieval-prefix-v1"
        );
        assert!(embed_node("t", "d").unwrap().is_some());
        // When Snowflake fails the answer is still the lexical one.
        fail.store(true, std::sync::atomic::Ordering::SeqCst);
        let (found, fell_back) = search_with_notice(&store, "database locks").unwrap();
        assert_eq!(
            found.first().map(|n| n.id),
            Some(ids[1]),
            "lexical fallback"
        );
        assert!(
            fell_back,
            "a search answered lexically because the backend failed is flagged"
        );
        let (_, fell_back) = search_with_notice(&store, "database locks").unwrap();
        assert!(
            fell_back,
            "and so is the next one (no stale flag, no cached vector for this query)"
        );
        // Disabling embeddings sends nothing to Snowflake.
        fail.store(false, std::sync::atomic::Ordering::SeqCst);
        let before = bodies.lock().unwrap().len();
        std::env::set_var("MEMB_EMBED_DISABLE", "1");
        let (_, fell_back) = search_with_notice(&store, "windows tasks").unwrap();
        assert!(
            !fell_back,
            "embeddings switched off on purpose is what was asked for, not a fallback"
        );
        std::env::remove_var("MEMB_EMBED_DISABLE");
        assert_eq!(
            bodies.lock().unwrap().len(),
            before,
            "disabled means disabled"
        );
        // A partial setup is an error from the embedding functions, not a silent fallback.
        std::env::remove_var("MEMB_SNOWFLAKE_USER");
        assert!(embed_text("x", true).is_err());
        set_background_build(false);
        for (k, v) in saved {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
        drop(store);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn embed_text_is_none_without_a_usable_backend_and_rejects_a_bad_truncation() {
        let _guard = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let keys = [
            "MEMB_EMBED_DISABLE",
            "MEMB_GEMMA_MODEL_DIR",
            "MEMB_EMBED_PORT",
            "MEMB_EMBED_MODEL_ID",
            "MEMB_EMBED_MRL_DIM",
        ];
        let saved: Vec<_> = keys.iter().map(|k| (*k, std::env::var_os(k))).collect();
        for k in keys {
            std::env::remove_var(k);
        }
        // No backend configured: lexical-only, not an error.
        assert!(embed_text("hello", false).unwrap().is_none());
        // A port without a model identity cannot produce a tagged vector, and nothing is sent.
        std::env::set_var("MEMB_EMBED_PORT", "1");
        assert!(embed_text("hello", false).unwrap().is_none());
        // Disabled wins over everything.
        std::env::set_var("MEMB_EMBED_MODEL_ID", "m");
        std::env::set_var("MEMB_EMBED_DISABLE", "1");
        assert!(embed_text("hello", false).unwrap().is_none());
        // An unsupported truncation is an error rather than a silently different vector.
        std::env::remove_var("MEMB_EMBED_DISABLE");
        std::env::set_var("MEMB_EMBED_MRL_DIM", "999");
        assert!(embed_text("hello", false).is_err());
        for (k, v) in saved {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
    }

    /// T036 evidence: the real model on 100 nodes. A search must answer at once while the
    /// vector index builds in the background, and answer from vectors once it is done.
    /// `cargo test --release -p memb-rag real_model_hot_set -- --ignored --nocapture`
    #[test]
    #[ignore = "requires MEMB_TEST_GEMMA_DIR and MEMB_TEST_SCRATCH"]
    fn real_model_hot_set_builds_in_the_background_on_100_nodes() {
        use std::time::Instant;
        let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let directory = std::path::PathBuf::from(std::env::var_os("MEMB_TEST_GEMMA_DIR").unwrap());
        let root = std::path::PathBuf::from(std::env::var_os("MEMB_TEST_SCRATCH").unwrap())
            .join(format!("hot-100-{}", std::process::id()));
        assert!(!root.exists());
        let store = Store::open(&root).unwrap();
        let draft = |title: String, desc: String| Draft {
            title,
            desc,
            form: Form::Topic,
            edges: vec![],
            properties: BTreeMap::new(),
        };
        let target = store
            .remember(draft(
                "scarlet apples".into(),
                "fresh red fruit from the orchard".into(),
            ))
            .unwrap();
        for i in 0..99 {
            store
                .remember(draft(
                    format!("database lock node {i}"),
                    format!("how write lock number {i} is taken and released by the store"),
                ))
                .unwrap();
        }
        // The model load is not what is measured here (a hook or the MCP server pays it elsewhere).
        let started = Instant::now();
        gemma_embed(&directory, "warm up", true).unwrap();
        eprintln!(
            "T036 model load + first query embedding: {:?}",
            started.elapsed()
        );

        set_background_build(true);
        let started = Instant::now();
        let first = search_with_gemma(&store, "bright red apple", directory.clone()).unwrap();
        let first_took = started.elapsed();
        eprintln!("T036 first search (index missing, 100 nodes): {first_took:?}, {} results, build running: {}", first.len(), builds_in_progress().lock().unwrap().len() == 1);
        assert!(
            first_took < std::time::Duration::from_secs(1),
            "the first search must not wait for the build: {first_took:?}"
        );
        let started = Instant::now();
        wait_for_builds_within(600);
        eprintln!(
            "T036 background build of 100 nodes: {:?}",
            started.elapsed()
        );
        set_background_build(false);
        let started = Instant::now();
        let after = search_with_gemma(&store, "bright red apple", directory).unwrap();
        eprintln!(
            "T036 search after the build: {:?}, first result id {} (target {})",
            started.elapsed(),
            after[0].id,
            target.id
        );
        assert_eq!(
            after[0].id, target.id,
            "the vector match comes first once the index is complete"
        );
        drop(store);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    #[ignore = "requires MEMB_TEST_GEMMA_DIR and MEMB_TEST_SCRATCH"]
    fn real_gemma_synthetic_retrieval_and_fallback() {
        let root = std::path::PathBuf::from(std::env::var_os("MEMB_TEST_SCRATCH").unwrap())
            .join(format!("gemma-retrieval-{}", std::process::id()));
        assert!(!root.exists());
        let store = Store::open(&root).unwrap();
        let node = store
            .remember(Draft {
                title: "scarlet apples".into(),
                desc: "fresh fruit".into(),
                form: Form::Topic,
                edges: vec![],
                properties: BTreeMap::new(),
            })
            .unwrap();
        assert!(hybrid_search(&store, "bright red apple", None, &[])
            .unwrap()
            .is_empty());
        let directory = std::path::PathBuf::from(std::env::var_os("MEMB_TEST_GEMMA_DIR").unwrap());
        // A search answers at once; the vector of the node is made by the background build.
        let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
        set_background_build(true);
        let _ = search_with_gemma(&store, "bright red apple", directory.clone()).unwrap();
        wait_for_builds();
        set_background_build(false);
        assert!(search_with_gemma(&store, "bright red apple", directory)
            .unwrap()
            .iter()
            .any(|n| n.id == node.id));
        assert_eq!(
            search_with_gemma(&store, "apples", root.join("missing-model")).unwrap()[0].id,
            node.id
        );
        // The cached document vector must have the configured Matryoshka width
        // (MEMB_EMBED_MRL_DIM, default full 768) and live under a size-specific identity.
        let mrl = memb_embed::mrl_dim_from_env().unwrap();
        let (tag, _) = memb_embed::gemma::GemmaEmbedder::new(std::path::PathBuf::from(
            std::env::var_os("MEMB_TEST_GEMMA_DIR").unwrap(),
        ))
        .embed_tagged("x", true)
        .unwrap();
        let tag = memb_embed::mrl_tag(&tag, mrl);
        let key = memb_embed::document_key(&tag, &node.title, &node.desc);
        let cached = store
            .with_db(|db| memb_embed::get_document_vectors(db, &[key]))
            .unwrap();
        assert_eq!(cached[&key].data.len(), mrl.unwrap_or(768));
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }
    /// Opt-in integration test. Only synthetic content is sent to the child;
    /// the executable, model and scratch directory must be provided explicitly.
    #[test]
    #[ignore = "requires explicitly supplied local model and server"]
    fn real_local_model_synthetic_retrieval() {
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};
        struct ChildGuard(std::process::Child);
        impl Drop for ChildGuard {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let exe = std::env::var_os("MEMB_TEST_SERVER").expect("MEMB_TEST_SERVER");
        let model = std::env::var_os("MEMB_TEST_MODEL").expect("MEMB_TEST_MODEL");
        let scratch = std::path::PathBuf::from(
            std::env::var_os("MEMB_TEST_SCRATCH").expect("MEMB_TEST_SCRATCH"),
        );
        assert!(scratch.is_absolute() && scratch.is_dir());
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let mut child = ChildGuard(
            Command::new(exe)
                .args([
                    "--embedding",
                    "--host",
                    "127.0.0.1",
                    "--port",
                    &port.to_string(),
                    "--model",
                ])
                .arg(model)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(120);
        let q = loop {
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "server exited during startup"
            );
            if let Ok(v) = memb_embed::local_embedding(port, "bright red apple") {
                break v;
            }
            assert!(
                Instant::now() < deadline,
                "server did not return a usable embedding"
            );
            std::thread::sleep(Duration::from_millis(250));
        };
        assert!(!q.data.is_empty());
        let root = scratch.join(format!("memb-real-model-{}", std::process::id()));
        assert!(!root.exists());
        let store = Store::open(&root).unwrap();
        let node = store
            .remember(Draft {
                title: "scarlet apples".into(),
                desc: "fresh fruit".into(),
                form: Form::Topic,
                edges: vec![],
                properties: BTreeMap::new(),
            })
            .unwrap();
        assert!(hybrid_search(&store, "bright red apple", None, &[])
            .unwrap()
            .is_empty());
        let found = search_with_server(
            &store,
            "bright red apple",
            port,
            Some("synthetic-integration-model-v1"),
        )
        .unwrap();
        assert!(
            found.iter().any(|n| n.id == node.id),
            "real-model vector-only result missing"
        );
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn server_indexes_all_nodes_and_invalidates_durable_cache() {
        use std::io::{Read, Write};
        use std::sync::{
            atomic::{AtomicBool, AtomicUsize, Ordering},
            Arc,
        };
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let count = Arc::new(AtomicUsize::new(0));
        let (stopped, calls) = (stop.clone(), count.clone());
        // One thread per connection, and a dropped or slow client only ends its own
        // connection: under heavy load a client may give up after its 2 s timeout, and a
        // server that panicked on that (it once did) silently stopped embedding the nodes.
        let server = std::thread::spawn(move || {
            let mut handlers = Vec::new();
            while !stopped.load(Ordering::Relaxed) {
                let (mut stream, _) = match listener.accept() {
                    Ok(s) => s,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(1));
                        continue;
                    }
                    Err(_) => continue,
                };
                let calls = calls.clone();
                handlers.push(std::thread::spawn(move || {
                    let _ = stream.set_nonblocking(false);
                    let mut bytes = Vec::new();
                    let mut chunk = [0; 4096];
                    loop {
                        let n = match stream.read(&mut chunk) {
                            Ok(n) if n > 0 => n,
                            _ => return,
                        };
                        bytes.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = bytes.windows(4).position(|x| x == b"\r\n\r\n") {
                            let headers = String::from_utf8_lossy(&bytes[..pos]);
                            let len: usize = headers
                                .lines()
                                .find_map(|line| line.strip_prefix("Content-Length: "))
                                .and_then(|v| v.parse().ok())
                                .unwrap_or(0);
                            if bytes.len() >= pos + 4 + len {
                                break;
                            }
                        }
                    }
                    calls.fetch_add(1, Ordering::Relaxed);
                    let text = String::from_utf8_lossy(&bytes);
                    let body = if text.contains("semanticquery") || text.contains("Target vector") {
                        r#"{"embedding":[1.0,0.0]}"#
                    } else {
                        r#"{"embedding":[0.0,1.0]}"#
                    };
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                }));
            }
            for h in handlers {
                let _ = h.join();
            }
        });
        let dir = std::env::temp_dir().join(format!(
            "memb-cache-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = Store::open(&dir).unwrap();
        let mut target = 0;
        for i in 0..65 {
            let title = if i == 64 {
                "Target vector".to_owned()
            } else {
                format!("Other {i}")
            };
            target = store
                .remember(Draft {
                    title,
                    desc: "synthetic".into(),
                    form: Form::Topic,
                    edges: vec![],
                    properties: BTreeMap::new(),
                })
                .unwrap()
                .id;
        }
        // A search answers at once and the nodes are embedded by the background build.
        let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
        set_background_build(true);
        let _ = search_with_server(&store, "semanticquery", port, Some("model-v1")).unwrap();
        wait_for_builds();
        let results = search_with_server(&store, "semanticquery", port, Some("model-v1")).unwrap();
        assert_eq!(results[0].id, target);
        assert_eq!(count.load(Ordering::Relaxed), 66);
        drop(store);
        let store = Store::open(&dir).unwrap();
        assert_eq!(
            search_with_server(&store, "semanticquery", port, Some("model-v1")).unwrap()[0].id,
            target
        );
        assert_eq!(count.load(Ordering::Relaxed), 66);
        store
            .update(
                target,
                memb_core::NodePatch {
                    desc: Some("synthetic changed".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let _ = search_with_server(&store, "semanticquery", port, Some("model-v1")).unwrap();
        wait_for_builds();
        assert_eq!(
            search_with_server(&store, "semanticquery", port, Some("model-v1")).unwrap()[0].id,
            target
        );
        assert_eq!(count.load(Ordering::Relaxed), 67);
        let _ = search_with_server(&store, "semanticquery", port, Some("model-v2")).unwrap();
        wait_for_builds();
        assert_eq!(
            search_with_server(&store, "semanticquery", port, Some("model-v2")).unwrap()[0].id,
            target
        );
        assert_eq!(count.load(Ordering::Relaxed), 133);
        set_background_build(false);
        drop(store);
        stop.store(true, Ordering::Relaxed);
        server.join().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// Nodes whose vector scores at or below the floor are dropped; the floor and top_k come
    /// from the environment (set by `[retrieval]` in config.toml) and fall back to the defaults.
    #[test]
    fn recall_stays_quiet_unless_something_stands_out() {
        let node = |id: u64, form: memb_core::Form, to: Option<u64>| Node {
            id,
            title: format!("n{id}"),
            desc: String::new(),
            form,
            status: memb_core::NodeStatus::Active,
            edges: to
                .map(|to| memb_core::Edge {
                    to,
                    label: "about".into(),
                    dir: memb_core::EdgeDir::Out,
                })
                .into_iter()
                .collect(),
            properties: Default::default(),
            supersedes: None,
            created_at_ms: 0,
            updated_at_ms: 0,
            pocket: "memory".into(),
            form_version: 1,
        };
        use memb_core::Form::{Claim, Fact, Topic};
        let found = || {
            vec![
                node(1, Topic, None),
                node(2, Fact, Some(1)),
                node(3, Claim, Some(2)),
                node(4, Fact, Some(1)),
            ]
        };
        let close = |best: f32, size: u64| Closeness {
            backend: Backend::Gemma,
            mean: 0.63,
            cosine: (1..=size)
                .map(|id| (id, if id == 2 { best } else { 0.63 }))
                .collect(),
        };
        let none = std::collections::BTreeMap::new();
        let ids = |v: Vec<Node>| v.iter().map(|n| n.id).collect::<Vec<_>>();
        let pick = |c: Option<&Closeness>, k| {
            ids(worth_recalling(found(), &Bar::new(c, k, true, &|_| false)))
        };
        // Small talk: 0.72 is above the score floor but nothing stands out.
        assert!(pick(Some(&close(0.72, 100)), &none).is_empty());
        // A fact that stands out comes with the claim on it, not with its topic or a sibling.
        assert_eq!(pick(Some(&close(0.80, 100)), &none), [2, 3]);
        // The fact was shown before: what is left must stand out by itself.
        let seen = close(0.80, 100);
        let rest = found().into_iter().filter(|n| n.id != 2).collect();
        let bar = Bar::new(Some(&seen), &none, true, &|id| *id == 2);
        assert!(worth_recalling(rest, &bar).is_empty());
        // A strong keyword match is enough, also without any vector.
        let word = std::collections::BTreeMap::from([(4, 0.6)]);
        assert_eq!(pick(None, &word), [4]);
        assert!(pick(None, &none).is_empty());
        // In a short prompt, words that match by chance do not count when nothing stands out.
        assert!(pick(Some(&close(0.69, 100)), &word).is_empty());
        assert_eq!(pick(Some(&close(0.73, 100)), &word), [4]);
        // A small graph has no useful average.
        assert!(pick(Some(&close(0.72, 8)), &none).is_empty());
        assert_eq!(pick(Some(&close(0.80, 8)), &none), [2, 3]);
    }

    #[test]
    fn nodes_below_the_score_floor_are_dropped_and_top_k_limits_the_seeds() {
        let dir = std::env::temp_dir().join(format!(
            "memb-rag-floor-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = Store::open(&dir).unwrap();
        // Cosine against the query (1, 0) is the first component of a unit vector.
        let make = |title: &str, cosine: f32| {
            let node = store
                .remember(Draft {
                    title: title.into(),
                    desc: "synthetic".into(),
                    form: Form::Topic,
                    edges: vec![],
                    properties: BTreeMap::new(),
                })
                .unwrap();
            (
                node.id,
                QuantizedVec::from_f32(&[cosine, (1.0 - cosine * cosine).sqrt()]),
            )
        };
        let index = vec![
            make("near", 0.9),
            make("middle", 0.5),
            make("weak", 0.3),
            make("far", 0.1),
        ];
        let q = QuantizedVec::from_f32(&[1.0, 0.0]);
        let ids = |found: Vec<Node>| found.into_iter().map(|n| n.id).collect::<Vec<_>>();
        let run = |k: usize, f: f32| {
            ids(fuse_with(&store, "zzqq", Some(&q), &index, false, k, f).unwrap())
        };
        assert_eq!(
            parse_params(None, None, Backend::Gemma),
            (DEFAULT_TOP_K, GEMMA_SCORE_FLOOR)
        );
        let (k, f) = parse_params(Some("7"), Some("0.42"), Backend::Gemma);
        assert_eq!((k, f), (7, 0.42));
        for junk in [("0", "banana"), ("99", "2.5"), ("-1", "")] {
            assert_eq!(
                parse_params(Some(junk.0), Some(junk.1), Backend::Gemma),
                (DEFAULT_TOP_K, GEMMA_SCORE_FLOOR),
                "{junk:?}"
            );
        }
        let default = run(DEFAULT_TOP_K, GEMMA_SCORE_FLOOR);
        let expected: Vec<u64> = index
            .iter()
            .filter(|(_, v)| q.cosine(v) > GEMMA_SCORE_FLOOR)
            .map(|(id, _)| *id)
            .collect();
        assert_eq!(default, expected, "the default floor decides");
        assert!(
            !default.contains(&index[3].0),
            "a node at 0.1 is below every floor"
        );
        assert_eq!(
            run(5, 0.6),
            vec![index[0].0],
            "0.5 and 0.3 fall below a 0.6 floor"
        );
        assert_eq!(
            run(5, 0.4),
            vec![index[0].0, index[1].0],
            "0.3 falls below a 0.4 floor"
        );
        assert!(run(5, 0.95).is_empty(), "nothing clears 0.95");
        assert_eq!(run(2, 0.0).len(), 2, "top_k = 2 keeps two seeds");
        drop(store);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The default floor depends on the backend that made the vectors, an unmeasured backend
    /// is permissive, and an explicit setting beats every default (T045).
    #[test]
    fn the_default_score_floor_follows_the_backend_and_an_explicit_setting_overrides_it() {
        assert_eq!(default_score_floor(Backend::Gemma), 0.60);
        assert_eq!(
            default_score_floor(Backend::Snowflake),
            SNOWFLAKE_SCORE_FLOOR
        );
        // The measured Snowflake scores (right nodes 0.239 to 0.577) mean the local floor would
        // drop all of its vector hits: the two defaults must stay different.
        assert!(
            default_score_floor(Backend::Snowflake) < 0.239 + 0.05
                && default_score_floor(Backend::Snowflake) < default_score_floor(Backend::Gemma)
        );
        assert_eq!(default_score_floor(Backend::Loopback), LOOPBACK_SCORE_FLOOR);
        // Only vectors of an unknown origin fall back to the permissive floor.
        assert_eq!(default_score_floor(Backend::Other), UNMEASURED_SCORE_FLOOR);
        const {
            assert!(
                UNMEASURED_SCORE_FLOOR <= GEMMA_SCORE_FLOOR,
                "an unmeasured backend is never stricter than the measured local one"
            );
        }
        assert!(
            default_score_floor(Backend::Loopback) <= 0.206 + 0.05,
            "right nodes of the measured loopback server score from 0.206"
        );
        for backend in [
            Backend::Gemma,
            Backend::Snowflake,
            Backend::Loopback,
            Backend::Other,
        ] {
            assert_eq!(
                parse_params(None, None, backend).1,
                default_score_floor(backend)
            );
            assert_eq!(
                parse_params(None, Some("0.33"), backend).1,
                0.33,
                "an explicit floor wins for {backend:?}"
            );
            assert_eq!(
                parse_params(None, Some("nonsense"), backend).1,
                default_score_floor(backend),
                "a junk floor falls back to the backend default"
            );
        }
        // A vector whose cosine is 0.5 survives an unmeasured backend and not the local one.
        let dir = std::env::temp_dir().join(format!(
            "memb-rag-floor-backend-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = Store::open(&dir).unwrap();
        let node = store
            .remember(Draft {
                title: "middling".into(),
                desc: "synthetic".into(),
                form: Form::Topic,
                edges: vec![],
                properties: BTreeMap::new(),
            })
            .unwrap();
        let index = vec![(
            node.id,
            QuantizedVec::from_f32(&[0.5, (1.0f32 - 0.25).sqrt()]),
        )];
        let q = QuantizedVec::from_f32(&[1.0, 0.0]);
        let kept = |floor: f32| {
            fuse_with(&store, "zzqq", Some(&q), &index, false, 5, floor)
                .unwrap()
                .len()
        };
        assert_eq!(
            kept(default_score_floor(Backend::Gemma)),
            0,
            "0.5 is below the local floor"
        );
        assert_eq!(
            kept(default_score_floor(Backend::Loopback)),
            1,
            "0.5 is above the loopback floor"
        );
        assert_eq!(
            kept(default_score_floor(Backend::Other)),
            1,
            "0.5 is above the permissive unmeasured floor"
        );
        drop(store);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn hybrid_finds_vector_only_nodes_and_falls_back() {
        let dir = std::env::temp_dir().join(format!(
            "memb-rag-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = Store::open(&dir).unwrap();
        let node = store
            .remember(Draft {
                title: "Synthetic fruit".into(),
                desc: "A red apple".into(),
                form: Form::Topic,
                edges: vec![],
                properties: BTreeMap::new(),
            })
            .unwrap();
        assert!(hybrid_search(&store, "unrelated", None, &[])
            .unwrap()
            .is_empty());
        let v = QuantizedVec::from_f32(&[1.0, 0.0]);
        let found = hybrid_search(&store, "unrelated", Some(&v), &[(node.id, v.clone())]).unwrap();
        assert_eq!(found[0].id, node.id);
        assert_eq!(
            hybrid_search(&store, "apple", None, &[]).unwrap()[0].id,
            node.id
        );
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        assert_eq!(
            search_with_server(&store, "apple", port, Some("unavailable-test")).unwrap()[0].id,
            node.id
        );
        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }

    // ---- T067: edge-aware search ------------------------------------------------------------

    fn edge_draft(title: &str, desc: &str, form: Form, targets: &[u64]) -> Draft {
        Draft {
            title: title.into(),
            desc: desc.into(),
            form,
            edges: memb_core::edges_to(targets),
            properties: BTreeMap::new(),
        }
    }

    fn ids(nodes: &[Node]) -> Vec<u64> {
        nodes.iter().map(|n| n.id).collect()
    }

    #[test]
    fn with_every_edge_layer_off_the_search_is_exactly_the_search_without_edges() {
        let store = store_with_nodes("edges-off", 12);
        let v = QuantizedVec::from_f32(&[1.0, 0.0]);
        let hot: Vec<(u64, QuantizedVec)> = Vec::new();
        for query in [
            "subject 3",
            "description of node 5",
            "topic root",
            "nothing matches this at all",
            "node",
        ] {
            let plain = hybrid_search_with(
                &store,
                query,
                Some(&v),
                &hot,
                5,
                0.6,
                &FusionParams::default(),
            )
            .unwrap();
            let off = hybrid_search_edges(
                &store,
                query,
                Some(&v),
                &hot,
                5,
                0.6,
                &FusionParams::default(),
                &EdgeSearch::off(),
            )
            .unwrap();
            assert_eq!(ids(&plain), ids(&off), "{query}");
            let lexical =
                hybrid_search_with(&store, query, None, &hot, 5, 0.6, &FusionParams::default())
                    .unwrap();
            let lexical_off = hybrid_search_edges(
                &store,
                query,
                None,
                &hot,
                5,
                0.6,
                &FusionParams::default(),
                &EdgeSearch::off(),
            )
            .unwrap();
            assert_eq!(ids(&lexical), ids(&lexical_off), "{query} (keyword only)");
        }
    }

    #[test]
    fn the_boost_lifts_the_fact_a_claim_points_at_and_never_the_claim_a_fact_is_cited_by() {
        let store = store_with_nodes("edges-boost", 0);
        let topic = store
            .load_all_nodes()
            .unwrap()
            .keys()
            .next()
            .copied()
            .unwrap();
        // Two facts that match the query equally; the claim that matches strongly cites the second.
        let twin_a = store
            .remember(edge_draft(
                "queue timeout rule",
                "the queue timeout is thirty seconds",
                Form::Fact,
                &[topic],
            ))
            .unwrap();
        let twin_b = store
            .remember(edge_draft(
                "queue timeout rule",
                "the queue timeout is thirty seconds",
                Form::Fact,
                &[topic],
            ))
            .unwrap();
        let claim = store
            .remember(edge_draft(
                "queue timeout measured",
                "the queue timeout measured at thirty seconds in march",
                Form::Claim,
                &[twin_b.id],
            ))
            .unwrap();
        let none = EdgeSearch::off();
        let boosted = EdgeSearch {
            boost: 0.3,
            fill: 0.0,
            text: false,
        };
        let query = "the queue timeout is thirty seconds";
        let before = hybrid_search_edges(
            &store,
            query,
            None,
            &[],
            2,
            0.6,
            &FusionParams::default(),
            &none,
        )
        .unwrap();
        let after = hybrid_search_edges(
            &store,
            query,
            None,
            &[],
            2,
            0.6,
            &FusionParams::default(),
            &boosted,
        )
        .unwrap();
        let rank_of = |list: &[Node], id: u64| list.iter().position(|n| n.id == id);
        assert!(
            rank_of(&before, twin_a.id) < rank_of(&before, twin_b.id),
            "equal scores: the lower id first: {:?}",
            ids(&before)
        );
        assert!(
            rank_of(&after, twin_b.id) < rank_of(&after, twin_a.id),
            "the fact the claim points at passed the twin: {:?}",
            ids(&after)
        );
        assert!(ids(&after).contains(&claim.id), "the claim is still listed");
        // A fact does not pass score to the claims that cite it: the claim keeps its rank.
        let scores = |list: &[Node]| rank_of(list, claim.id);
        assert!(scores(&after) <= scores(&before) || scores(&before).is_none());
    }

    #[test]
    fn the_fill_lists_a_neighbour_the_old_expansion_never_reaches_and_keeps_the_parent_fact_first()
    {
        let store = store_with_nodes("edges-fill", 0);
        let topic = store
            .load_all_nodes()
            .unwrap()
            .keys()
            .next()
            .copied()
            .unwrap();
        let fact = store
            .remember(edge_draft(
                "redb is the store",
                "an embedded database file holds every node",
                Form::Fact,
                &[topic],
            ))
            .unwrap();
        let claim = store
            .remember(edge_draft(
                "march benchmark",
                "reads of the embedded database file were fast",
                Form::Claim,
                &[fact.id],
            ))
            .unwrap();
        let query = "embedded database file";
        let off = hybrid_search_edges(
            &store,
            query,
            None,
            &[],
            5,
            0.6,
            &FusionParams::default(),
            &EdgeSearch::off(),
        )
        .unwrap();
        assert!(
            !ids(&off).contains(&topic),
            "today's expansion never adds the topic: {:?}",
            ids(&off)
        );
        let filled = EdgeSearch {
            boost: 0.0,
            fill: 0.5,
            text: false,
        };
        let on = hybrid_search_edges(
            &store,
            query,
            None,
            &[],
            5,
            0.6,
            &FusionParams::default(),
            &filled,
        )
        .unwrap();
        assert!(
            ids(&on).contains(&topic),
            "the topic is one edge from the candidates: {:?}",
            ids(&on)
        );
        assert!(ids(&on).contains(&fact.id) && ids(&on).contains(&claim.id));
        // A claim is the only seed: its parent fact is the first node after it, ahead of the fill.
        let one = hybrid_search_edges(
            &store,
            "march benchmark",
            None,
            &[],
            1,
            0.6,
            &FusionParams::default(),
            &filled,
        )
        .unwrap();
        assert_eq!(ids(&one)[..2], [claim.id, fact.id], "{:?}", ids(&one));
    }

    #[test]
    fn the_words_of_a_nodes_own_edges_make_it_findable_without_storing_them() {
        let store = store_with_nodes("edges-text", 0);
        let topic = store
            .load_all_nodes()
            .unwrap()
            .keys()
            .next()
            .copied()
            .unwrap();
        let nodes = store.load_all_nodes().unwrap();
        assert_eq!(nodes[&topic].title, "topic");
        let titled = store
            .remember(edge_draft(
                "Billing service",
                "handles invoices",
                Form::Topic,
                &[],
            ))
            .unwrap();
        let fact = store
            .remember(edge_draft(
                "retries use backoff",
                "failed calls wait longer each time",
                Form::Fact,
                &[titled.id],
            ))
            .unwrap();
        let off = hybrid_search_edges(
            &store,
            "Billing service",
            None,
            &[],
            5,
            0.6,
            &FusionParams::default(),
            &EdgeSearch::off(),
        )
        .unwrap();
        let text_only = EdgeSearch {
            boost: 0.0,
            fill: 0.0,
            text: true,
        };
        let on = hybrid_search_edges(
            &store,
            "billing",
            None,
            &[],
            5,
            0.6,
            &FusionParams::default(),
            &text_only,
        )
        .unwrap();
        assert!(
            ids(&on).contains(&fact.id),
            "the fact says `about Billing service` in the index: {:?}",
            ids(&on)
        );
        assert!(!ids(&off).is_empty());
        assert_eq!(
            store.load_all_nodes().unwrap()[&fact.id].desc,
            "failed calls wait longer each time",
            "nothing is written to the node"
        );
    }

    #[test]
    fn the_adjacency_is_kept_per_version_and_rebuilt_when_the_graph_changes() {
        let store = store_with_nodes("edges-adjacency", 3);
        let all = store.load_all_nodes().unwrap();
        let first = edges::adjacency(&store, &all, store.kb_version().ok());
        let again = edges::adjacency(&store, &all, store.kb_version().ok());
        assert!(
            std::sync::Arc::ptr_eq(&first, &again),
            "the same version shares one adjacency"
        );
        let topic = *all.keys().next().unwrap();
        store
            .remember(edge_draft("another", "one more node", Form::Fact, &[topic]))
            .unwrap();
        let all = store.load_all_nodes().unwrap();
        let rebuilt = edges::adjacency(&store, &all, store.kb_version().ok());
        assert!(
            !std::sync::Arc::ptr_eq(&first, &rebuilt),
            "a new node moved the version"
        );
        assert_eq!(
            rebuilt.neighbours(topic).len(),
            4,
            "the topic is joined to its four facts"
        );
    }

    #[test]
    fn a_write_between_reading_the_version_and_loading_the_nodes_never_leaves_old_edges_under_the_new_version(
    ) {
        let store = store_with_nodes("edges-adjacency-race", 2);
        let topic = *store.load_all_nodes().unwrap().keys().next().unwrap();
        // The order fuse_edges uses: version first ...
        let version_before = store.kb_version().ok();
        // ... a concurrent writer lands a node ...
        let added = store
            .remember(edge_draft(
                "raced",
                "written between the two reads",
                Form::Fact,
                &[topic],
            ))
            .unwrap();
        // ... then the nodes are loaded (they already hold the write) and cached under the OLD version.
        let all = store.load_all_nodes().unwrap();
        let stale_key = edges::adjacency(&store, &all, version_before);
        assert!(
            stale_key.neighbours(topic).contains(&added.id),
            "newer nodes under an older version are harmless"
        );
        // The next search reads the new version, misses the cache and rebuilds from fresh nodes.
        assert_ne!(
            store.kb_version().ok(),
            version_before,
            "the write moved the version"
        );
        let all = store.load_all_nodes().unwrap();
        let next = edges::adjacency(&store, &all, store.kb_version().ok());
        assert!(!std::sync::Arc::ptr_eq(&stale_key, &next));
        assert!(next.neighbours(topic).contains(&added.id));
        // Old nodes can never be cached under the new version: the version is only ever read before
        // the load, so a cache hit at version v implies the nodes were loaded at v or later.
        let again = edges::adjacency(&store, &all, store.kb_version().ok());
        assert!(std::sync::Arc::ptr_eq(&next, &again));
    }

    #[test]
    fn the_edge_recipe_backfills_stale_vectors_without_waiting_and_leaves_the_plain_set_alone() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
        set_background_build(false);
        let store = store_with_nodes("edges-recipe", 10);
        let tag = "recipe-model|768";
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let calls = std::sync::Arc::new(AtomicUsize::new(0));
        let embed: NodeEmbedder = {
            let (seen, calls) = (seen.clone(), calls.clone());
            std::sync::Arc::new(move |nodes: &[&Node]| {
                Some(
                    nodes
                        .iter()
                        .map(|n| {
                            calls.fetch_add(1, Ordering::SeqCst);
                            seen.lock().unwrap().push(n.desc.clone());
                            fake_vector(&memb_embed::document_text(&n.title, &n.desc))
                        })
                        .collect(),
                )
            })
        };
        // An older program (or an earlier version) built the plain set: 1 topic and 10 facts.
        let (plain, _) = hot_set(&store, tag, |n| {
            Some(fake_vector(&memb_embed::document_text(&n.title, &n.desc)))
        })
        .unwrap()
        .unwrap();
        assert_eq!(plain.len(), 11);

        // The edge recipe has no set of its own. The ten facts changed text (they gained `about
        // topic`), the topic did not: the search ranks with all 11 vectors, the ten stale ones
        // standing in, and embeds nothing itself.
        match hot_set_nowait_with(&store, tag, TextRecipe::Edges, embed.clone()).unwrap() {
            HotAnswer::Partial {
                vectors,
                embedded,
                total,
                building,
            } => {
                assert_eq!(
                    (vectors.len(), embedded, total, building),
                    (11, 1, 11, false),
                    "stale vectors keep the facts reachable"
                );
            }
            HotAnswer::Complete(..) => {
                panic!("the facts have new text, the set cannot be complete")
            }
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0, "a search never embeds");

        // The build embeds exactly the ten facts, with their edge words in the description.
        let (hot, source) =
            hot_set_batch_with(&store, tag, TextRecipe::Edges, |nodes| embed(nodes))
                .unwrap()
                .unwrap();
        assert_eq!(source, HotSource::Rebuilt { embedded: 10 });
        assert_eq!(hot.len(), 11);
        assert_eq!(calls.load(Ordering::SeqCst), 10);
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .all(|d| d.ends_with("about topic")),
            "{:?}",
            seen.lock().unwrap()
        );

        // The plain set is untouched: the older program still finds its row and embeds nothing.
        let (again, source) = hot_set(&store, tag, |_| None).unwrap().unwrap();
        assert_eq!(again.len(), 11);
        assert!(
            matches!(source, HotSource::Memory | HotSource::Disk),
            "{source:?}"
        );
        assert!(
            store
                .with_db(|db| memb_embed::read_hot_set(db, tag))
                .unwrap()
                .is_some(),
            "the plain row is still there"
        );
        assert!(
            store
                .with_db(|db| memb_embed::read_hot_set(db, &TextRecipe::Edges.row_tag(tag)))
                .unwrap()
                .is_some(),
            "the edge row is stored under its own tag"
        );
        assert!(matches!(
            hot_set_nowait_with(&store, tag, TextRecipe::Edges, embed).unwrap(),
            HotAnswer::Complete(..)
        ));
    }

    #[test]
    fn a_title_edit_re_embeds_the_nodes_that_point_at_the_edited_node_and_no_others() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let store = store_with_nodes("edges-churn", 6);
        let tag = "churn-model|768";
        let calls = std::sync::Arc::new(AtomicUsize::new(0));
        let counting = |calls: std::sync::Arc<AtomicUsize>| {
            move |nodes: &[&Node]| {
                calls.fetch_add(nodes.len(), Ordering::SeqCst);
                Some(
                    nodes
                        .iter()
                        .map(|n| fake_vector(&memb_embed::document_text(&n.title, &n.desc)))
                        .collect::<Vec<_>>(),
                )
            }
        };
        hot_set_batch_with(&store, tag, TextRecipe::Edges, counting(calls.clone()))
            .unwrap()
            .unwrap();
        assert_eq!(
            calls.swap(0, Ordering::SeqCst),
            7,
            "the first build embeds the topic and six facts"
        );
        let topic = *store.load_all_nodes().unwrap().keys().next().unwrap();
        store
            .update(
                topic,
                memb_core::NodePatch {
                    title: Some("storage layer".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        hot_set_batch_with(&store, tag, TextRecipe::Edges, counting(calls.clone()))
            .unwrap()
            .unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            7,
            "the topic's own text changed and each of the six facts now says `about storage layer`"
        );
    }
}

#[cfg(test)]
mod signal_tests {
    use super::*;

    #[test]
    fn the_flags_are_partial_exactly_when_one_is_raised_and_listed_in_the_fixed_order() {
        let clean = Signals::default();
        assert!(!clean.partial());
        assert!(clean.degraded().is_empty());
        let all = Signals {
            embed_offline: true,
            embed_pending: true,
            edges_capped: true,
            claims_capped: true,
        };
        assert!(all.partial());
        assert_eq!(all.degraded(), Signals::NAMES.to_vec());
        for (i, name) in Signals::NAMES.iter().enumerate() {
            let mut one = Signals::default();
            match i {
                0 => one.embed_offline = true,
                1 => one.embed_pending = true,
                2 => one.edges_capped = true,
                _ => one.claims_capped = true,
            }
            assert!(one.partial());
            assert_eq!(one.degraded(), vec![*name]);
        }
    }

    #[test]
    fn a_report_starts_clean_each_time_and_reports_the_fallback_flag() {
        let _guard = TEST_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!(
            "memb-rag-signals-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::open(&dir).unwrap();
        let saved: Vec<_> = [
            "MEMB_EMBED_DISABLE",
            "MEMB_GEMMA_MODEL_DIR",
            "MEMB_EMBED_PORT",
        ]
        .iter()
        .map(|n| (n, std::env::var_os(n)))
        .collect();
        // a flag left over from an earlier search on this thread must not leak into the next report
        raise(|s| s.embed_pending = true);
        std::env::set_var("MEMB_EMBED_DISABLE", "1");
        let (_, signals) = search_report(&store, "anything").unwrap();
        assert_eq!(signals, Signals::default());
        // a chosen model folder that does not exist: keyword matching only, and the report says so
        std::env::remove_var("MEMB_EMBED_DISABLE");
        std::env::set_var("MEMB_GEMMA_MODEL_DIR", dir.join("no-such-folder"));
        let (_, signals) = search_report(&store, "anything").unwrap();
        assert_eq!(signals.degraded(), vec!["embed_offline"]);
        assert!(search_with_notice(&store, "anything").unwrap().1);
        for (n, v) in saved {
            match v {
                Some(v) => std::env::set_var(n, v),
                None => std::env::remove_var(n),
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_trace_names_the_nodes_that_matched_on_their_own_text_and_leaves_the_listing_alone() {
        let _guard = TEST_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!(
            "memb-rag-trace-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::open(&dir).unwrap();
        let saved = std::env::var_os("MEMB_EMBED_DISABLE");
        std::env::set_var("MEMB_EMBED_DISABLE", "1");
        let draft =
            |title: &str, desc: &str, form: memb_core::Form, parents: Vec<u64>| memb_core::Draft {
                title: title.into(),
                desc: desc.into(),
                form,
                edges: memb_core::edges_to(&parents),
                properties: Default::default(),
            };
        let topic = store
            .remember(draft(
                "Storage",
                "Where data lives.",
                memb_core::Form::Topic,
                vec![],
            ))
            .unwrap()
            .id;
        let fact = store
            .remember(draft(
                "Redb holds the plums",
                "The orchard ledger keeps ripe plums in redb.",
                memb_core::Form::Fact,
                vec![topic],
            ))
            .unwrap()
            .id;
        // a stale trace from an earlier search on this thread must not leak into the next one
        set_trace(
            [(
                999,
                HitTrace {
                    keyword: true,
                    meaning: true,
                    score: 9.0,
                },
            )]
            .into_iter()
            .collect(),
        );
        let (nodes, signals, trace) = search_explained(&store, "ripe plums").unwrap();
        assert_eq!(
            nodes.iter().map(|n| n.id).collect::<Vec<_>>(),
            search(&store, "ripe plums")
                .unwrap()
                .iter()
                .map(|n| n.id)
                .collect::<Vec<_>>(),
            "same listing as search"
        );
        assert!(
            nodes.iter().any(|n| n.id == topic),
            "the topic is listed through the edge"
        );
        assert_eq!(
            trace.get(&fact).map(|t| (t.keyword, t.meaning)),
            Some((true, false)),
            "{trace:?}"
        );
        assert!(trace[&fact].score > 0.0);
        assert!(
            !trace.contains_key(&topic),
            "the topic did not match on its own text: {trace:?}"
        );
        assert!(!trace.contains_key(&999));
        assert_eq!(signals, Signals::default());
        match saved {
            Some(v) => std::env::set_var("MEMB_EMBED_DISABLE", v),
            None => std::env::remove_var("MEMB_EMBED_DISABLE"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
