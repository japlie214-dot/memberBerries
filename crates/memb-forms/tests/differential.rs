//! "Zero behaviour change" for the Memory Pocket (design section 4.4): the generic form check on
//! the compiled-in built-in definitions gives the same accept or reject, and on accept the same
//! stored edges, title, desc and properties, as today's write path, which is the oracle. The
//! oracle is the real `Store::remember` on a throwaway store (core validation plus the store's
//! target check), not a copy of it.

use memb_core::{Draft, EdgeDir, EdgeSpec, Form, Node, NodeStatus};
use memb_forms::{builtin_form, validate_node, FormNodeInput, TargetInfo};
use memb_store::Store;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "memb-forms-{tag}-{}-{}",
            std::process::id(),
            nanos()
        ));
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

fn draft(
    form: Form,
    title: &str,
    desc: &str,
    edges: Vec<EdgeSpec>,
    properties: BTreeMap<String, Value>,
) -> Draft {
    Draft {
        title: title.into(),
        desc: desc.into(),
        form,
        edges,
        properties,
    }
}

/// A small store with every kind of edge target: active, retracted and superseded nodes of each
/// form.
fn seed(store: &Store) -> Vec<u64> {
    let p = BTreeMap::new;
    let t1 = store
        .remember(draft(
            Form::Topic,
            "Windows paths",
            "Paths on Windows.",
            vec![],
            p(),
        ))
        .unwrap()
        .id;
    let t2 = store
        .remember(draft(
            Form::Topic,
            "Daemon task",
            "The logon task.",
            vec![],
            p(),
        ))
        .unwrap()
        .id;
    let t3 = store
        .remember(draft(
            Form::Topic,
            "Unused",
            "Will be retracted.",
            vec![],
            p(),
        ))
        .unwrap()
        .id;
    store.retract(t3, None, false).unwrap();
    let f1 = store
        .remember(draft(
            Form::Fact,
            "Exe path",
            "The exe lives in the package.",
            vec![EdgeSpec::to(t1)],
            p(),
        ))
        .unwrap()
        .id;
    let f2 = store
        .remember(draft(
            Form::Fact,
            "Logon fails",
            "0x80070002 at logon.",
            vec![EdgeSpec::to(t2)],
            p(),
        ))
        .unwrap()
        .id;
    let f3 = store
        .remember(draft(
            Form::Fact,
            "Old fact",
            "Will be retracted.",
            vec![EdgeSpec::to(t2)],
            p(),
        ))
        .unwrap()
        .id;
    store.retract(f3, None, false).unwrap();
    let c1 = store
        .remember(draft(
            Form::Claim,
            "Move the exe",
            "Moving it fixes logon.",
            vec![EdgeSpec::to(f1)],
            p(),
        ))
        .unwrap()
        .id;
    let c2 = store
        .supersede(
            c1,
            draft(
                Form::Claim,
                "Move the exe out",
                "Moving it out fixes logon.",
                vec![EdgeSpec::to(f1), EdgeSpec::to(f2)],
                p(),
            ),
        )
        .unwrap()
        .id;
    vec![t1, t2, t3, f1, f2, f3, c1, c2, 999]
}

/// More active topics and facts, so that drafts with up to 10 distinct targets exist.
fn widen(store: &Store, pool: &[u64]) -> (Vec<u64>, Vec<u64>) {
    let p = BTreeMap::new;
    let mut topics = vec![pool[0], pool[1]];
    let mut facts = vec![pool[3], pool[4]];
    for i in 0..9 {
        let t = store
            .remember(draft(
                Form::Topic,
                &format!("Topic {i}"),
                "A topic.",
                vec![],
                p(),
            ))
            .unwrap()
            .id;
        topics.push(t);
        facts.push(
            store
                .remember(draft(
                    Form::Fact,
                    &format!("Fact {i}"),
                    "A fact.",
                    vec![EdgeSpec::to(t)],
                    p(),
                ))
                .unwrap()
                .id,
        );
    }
    (topics, facts)
}

fn lookup(all: &BTreeMap<u64, Node>) -> impl Fn(u64) -> Option<TargetInfo> + '_ {
    |id| {
        all.get(&id).map(|n| TargetInfo {
            form: serde_json::to_value(n.form)
                .unwrap()
                .as_str()
                .unwrap()
                .to_string(),
            active: n.status == NodeStatus::Active,
        })
    }
}

/// A tiny deterministic generator, so a failure reproduces.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn pick<T: Clone>(&mut self, xs: &[T]) -> T {
        xs[(self.next() as usize) % xs.len()].clone()
    }
}

struct Tally {
    cases: usize,
    accepted: usize,
}

fn compare(store: &Store, all: &BTreeMap<u64, Node>, d: Draft, tally: &mut Tally) {
    let form_name = serde_json::to_value(d.form).unwrap();
    let def = builtin_form(form_name.as_str().unwrap()).unwrap();
    let generic = validate_node(
        def,
        FormNodeInput {
            title: &d.title,
            desc: &d.desc,
            edges: &d.edges,
            properties: &d.properties,
        },
        lookup(all),
    );
    let label = format!("{d:?}");
    let oracle = store.remember(d);
    tally.cases += 1;
    match (oracle, generic) {
        (Ok(node), Ok(valid)) => {
            tally.accepted += 1;
            assert_eq!(node.edges, valid.edges, "stored edges differ for {label}");
            assert_eq!(
                (node.title, node.desc, node.properties),
                (valid.title, valid.desc, valid.properties),
                "{label}"
            );
        }
        (Err(_), Err(_)) => {}
        (Ok(_), Err(e)) => panic!("today accepts, the form check refuses ({e}): {label}"),
        (Err(e), Ok(_)) => panic!("today refuses ({e}), the form check accepts: {label}"),
    }
}

