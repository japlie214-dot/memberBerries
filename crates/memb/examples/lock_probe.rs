//! Times store calls on a COPY of a data folder: alone, with several processes opening at once, and
//! while other processes make one call after another (the shape of a curation run or an index
//! build): `cargo run --release -p memb --example lock_probe -- <folder>`.
use memb_store::Store;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn spawn(root: &Path, role: &str) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .arg(root)
        .arg(role)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap()
}

/// `n` processes that each open the store once; prints how long they waited and who gave up.
fn open_at_once(root: &Path, n: usize, name: &str) {
    let children: Vec<Child> = (0..n).map(|_| spawn(root, "open")).collect();
    let (mut waits, mut gave_up) = (Vec::new(), 0);
    for c in children {
        let text = String::from_utf8(c.wait_with_output().unwrap().stdout).unwrap();
        let (ms, ok) = text.trim().split_once(' ').unwrap();
        waits.push(ms.parse::<u128>().unwrap());
        gave_up += usize::from(ok != "ok");
    }
    waits.sort_unstable();
    println!(
        "{name:<34} median {:>5} ms  worst {:>5} ms  gave up {gave_up} of {n}",
        waits[n / 2],
        waits[n - 1]
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let root = Path::new(&args[1]);
    match args.get(2).map(String::as_str) {
        Some("open") => {
            let start = Instant::now();
            let ok = Store::open(root).is_ok();
            let text = if ok { "ok" } else { "busy" };
            println!("{} {text}", start.elapsed().as_millis());
            return;
        }
        Some("loop") => {
            let store = Store::open(root).unwrap();
            loop {
                let _ = store.with_db(|_| Ok(()));
            }
        }
        Some("die") => {
            let store = Store::open(root).unwrap();
            let _ = store.with_db(|_| -> Result<(), String> { std::process::abort() });
        }
        _ => {}
    }
    let time = |name: &str, times: usize, f: &dyn Fn()| {
        let mut all: Vec<u128> = (0..times)
            .map(|_| {
                let start = Instant::now();
                f();
                start.elapsed().as_millis()
            })
            .collect();
        all.sort_unstable();
        println!(
            "{name:<34} median {:>5} ms  worst {:>5} ms",
            all[times / 2],
            all[times - 1]
        );
    };
    let store = Store::open(root).unwrap();
    time("one call, nothing else running", 20, &|| {
        store.with_db(|_| Ok(())).unwrap()
    });
    let _ = spawn(root, "die").wait();
    time("first open after a killed process", 1, &|| {
        Store::open(root).map(|_| ()).unwrap()
    });
    open_at_once(root, 8, "8 sessions starting together");
    for busy in [1, 2, 4] {
        let mut loops: Vec<Child> = (0..busy).map(|_| spawn(root, "loop")).collect();
        std::thread::sleep(Duration::from_secs(2));
        open_at_once(root, 8, &format!("8 starting beside {busy} busy"));
        for c in &mut loops {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}
