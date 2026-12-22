//! How alike lessons look to the embedding backend: what `memb_rag::LESSONS_ALIKE` is set by.
//! `cargo run --release -p memb --example lesson_probe -- scripts/battle-curator/lesson_groups.json`
//! (`MEMB_GEMMA_MODEL_DIR` names the model). Lessons of one group say the same.
use serde_json::Value;
fn main() {
    let file = std::env::args().nth(1).expect("the lesson file");
    let all: Vec<Value> = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    let s = |v: &Value, k: &str| v[k].as_str().unwrap_or("").to_owned();
    for (name, long) in [("title and desc", false), ("with when and aim", true)] {
        let vecs: Vec<_> = all
            .iter()
            .map(|l| {
                let mut desc = s(l, "desc");
                if long {
                    desc = format!("{desc} When: {}. Aim: {}.", s(l, "when"), s(l, "aim"));
                }
                memb_rag::embed_node(&s(l, "title"), &desc)
                    .unwrap()
                    .expect("no embedding backend")
                    .1
            })
            .collect();
        let mut pairs = Vec::new();
        for i in 0..all.len() {
            for j in i + 1..all.len() {
                let same = all[i]["group"] == all[j]["group"];
                pairs.push((vecs[i].cosine(&vecs[j]), same, i, j));
            }
        }
        pairs.sort_by(|a, b| b.0.total_cmp(&a.0));
        println!("== {name}");
        for limit in [memb_core::LESSONS_ALIKE, memb_core::LESSON_NEAR] {
            let of = |same: bool| pairs.iter().filter(move |p| p.1 == same);
            let hit = |same: bool| of(same).filter(|p| p.0 >= limit).count();
            println!(
                "{limit}: {} of {} that say the same, {} of {} others",
                hit(true),
                of(true).count(),
                hit(false),
                of(false).count()
            );
        }
        let mut different = 0;
        for (c, same, i, j) in &pairs {
            different += usize::from(!same);
            if *same || different <= 12 {
                let mark = if *same { "SAME " } else { "other" };
                println!(
                    "{c:.3} {mark} {} | {}",
                    s(&all[*i], "title"),
                    s(&all[*j], "title")
                );
            }
        }
    }
}
