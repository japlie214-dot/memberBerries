//! `memb embed-service [run|status|stop]`: the shared resident embedding model (T042).
//!
//! Every memb process on this machine (each host's MCP server, every hook) asks this one
//! process for vectors over a per-user named pipe, so there is one model in memory and no
//! model load per hook. The daemon starts it when it starts itself and keeps it
//! (`embeddings.keep_loaded`): loading takes about 3 seconds, which a person waits for at their next
//! prompt. Without that it starts on demand and exits, with the model, when nothing has asked for a
//! while.
use memb_embed::gemma::GemmaEmbedder;
use memb_embed::service::{call, pipe_name, serve, CallError, Request, Response};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

const DEFAULT_IDLE_SECS: u64 = 900;

fn idle_exit() -> Duration {
    let secs = std::env::var("MEMB_EMBED_SERVICE_IDLE_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|s| *s >= 1);
    Duration::from_secs(secs.unwrap_or(DEFAULT_IDLE_SECS))
}

/// Whether `version` came before this program's own.
fn older(version: &str) -> bool {
    let parts = |v: &str| -> Vec<u64> { v.split('.').map(|p| p.parse().unwrap_or(0)).collect() };
    parts(version) < parts(env!("CARGO_PKG_VERSION"))
}

/// Keeps the service of this version, or a newer one, running from now on; the daemon calls it on a thread of
/// its own. `ready` says whether there is a model to load, and gets one if it can.
pub fn keep(root: &Path, ready: impl Fn() -> bool) {
    let name = pipe_name(root);
    let pause = (idle_exit() / 3).clamp(Duration::from_millis(200), Duration::from_secs(60));
    // A model that is not there, or does not start, is not tried again every minute.
    let mut wait = pause;
    loop {
        let up = match call(&name, &Request::Ping, Duration::from_secs(5)) {
            // Left over from an older version: as it is asked every minute, it would never end. A
            // newer one stays, or a daemon that is about to be replaced would keep ending it.
            Ok(r) if r.ok && older(r.version.as_deref().unwrap_or("")) => {
                let _ = call(&name, &Request::Shutdown, Duration::from_secs(5));
                std::thread::sleep(Duration::from_millis(500));
                false
            }
            Ok(_) => true,
            Err(CallError::Failed(_)) => true, // busy
            Err(CallError::NotRunning) => false,
        };
        // Not only started: the first vector loads the model.
        let up = up || (ready() && matches!(memb_rag::embed_text("memb", false), Ok(Some(_))));
        wait = if up {
            pause
        } else {
            (wait * 2).min(Duration::from_secs(3600))
        };
        std::thread::sleep(wait);
    }
}

pub fn run(root: &Path, args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        None | Some("run") if args.len() <= 1 => serve_forever(root),
        Some("status") if args.len() == 1 => status(root),
        Some("stop") if args.len() == 1 => stop(root),
        _ => {
            eprintln!("Usage: memb embed-service [run|status|stop]");
            2
        }
    }
}

fn serve_forever(root: &Path) -> i32 {
    std::env::set_var("MEMB_IN_SERVICE", "1");
    let Some(directory) = std::env::var_os("MEMB_GEMMA_MODEL_DIR").map(std::path::PathBuf::from)
    else {
        eprintln!("memb: no local embedding model is configured; run `memb models install`");
        return 1;
    };
    let embedder = Arc::new(GemmaEmbedder::new(directory));
    let handler = {
        Arc::new(move |request: Request| match request {
            Request::Ping => Response {
                ok: true,
                version: Some(env!("CARGO_PKG_VERSION").into()),
                pid: Some(std::process::id()),
                ..Response::default()
            },
            Request::Shutdown => {
                std::thread::spawn(|| {
                    std::thread::sleep(Duration::from_millis(200));
                    std::process::exit(0);
                });
                Response {
                    ok: true,
                    ..Response::default()
                }
            }
            Request::Embed { text, query } => match embedder.embed_tagged(&text, query) {
                Ok((tag, vector)) => Response {
                    ok: true,
                    tag: Some(tag),
                    vector: Some(vector),
                    ..Response::default()
                },
                Err(reason) => Response::failure(reason),
            },
        })
    };
    match serve(&pipe_name(root), handler, idle_exit()) {
        Ok(()) => 0,
        Err(e) => {
            // Another service already owns the pipe: that is fine, there is one.
            eprintln!("memb: embedding service not started: {}", e.kind());
            0
        }
    }
}

fn status(root: &Path) -> i32 {
    match call(&pipe_name(root), &Request::Ping, Duration::from_secs(3)) {
        Ok(r) if r.ok => {
            println!(
                "running: memb {} (pid {})",
                r.version.unwrap_or_default(),
                r.pid.unwrap_or(0)
            );
            0
        }
        Ok(r) => {
            println!("unhealthy: {}", r.error.unwrap_or_default());
            1
        }
        Err(CallError::NotRunning) => {
            println!("not running (it starts when a search needs it)");
            0
        }
        Err(e) => {
            println!("unreachable: {e}");
            1
        }
    }
}

fn stop(root: &Path) -> i32 {
    match call(&pipe_name(root), &Request::Shutdown, Duration::from_secs(5)) {
        Ok(_) => {
            println!("stopped");
            0
        }
        Err(CallError::NotRunning) => {
            println!("not running");
            0
        }
        Err(e) => {
            eprintln!("memb: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::older;

    #[test]
    fn only_a_service_of_an_older_version_is_replaced() {
        assert!(older("0.68.1") && older("0.9.0") && older(""));
        assert!(!older(env!("CARGO_PKG_VERSION")) && !older("999.0.0"));
    }
}