#[test]
fn the_builtin_forms_agree_with_the_compiled_write_path() {
    let dir = TempDir::new("diff");
    let store = Store::open(&dir.0).unwrap();
    let pool = seed(&store);
    let (topics, facts) = widen(&store, &pool);
    let all = store.load_all_nodes().unwrap();
    let forms = [Form::Topic, Form::Fact, Form::Claim];
    let labels: Vec<Option<String>> = vec![
        None,
        Some("about".into()),
        Some("cites".into()),
        Some("refutes".into()),
        Some(" x ".into()),
        Some("elevenchars".into()),
        Some(String::new()),
        Some("a\u{7}b".into()),
    ];
    let dirs = [EdgeDir::Out, EdgeDir::In, EdgeDir::Both];
    let none = BTreeMap::new;
    let mut tally = Tally {
        cases: 0,
        accepted: 0,
    };

    // Every form with no edges, and with every single edge.
    for &form in &forms {
        compare(
            &store,
            &all,
            draft(form, "t", "d", vec![], none()),
            &mut tally,
        );
        for &to in &pool {
            for label in &labels {
                for &dir in &dirs {
                    compare(
                        &store,
                        &all,
                        draft(
                            form,
                            "t",
                            "d",
                            vec![EdgeSpec {
                                to,
                                label: label.clone(),
                                dir,
                            }],
                            none(),
                        ),
                        &mut tally,
                    );
                }
            }
        }
    }

    // Many edges: counts 0 to 10 and past the cap, repeats, mixed targets, labels and directions.
    let mut rng = Lcg(0x5eed);
    for _ in 0..2500 {
        let form = rng.pick(&forms);
        let n = rng.pick(&[0usize, 1, 2, 2, 3, 4, 5, 7, 8, 8, 9, 10, 33]);
        // Lean towards the targets a form accepts so that the accept side is well covered.
        let preferred: Vec<u64> = match form {
            Form::Topic | Form::Custom(_) => pool.clone(),
            Form::Fact => topics.clone(),
            Form::Claim => facts.clone(),
        };
        let edges = (0..n)
            .map(|_| {
                let to = if rng.next().is_multiple_of(12) {
                    rng.pick(&pool)
                } else {
                    rng.pick(&preferred)
                };
                let label = if rng.next().is_multiple_of(4) {
                    rng.pick(&labels)
                } else {
                    None
                };
                let dir = if rng.next().is_multiple_of(10) {
                    rng.pick(&dirs)
                } else {
                    EdgeDir::Out
                };
                EdgeSpec { to, label, dir }
            })
            .collect();
        compare(
            &store,
            &all,
            draft(form, "t", "d", edges, none()),
            &mut tally,
        );
    }

    // Text and property rules, which the built-in forms leave to the global checks.
    let fact_edge = || vec![EdgeSpec::to(pool[0])];
    let t160 = "x".repeat(160);
    let t161 = "x".repeat(161);
    let texts: Vec<(&str, String, BTreeMap<String, Value>)> = vec![
        ("  padded title  ", "  padded desc \n".into(), none()),
        ("", "d".into(), none()),
        ("t", "   ".into(), none()),
        ("line\nbreak", "d".into(), none()),
        ("t", "tab\tand\nnewline".into(), none()),
        ("t", "bell\u{7}".into(), none()),
        (&t160, "d".into(), none()),
        (&t161, "d".into(), none()),
        ("t", "d".repeat(4096), none()),
        ("t", "d".repeat(4097), none()),
        ("t", "password: hunter2hunter2".into(), none()),
        (
            "t",
            "d".into(),
            serde_json::from_value(json!({"owner": "me", "n": 3, "nested": {"a": [1, 2]}}))
                .unwrap(),
        ),
        (
            "t",
            "d".into(),
            serde_json::from_value(json!({"token": "api_key=abcdefgh12345678"})).unwrap(),
        ),
        (
            "t",
            "d".into(),
            serde_json::from_value(json!({"big": "x".repeat(4100)})).unwrap(),
        ),
    ];
    for (title, desc, props) in texts {
        for &form in &forms {
            let edges = if form == Form::Fact {
                fact_edge()
            } else if form == Form::Claim {
                vec![EdgeSpec::to(pool[3])]
            } else {
                vec![]
            };
            compare(
                &store,
                &all,
                draft(form, title, &desc, edges, props.clone()),
                &mut tally,
            );
        }
    }

    eprintln!(
        "differential: {} cases, {} accepted by both, {} refused by both",
        tally.cases,
        tally.accepted,
        tally.cases - tally.accepted
    );
    assert!(tally.cases > 2000);
    assert!(
        tally.accepted > 400,
        "the corpus must exercise the accept side too ({} accepted)",
        tally.accepted
    );
}

#[test]
fn hygiene_warnings_match_for_the_builtins() {
    let none = BTreeMap::new();
    let samples = [
        "Short and durable.".to_string(),
        "A durable sentence about the orchard. ".repeat(60),
        (0..10)
            .map(|i| format!("2026-12-01 10:0{i}:00 INFO worker {i} finished"))
            .collect::<Vec<_>>()
            .join("\n"),
        "- [ ] a\n- [ ] b\n- [x] c\nTODO d".into(),
        "Logs are in C:\\tmp\\run1 for now.".into(),
    ];
    for text in samples {
        let def = builtin_form("topic").unwrap();
        let valid = validate_node(
            def,
            FormNodeInput {
                title: "t",
                desc: &text,
                edges: &[],
                properties: &none,
            },
            |_| None,
        )
        .unwrap();
        assert_eq!(valid.warnings, memb_core::hygiene_warnings(&text));
    }
}
