//! Opt-in sweep of the hybrid fusion (T039): lexical weight, minimum lexical score and graph
//! propagation against the lexical-only and vector-only baselines, on two labelled corpora.
//! Corpus A is flat (30 topic nodes); corpus B is a graph (topics, knowledge nodes, claims).
//! Synthetic text only. Needs an installed model:
//!
//!   MEMB_BENCH_GEMMA_DIR=<model dir> MEMB_BENCH_OUT=<report file> \
//!     cargo test --release -p memb --test fusion_bench -- --ignored --nocapture
use memb_core::{Draft, Form};
use memb_embed::{apply_mrl, gemma::GemmaEmbedder, QuantizedVec};
use memb_rag::{hybrid_search_with, FusionParams};
use memb_store::Store;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;

include!("data/corpus_a.rs");

const FLOOR: f32 = 0.60; // GEMMA_SCORE_FLOOR, the shipped local default
const TOP_K: usize = 10;

struct Corpus {
    name: &'static str,
    store: Store,
    root: PathBuf,
    ids: Vec<u64>,
    docs: Vec<(u64, QuantizedVec)>,
    /// (question, vector, index of the gold node in `ids`; None = off-topic)
    queries: Vec<(String, QuantizedVec, Option<usize>)>,
    texts: Vec<(String, String)>,
}

fn embed_doc(model: &GemmaEmbedder, t: &str, d: &str) -> QuantizedVec {
    let v = model
        .embed_tagged(&memb_embed::document_text(t, d), false)
        .unwrap()
        .1;
    QuantizedVec::from_f32(&apply_mrl(v, Some(256)).unwrap())
}

fn embed_query(model: &GemmaEmbedder, q: &str) -> QuantizedVec {
    let v = model.embed_tagged(q, true).unwrap().1;
    QuantizedVec::from_f32(&apply_mrl(v, Some(256)).unwrap())
}

fn open_store(tag: &str) -> (Store, PathBuf) {
    let root = std::env::temp_dir().join(format!("memb-fusion-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    (Store::open(&root).unwrap(), root)
}

fn corpus_a(model: &GemmaEmbedder) -> Corpus {
    let (store, root) = open_store("a");
    let ids: Vec<u64> = NODES
        .iter()
        .map(|(t, d)| {
            store
                .remember(Draft {
                    title: (*t).into(),
                    desc: (*d).into(),
                    form: Form::Topic,
                    edges: vec![],
                    properties: BTreeMap::new(),
                })
                .unwrap()
                .id
        })
        .collect();
    let docs = NODES
        .iter()
        .zip(&ids)
        .map(|((t, d), id)| (*id, embed_doc(model, t, d)))
        .collect();
    let queries = QUERIES
        .iter()
        .enumerate()
        .map(|(i, q)| ((*q).to_string(), embed_query(model, q), Some(i)))
        .collect();
    let texts = NODES
        .iter()
        .map(|(t, d)| ((*t).to_string(), (*d).to_string()))
        .collect();
    Corpus {
        name: "A: 30 flat nodes, 30 questions",
        store,
        root,
        ids,
        docs,
        queries,
        texts,
    }
}

fn corpus_b(model: &GemmaEmbedder) -> Corpus {
    let raw = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/retrieval_corpus_b.json"),
    )
    .unwrap();
    let json: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let (store, root) = open_store("b");
    let mut by_name: BTreeMap<String, usize> = BTreeMap::new();
    let (mut ids, mut docs, mut texts) = (Vec::new(), Vec::new(), Vec::new());
    let mut nodes: Vec<&serde_json::Value> = json["nodes"].as_array().unwrap().iter().collect();
    // topics first, then knowledge, then claims, so a parent always exists before its children
    let rank = |k: &str| match k {
        "topic" => 0,
        "knowledge" | "fact" => 1,
        _ => 2,
    };
    nodes.sort_by_key(|n| rank(n["kind"].as_str().unwrap()));
    for n in nodes {
        let kind = match n["kind"].as_str().unwrap() {
            "topic" => Form::Topic,
            "knowledge" | "fact" => Form::Fact,
            _ => Form::Claim,
        };
        let parents: Vec<u64> = n["parents"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| ids[by_name[p.as_str().unwrap()]])
            .collect();
        let (title, desc) = (n["title"].as_str().unwrap(), n["desc"].as_str().unwrap());
        let id = store
            .remember(Draft {
                title: title.into(),
                desc: desc.into(),
                form: kind,
                edges: memb_core::edges_to(&parents),
                properties: BTreeMap::new(),
            })
            .unwrap()
            .id;
        by_name.insert(n["id"].as_str().unwrap().to_string(), ids.len());
        ids.push(id);
        texts.push((title.to_string(), desc.to_string()));
        // only knowledge and claim nodes are in the vector index, like the shipped hot set
        if kind != Form::Topic {
            docs.push((id, embed_doc(model, title, desc)));
        }
    }
    let queries = json["queries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|q| {
            let text = q["q"].as_str().unwrap();
            let gold = q["gold"].as_str().map(|g| by_name[g]);
            (text.to_string(), embed_query(model, text), gold)
        })
        .collect();
    Corpus {
        name: "B: 138 graph nodes (topic, knowledge, claim), 120 questions + 15 off-topic",
        store,
        root,
        ids,
        docs,
        queries,
        texts,
    }
}

