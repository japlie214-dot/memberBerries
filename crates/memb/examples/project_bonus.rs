//! What the bonus for the project of the working folder does to the search as it ships, on a COPY
//! of a data folder whose nodes carry `projects`. For each line `<wanted id>|<project>|<request>`
//! it runs `memb_rag::search` without a project, from the folder of the wanted node's project and
//! from the folder of every other one. A line without an id (`||<request>`) is small talk: for it
//! `memb_rag::recall` is asked, which should show nothing from any folder.
//! `cargo run --release -p memb --example project_bonus -- <folder> <requests> [sizes]`.
use memb_rag::project;
use std::collections::BTreeSet;

/// The same search with other sizes of the bonus.
fn sizes(
    store: &memb_store::Store,
    names: &BTreeSet<String>,
    text: &str,
    go: &dyn Fn(Option<&str>),
) {
    let (_, vectors) = memb_rag::node_vectors(store).unwrap().unwrap();
    let (top_k, floor) = memb_rag::retrieval_params(memb_rag::Backend::Gemma);
    let edges = memb_rag::EdgeSearch::from_env();
    let mut asked = Vec::new();
    for line in text.lines() {
        let f: Vec<&str> = line.splitn(3, '|').collect();
        if let Ok(id) = f[0].parse::<u64>() {
            let (_, v) = memb_rag::embed_text(f[2], true).unwrap().unwrap();
            asked.push((id, f[1], f[2], v));
        }
    }
    for project_bonus in [0.0, 0.1, 0.15, 0.25, 0.4, 0.6, 1.0] {
        let params = memb_rag::FusionParams {
            project_bonus,
            ..Default::default()
        };
        let (mut own, mut other) = ([0; 3], [0; 3]);
        for name in names {
            go(Some(name));
            for (id, home, q, v) in &asked {
                let found = memb_rag::hybrid_search_edges(
                    store,
                    q,
                    Some(v),
                    &vectors,
                    top_k,
                    floor,
                    &params,
                    &edges,
                )
                .unwrap();
                let rank = found.iter().position(|n| n.id == *id);
                let at_home = project::same_name(name, home);
                let sum = if at_home { &mut own } else { &mut other };
                sum[0] += usize::from(rank == Some(0));
                sum[1] += usize::from(rank.is_some_and(|r| r < 5));
                sum[2] += 1;
            }
        }
        let share = |s: [usize; 3], i: usize| 100.0 * s[i] as f64 / s[2].max(1) as f64;
        println!(
            "bonus {project_bonus:.2}: own project first {:.1} %, top five {:.1} % | another first {:.1} %, top five {:.1} %",
            share(own, 0), share(own, 1), share(other, 0), share(other, 1)
        );
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let store = memb_store::Store::open(std::path::Path::new(&args[1])).unwrap();
    let nodes = store.load_all_nodes().unwrap();
    let names: BTreeSet<String> = nodes
        .values()
        .filter_map(project::named)
        .flatten()
        .collect();
    assert!(!names.is_empty(), "no node names a project");
    assert!(
        memb_rag::complete_index(&store, std::time::Duration::from_secs(120)),
        "no vectors"
    );
    // A folder that does not exist has no repository: its own name is the project.
    let go = |name: Option<&str>| {
        let folder = name.map(|n| std::env::temp_dir().join("no-such-folder").join(n));
        project::work_in(folder.as_deref());
    };
    let text = std::fs::read_to_string(&args[2]).unwrap();
    if args.get(3).is_some_and(|a| a == "sizes") {
        return sizes(&store, &names, &text, &go);
    }
    // first, among the first five, count
    let (mut none, mut own, mut other) = ([0; 3], [0; 3], [0; 3]);
    let (mut talk, mut shown) = (0, [0; 2]);
    for line in text.lines() {
        let mut f = line.splitn(3, '|');
        let (id, home, q) = (f.next().unwrap(), f.next().unwrap(), f.next().unwrap());
        let Ok(id) = id.parse::<u64>() else {
            talk += 1;
            go(None);
            shown[0] += usize::from(
                !memb_rag::recall(&store, q, &Default::default())
                    .unwrap()
                    .nodes
                    .is_empty(),
            );
            for name in &names {
                go(Some(name));
                let found = memb_rag::recall(&store, q, &Default::default())
                    .unwrap()
                    .nodes;
                shown[1] += usize::from(!found.is_empty());
            }
            continue;
        };
        let ask = |name: Option<&str>, sum: &mut [usize; 3]| {
            go(name);
            let found = memb_rag::search(&store, q).unwrap();
            let rank = found.iter().position(|n| n.id == id);
            sum[0] += usize::from(rank == Some(0));
            sum[1] += usize::from(rank.is_some_and(|r| r < 5));
            sum[2] += 1;
        };
        ask(None, &mut none);
        for name in &names {
            let at_home = project::same_name(name, home);
            let sum = if at_home { &mut own } else { &mut other };
            ask(Some(name), sum);
        }
    }
    for (what, sum) in [
        ("no project", none),
        ("own project", own),
        ("another", other),
    ] {
        let share = |n: usize| 100.0 * n as f64 / sum[2].max(1) as f64;
        println!(
            "{what:12} {:4} searches: first {:.1} %, top five {:.1} %",
            sum[2],
            share(sum[0]),
            share(sum[1])
        );
    }
    println!(
        "small talk: {talk} messages; recall showed something for {} without a project, and in {} of {} tries from a project folder",
        shown[0],
        shown[1],
        talk * names.len()
    );
}
