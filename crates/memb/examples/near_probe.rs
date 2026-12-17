//! Cosines between the facts and claims of a COPY of a data folder, closest pairs first: what
//! `memb_rag::nearly_same` is set by.
//! `cargo run --release -p memb --example near_probe -- <folder> <how many>`.
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let store = memb_store::Store::open(std::path::Path::new(&args[1])).unwrap();
    let (_, nodes) = memb_rag::node_vectors(&store)
        .unwrap()
        .expect("no embedding backend");
    let all = store.load_all_nodes().unwrap();
    let mut pairs = Vec::new();
    for (i, (a, va)) in nodes.iter().enumerate() {
        for (b, vb) in &nodes[i + 1..] {
            if all[a].form == all[b].form {
                pairs.push((va.cosine(vb), *a, *b));
            }
        }
    }
    pairs.sort_by(|x, y| y.0.total_cmp(&x.0));
    for (s, a, b) in pairs.iter().take(args[2].parse().unwrap()) {
        println!("{s:.3} #{a} {} | #{b} {}", all[a].title, all[b].title);
    }
}
