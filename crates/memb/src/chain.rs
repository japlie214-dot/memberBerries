//! The curator's chain, explained and tried out. Only a program that works as an agent with memb's
//! tools curates, and memb knows it by its name: behind a script it does not. So memb says how it
//! runs each command wherever one is set or checked, and `memb curate --test` shows it.
use crate::config::Config;
use memb_core::{Draft, Form};
use memb_scroll::{Role, ScrollLimits};
use memb_store::Store;
use serde_json::Value;
use std::io::Write;
use std::path::Path;

/// The settings whose change is answered with how each model runs.
pub const KEYS: [&str; 5] = [
    "curator.cli_command",
    "curator.fallback_command",
    "curator.fallback_command_2",
    "curator.fallback_command_3",
    "curator.protocol",
];

/// Programs memb can run as an agent with its curator tools.
const AGENTS: [&str; 4] = ["claude", "opencode", "agy", "codex"];

/// How memb runs one model command.
#[derive(Debug, PartialEq)]
pub struct Way {
    pub agent: bool,
    /// It does not curate, or cannot work as it is.
    pub doubtful: bool,
    pub text: String,
}

/// The name of a program without its folder and extension, as `build_backend` compares it.
fn stem(word: &str) -> String {
    Path::new(word)
        .file_stem()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// How memb runs `command`. The text names programs only, never the rest of the command.
pub fn way(command: &str) -> Way {
    let words: Vec<&str> = command.split_whitespace().collect();
    let program = words.first().map(|w| stem(w)).unwrap_or_default();
    if memb_curator::backend::free_opencode_model(&words) {
        return Way {
            agent: true,
            doubtful: true,
            text: format!("does not work: {}", memb_curator::backend::REFUSED),
        };
    }
    if AGENTS.contains(&program.as_str()) {
        return Way {
            agent: true,
            doubtful: false,
            text: "runs as an agent with memb's curator tools".into(),
        };
    }
    let inner = words
        .iter()
        .skip(1)
        .map(|w| stem(w))
        .find(|s| AGENTS.contains(&s.as_str()));
    let text = match inner {
        Some(inner) => format!("does not curate: memb sees `{program}`, not `{inner}`, and cannot give it memb's tools. Leave out what stands before `{inner}`"),
        None => "does not curate: memb can give its tools to `claude`, `opencode`, `agy` and `codex` only. Name one of them itself, with no script and no API key, for example `claude -p --model claude-haiku-5-5 --effort medium`".into(),
    };
    Way {
        agent: false,
        doubtful: true,
        text,
    }
}

/// Said about a setting that older versions had: one prompt, and the result read from the answer.
pub const TEXT_IS_GONE: &str = "curator.protocol = \"text\" has no effect any more: every curator works as an agent; `memb config unset curator.protocol` removes the line";

fn commands(cfg: &Config) -> Vec<&str> {
    std::iter::once(cfg.curator.cli_command.as_str())
        .chain(cfg.curator.fallbacks())
        .collect()
}

/// One line for each model of the chain, in the order they are tried.
pub fn lines(cfg: &Config) -> Vec<String> {
    let line = |(i, command): (usize, &&str)| {
        let program = command.split_whitespace().next().unwrap_or("");
        let way = way(command);
        let mark = if way.doubtful { "CHECK " } else { "" };
        format!("  {} {mark}{}: {}", i + 1, stem(program), way.text)
    };
    let mut all: Vec<String> = commands(cfg).iter().enumerate().map(line).collect();
    if cfg.curator.protocol == "text" {
        all.push(format!("  {TEXT_IS_GONE}"));
    }
    all
}

/// A made-up chat about a made-up project: something new, a value that changed, and small talk.
const CHAT: [(&str, &str); 4] = [
    ("Remember for Lantern Keep: enemies must never spawn in the first ten seconds of a level, testers found it unfair.", "Noted, a ten second grace period in every level."),
    ("Lantern Keep no longer saves as JSON. From now on we always write the saves with MessagePack.", "Understood, saves are MessagePack from now on."),
    ("Let me grab a sandwich, back in ten.", "See you soon."),
    ("Back. Is the grace period in all levels now?", "Yes, all twelve levels have it."),
];

fn seed(store: &Store, now: u64) -> Result<(), String> {
    let draft = |form, title: &str, desc: &str, edges| Draft {
        title: title.into(),
        desc: desc.into(),
        form,
        edges,
        properties: Default::default(),
    };
    let topic = store.remember(draft(Form::Topic, "Lantern Keep", "A puzzle game", vec![]))?;
    store.remember(draft(
        Form::Fact,
        "Saves are JSON files",
        "Lantern Keep writes its save games as JSON.",
        vec![memb_core::EdgeSpec::to(topic.id)],
    ))?;
    const HOUR: u64 = 3_600_000;
    let limits = ScrollLimits::default();
    store.with_db(|db| {
        let mut at = now.saturating_sub(2 * HOUR);
        for (person, assistant) in CHAT {
            for (role, text) in [(Role::User, person), (Role::Assistant, assistant)] {
                at += 1000;
                memb_scroll::append_message_at(
                    db,
                    "cc_try-out",
                    "cc",
                    role,
                    text.into(),
                    true,
                    &limits,
                    at,
                )?;
            }
        }
        memb_scroll::sweep_short_scrolls(db, now, HOUR, 2).map(|_| ())
    })
}

/// What became of one model.
struct Tried {
    works: bool,
    text: String,
}

fn try_one(root: &Path, cfg: &Config, command: &str, now: u64) -> Result<Tried, String> {
    std::fs::create_dir_all(root).map_err(|_| "could not make the folder for the try-out")?;
    // The agent's side, `memb mcp --curator`, reads its settings from here.
    std::fs::write(root.join("config.toml"), "[embeddings]\nenabled = false\n")
        .map_err(|_| "could not write to the folder for the try-out")?;
    let store = Store::open(root)?;
    seed(&store, now)?;
    let mut one = cfg.clone();
    one.curator.cli_command = command.into();
    one.curator.fallback_command = Some(String::new());
    one.curator.fallback_command_2 = None;
    one.curator.fallback_command_3 = None;
    one.curator.auto_apply = false;
    one.curator.second_look = false;
    let models = crate::curate::models_for(&one, root)?;
    let started = std::time::Instant::now();
    let result = crate::curate::run_curate(&store, &one, &models, now, false, &mut std::io::sink());
    let secs = started.elapsed().as_secs();
    let log = std::fs::read_to_string(root.join("logs").join("agent-calls.jsonl"));
    Ok(judge(
        &log.unwrap_or_default(),
        result.map(|s| s.proposals.len()),
        secs,
    ))
}

/// Believes the record of the calls, not the reply: a model worked when it used memb's tools.
fn judge(log: &str, result: Result<usize, String>, secs: u64) -> Tried {
    let calls: Vec<Value> = log
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let curated = calls.iter().rfind(|c| c["purpose"] == "curate");
    let failed = |why: &str| Tried {
        works: false,
        text: format!("DID NOT WORK: {why} ({secs} s)"),
    };
    let bad = calls
        .iter()
        .filter_map(|c| c["outcome"].as_str())
        .find(|o| *o != "ok");
    match (&result, curated) {
        (Err(why), _) => return failed(bad.unwrap_or(why)),
        (Ok(_), None) => return failed(bad.unwrap_or("it was never asked to curate")),
        (Ok(_), Some(c)) if c["outcome"] != "ok" => {
            return failed(c["outcome"].as_str().unwrap_or("no outcome"))
        }
        _ => {}
    }
    let tools = curated.map_or(0, |c| c["agentic"]["tool_calls"].as_u64().unwrap_or(0));
    if tools == 0 {
        return failed("it answered without using memb's tools");
    }
    let how = format!("worked as an agent, {tools} calls of memb's tools");
    let found = match result {
        Ok(0) => "but it proposed nothing, though the chat holds two things to remember".into(),
        Ok(n) => format!("{n} proposed"),
        Err(_) => String::new(),
    };
    Tried {
        works: true,
        text: format!("{how}, {found} ({secs} s)"),
    }
}

/// Removes a folder this process made; on Windows a program that has just ended may still hold it.
fn remove(dir: &Path) {
    for _ in 0..20 {
        if std::fs::remove_dir_all(dir).is_ok() || !dir.exists() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// `memb curate --test`: every model of the chain curates a made-up chat in a folder of its own.
/// Returns whether all of them worked.
pub fn try_out(root: &Path, cfg: &Config, now: u64, out: &mut impl Write) -> Result<bool, String> {
    if std::env::var("MEMB_INTERNAL").ok().as_deref() == Some("1") {
        return Err("refusing to curate from inside a curation session".into());
    }
    let chain = commands(cfg);
    let mut say = |line: String| {
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    };
    say(format!(
        "Trying {} model(s), one after another, on a made-up chat. It uses their quota; your memories and chats are neither sent nor changed.",
        chain.len()
    ));
    let folder = root.join(format!("curator-try-{}", std::process::id()));
    if folder.exists() {
        return Err("the folder for the try-out is there already; try again".into());
    }
    let mut all = true;
    for (i, command) in chain.iter().enumerate() {
        let tried =
            try_one(&folder.join(i.to_string()), cfg, command, now).unwrap_or_else(|why| Tried {
                works: false,
                text: format!("DID NOT WORK: {why}"),
            });
        all &= tried.works;
        let program = command.split_whitespace().next().unwrap_or("");
        say(format!("  {} {}: {}", i + 1, stem(program), tried.text));
        let way = way(command);
        if way.doubtful {
            say(format!("    CHECK: {}", way.text));
        }
    }
    remove(&folder);
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_program_itself_runs_as_an_agent() {
        for command in [
            "claude -p --model claude-haiku-5-5",
            "opencode run --pure -m azure/gpt-6-luna",
            "/usr/local/bin/claude -p",
            "codex exec",
            "agy --model x",
        ] {
            let way = way(command);
            assert!(way.agent && !way.doubtful, "{command}: {way:?}");
        }
        for command in [
            "cmd /C claude -p",
            "python ask_model.py",
            "npx claude -p",
            "curl https://api.example.invalid/v1/messages",
            "./ask.sh",
            "ollama run llama",
        ] {
            let way = way(command);
            assert!(!way.agent && way.doubtful, "{command}: {way:?}");
        }
        let free = way("opencode run -m opencode/deepseek-v4.1-flash-free");
        assert!(free.doubtful && free.text.contains("free models"));
        assert!(!way("curl -H key:SECRET1 x").text.contains("SECRET1"));
    }

    #[test]
    fn a_try_out_believes_the_record_of_the_calls() {
        let line = |outcome: &str, tools: u64| {
            format!(
                "{{\"purpose\":\"summary\",\"outcome\":\"ok\"}}\n{{\"purpose\":\"curate\",\"outcome\":\"{outcome}\",\"agentic\":{{\"tool_calls\":{tools}}}}}\n"
            )
        };
        assert!(judge(&line("ok", 9), Ok(2), 5).works);
        assert!(!judge(&line("ok", 0), Ok(0), 5).works, "no agent");
        assert!(!judge(&line("quota used up", 0), Ok(0), 5).works);
        assert!(!judge("", Ok(0), 5).works, "never asked");
        let quota = "{\"purpose\":\"summary\",\"outcome\":\"quota used up\"}\n";
        let tried = judge(quota, Err("other".into()), 5);
        assert!(!tried.works && tried.text.contains("quota used up"));
        let silent = judge(&line("ok", 5), Ok(0), 5);
        assert!(silent.works && silent.text.contains("proposed nothing"));
    }
}
