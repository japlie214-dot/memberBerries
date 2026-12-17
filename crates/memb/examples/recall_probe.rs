//! Raw scores behind recall, on a COPY of a data folder: for each line of a prompt file
//! (`<ids that should be found, comma separated, or ->|<prompt>`) the best cosines, the rank of
//! the wanted node and the best keyword score.
//! `cargo run --release -p memb --example recall_probe -- <folder> <prompt file>`.
use memb_store::Store;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let store = Store::open(std::path::Path::new(&args[1])).unwrap();
    let nodes = match memb_rag::node_vectors(&store).unwrap() {
        Some((_, nodes)) => nodes,
        None => panic!("no embedding backend"),
    };
    let all = store.load_all_nodes().unwrap();
    for line in std::fs::read_to_string(&args[2]).unwrap().lines() {
        let Some((want, prompt)) = line.split_once('|') else {
            continue;
        };
        let want: Vec<u64> = want
            .split(',')
            .filter_map(|w| w.trim().parse().ok())
            .collect();
        let (_, q) = memb_rag::embed_text(prompt, true).unwrap().unwrap();
        let mut s: Vec<(f32, u64)> = nodes.iter().map(|(id, v)| (q.cosine(v), *id)).collect();
        s.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mean = s.iter().map(|x| x.0).sum::<f32>() / s.len() as f32;
        let hit = s.iter().position(|(_, id)| want.contains(id));
        let lex = Store::lexical_scored_in(&all, prompt, 3, None).unwrap();
        println!(
            "{} top {:.3} {:.3} {:.3} mean {:.3} wanted {} lex {:.2} | {}",
            if want.is_empty() { "NONE" } else { "NEED" },
            s[0].0,
            s[1].0,
            s[4].0,
            mean,
            hit.map_or("-".into(), |i| format!("#{} {:.3}", i + 1, s[i].0)),
            lex.first().map_or(0.0, |x| x.1),
            prompt.chars().take(60).collect::<String>()
        );
    }
}