/// recall@1, recall@3, recall@5 and MRR@10 over the questions that have a gold node.
fn metrics(ranked: &[(Option<usize>, Vec<usize>)]) -> [f64; 4] {
    let (mut r1, mut r3, mut r5, mut mrr, mut n) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (gold, got) in ranked {
        let Some(g) = gold else { continue };
        n += 1.0;
        if let Some(pos) = got.iter().position(|x| x == g) {
            r1 += f64::from(pos < 1);
            r3 += f64::from(pos < 3);
            r5 += f64::from(pos < 5);
            mrr += 1.0 / (pos as f64 + 1.0);
        }
    }
    [r1 / n, r3 / n, r5 / n, mrr / n]
}

/// Shipped before T039: token-overlap lexical (title x3 + description) and plain RRF of
/// the top 10 of each list.
fn legacy_lexical(c: &Corpus, q: &str) -> Vec<usize> {
    let tok = |s: &str| -> std::collections::BTreeSet<String> {
        s.split(|ch: char| !ch.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(|w| w.to_lowercase())
            .collect()
    };
    let terms = tok(q);
    let mut scored: Vec<(usize, usize)> = c
        .texts
        .iter()
        .enumerate()
        .filter_map(|(i, (t, d))| {
            let s = 3 * terms.intersection(&tok(t)).count() + terms.intersection(&tok(d)).count();
            (s > 0).then_some((s, i))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().take(10).map(|(_, i)| i).collect()
}

fn vector_order(c: &Corpus, qv: &QuantizedVec, floor: f32) -> Vec<usize> {
    let mut s: Vec<(f32, u64)> = c
        .docs
        .iter()
        .map(|(id, v)| (qv.cosine(v), *id))
        .filter(|(sc, _)| *sc > floor)
        .collect();
    s.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    s.into_iter()
        .take(10)
        .map(|(_, id)| c.ids.iter().position(|x| *x == id).unwrap())
        .collect()
}

fn run(c: &Corpus, p: &FusionParams) -> [f64; 4] {
    run_queries(c, &c.queries, p)
}

fn run_queries(
    c: &Corpus,
    queries: &[(String, QuantizedVec, Option<usize>)],
    p: &FusionParams,
) -> [f64; 4] {
    let ranked: Vec<(Option<usize>, Vec<usize>)> = queries
        .iter()
        .map(|(q, qv, gold)| {
            let got = hybrid_search_with(&c.store, q, Some(qv), &c.docs, TOP_K, FLOOR, p).unwrap();
            (
                *gold,
                got.into_iter()
                    .filter_map(|n| c.ids.iter().position(|x| *x == n.id))
                    .collect(),
            )
        })
        .collect();
    metrics(&ranked)
}

#[test]
#[ignore = "needs MEMB_BENCH_GEMMA_DIR with an installed model"]
fn fusion_sweep() {
    let model = GemmaEmbedder::new(PathBuf::from(
        std::env::var_os("MEMB_BENCH_GEMMA_DIR").expect("MEMB_BENCH_GEMMA_DIR"),
    ));
    let corpora = [corpus_a(&model), corpus_b(&model)];
    let mut report = String::from("# Hybrid fusion sweep (T039)\n\nEmbeddingGemma 2 q4, 256-wide i8, vector floor 0.60, seeds = top 10; metrics over questions with a gold node.\n");
    macro_rules! line {
        ($($arg:tt)*) => {{ let l = format!($($arg)*); println!("{l}"); let _ = writeln!(report, "{l}"); }};
    }
    let vec_only = FusionParams {
        lex_weight: 0.0,
        ..FusionParams::default()
    };
    let lex_only = FusionParams {
        vec_weight: 0.0,
        min_lex_score: 0.0,
        ..FusionParams::default()
    };
    for c in &corpora {
        line!("\n## Corpus {}\n", c.name);
        line!("| method | recall@1 | recall@3 | recall@5 | MRR@10 |");
        line!("|---|---|---|---|---|");
        let mut row = |name: &str, m: [f64; 4]| {
            line!(
                "| {name} | {:.3} | {:.3} | {:.3} | {:.3} |",
                m[0],
                m[1],
                m[2],
                m[3]
            )
        };
        let legacy_lex: Vec<_> = c
            .queries
            .iter()
            .map(|(q, _, g)| (*g, legacy_lexical(c, q)))
            .collect();
        row("lexical only, before (token overlap)", metrics(&legacy_lex));
        row(
            "lexical only, now (IDF, no filler words)",
            run(c, &lex_only),
        );
        let vec_ranked: Vec<_> = c
            .queries
            .iter()
            .map(|(_, qv, g)| (*g, vector_order(c, qv, FLOOR)))
            .collect();
        row("vectors only (floor 0.60)", metrics(&vec_ranked));
        let before: Vec<_> = c
            .queries
            .iter()
            .map(|(q, qv, g)| {
                let lex: Vec<u64> = legacy_lexical(c, q).into_iter().map(|i| c.ids[i]).collect();
                let vecs: Vec<u64> = vector_order(c, qv, FLOOR)
                    .into_iter()
                    .map(|i| c.ids[i])
                    .collect();
                (
                    *g,
                    memb_embed::reciprocal_rank_fusion(&lex, &vecs, TOP_K)
                        .into_iter()
                        .map(|id| c.ids.iter().position(|x| *x == id).unwrap())
                        .collect(),
                )
            })
            .collect();
        row(
            "hybrid before T039 (old lexical + plain RRF)",
            metrics(&before),
        );
        row(
            "hybrid, default parameters",
            run(c, &FusionParams::default()),
        );
    }

    // Keyword-style questions on corpus B: a node's title words plus the two rarest words of its
    // description, the way someone types an identifier or a remembered phrase.
    {
        let c = &corpora[1];
        let words = |s: &str| -> Vec<String> {
            s.split(|ch: char| !ch.is_alphanumeric())
                .filter(|w| w.len() > 3)
                .map(|w| w.to_lowercase())
                .collect()
        };
        let mut df: BTreeMap<String, usize> = BTreeMap::new();
        for (t, d) in &c.texts {
            let all: std::collections::BTreeSet<String> =
                words(t).into_iter().chain(words(d)).collect();
            for w in all {
                *df.entry(w).or_default() += 1;
            }
        }
        let ranked_rare = |i: usize| -> Vec<String> {
            let mut rare: Vec<String> = words(&c.texts[i].1)
                .into_iter()
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            rare.sort_by_key(|w| (df[w], w.clone()));
            rare
        };
        let gold_ids: Vec<usize> = (0..c.texts.len())
            .filter(|i| c.docs.iter().any(|(id, _)| *id == c.ids[*i]))
            .collect();
        type Style<'a> = Box<dyn Fn(usize) -> String + 'a>;
        let styles: [(&str, Style<'_>); 3] = [
            (
                "title + the two rarest description words",
                Box::new(|i| {
                    format!(
                        "{} {}",
                        c.texts[i].0,
                        ranked_rare(i)
                            .into_iter()
                            .take(2)
                            .collect::<Vec<_>>()
                            .join(" ")
                    )
                }),
            ),
            (
                "the two rarest description words only",
                Box::new(|i| {
                    ranked_rare(i)
                        .into_iter()
                        .take(2)
                        .collect::<Vec<_>>()
                        .join(" ")
                }),
            ),
            (
                "one rare word inside filler",
                Box::new(|i| format!("what is the thing about {} that we do", ranked_rare(i)[0])),
            ),
        ];
        for (label, make) in &styles {
            let keyword_queries: Vec<(String, QuantizedVec, Option<usize>)> = gold_ids
                .iter()
                .map(|&i| {
                    let q = make(i);
                    (q.clone(), embed_query(&model, &q), Some(i))
                })
                .collect();
            line!(
                "
## Keyword-style questions on corpus B ({} questions: {label})
",
                keyword_queries.len()
            );
            line!("| method | recall@1 | recall@3 | recall@5 | MRR@10 |");
            line!("|---|---|---|---|---|");
            let mut row = |name: &str, m: [f64; 4]| {
                line!(
                    "| {name} | {:.3} | {:.3} | {:.3} | {:.3} |",
                    m[0],
                    m[1],
                    m[2],
                    m[3]
                )
            };
            row(
                "lexical only (IDF)",
                run_queries(c, &keyword_queries, &lex_only),
            );
            row("vectors only", run_queries(c, &keyword_queries, &vec_only));
            row(
                "hybrid, default parameters",
                run_queries(c, &keyword_queries, &FusionParams::default()),
            );
            row(
                "hybrid, no lexical gate",
                run_queries(
                    c,
                    &keyword_queries,
                    &FusionParams {
                        min_lex_score: 0.0,
                        ..FusionParams::default()
                    },
                ),
            );
        }
    }

    line!(
        "
## Vector-only at other floors (recall@1 / recall@5 / MRR)
"
    );
    line!("| floor | A | B |");
    line!("|---|---|---|");
    for f in [-1.0f32, 0.25, 0.4, 0.5, 0.6] {
        let cell = |c: &Corpus| {
            let m = metrics(
                &c.queries
                    .iter()
                    .map(|(_, qv, g)| (*g, vector_order(c, qv, f)))
                    .collect::<Vec<_>>(),
            );
            format!("{:.3} / {:.3} / {:.3}", m[0], m[2], m[3])
        };
        line!("| {f} | {} | {} |", cell(&corpora[0]), cell(&corpora[1]));
    }

    if std::env::var_os("MEMB_BENCH_SKIP_GRID").is_some() {
        for c in &corpora {
            let _ = std::fs::remove_dir_all(&c.root);
        }
        if let Some(out) = std::env::var_os("MEMB_BENCH_OUT") {
            std::fs::write(out, report).unwrap();
        }
        return;
    }
    // the grid, ranked by the mean of both corpora's MRR
    line!("\n## Grid (lexical weight, minimum lexical score, graph weight; vector weight 1)\n");
    line!("| lex w | min lex score | graph | A r@1 | A MRR | B r@1 | B r@3 | B MRR | mean MRR |");
    line!("|---|---|---|---|---|---|---|---|---|");
    let mut rows: Vec<(f64, String)> = Vec::new();
    for lex_weight in [0.6, 1.0] {
        for min_lex_score in [0.3, 0.4, 0.5, 0.6] {
            for (graph_weight, graph_adds_nodes) in [(0.0, false), (0.1, false)] {
                let p = FusionParams {
                    lex_weight,
                    min_lex_score,
                    graph_weight,
                    graph_adds_nodes,
                    ..FusionParams::default()
                };
                let (a, b) = (run(&corpora[0], &p), run(&corpora[1], &p));
                let mean = (a[3] + b[3]) / 2.0;
                rows.push((mean, format!("| {lex_weight} | {min_lex_score} | {graph_weight}{} | {:.3} | {:.3} | {:.3} | {:.3} | {:.3} | {mean:.3} |", if graph_adds_nodes { " +parents" } else { "" }, a[0], a[3], b[0], b[1], b[3])));
            }
        }
    }
    rows.sort_by(|x, y| y.0.total_cmp(&x.0));
    for (_, r) in &rows {
        line!("{r}");
    }
    for c in &corpora {
        let _ = std::fs::remove_dir_all(&c.root);
    }
    if let Some(out) = std::env::var_os("MEMB_BENCH_OUT") {
        std::fs::write(out, report).unwrap();
    }
}
