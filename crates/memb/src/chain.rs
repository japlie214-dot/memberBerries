//! The curator's chain, explained and tried out. A model command that names a script instead of the
//! program itself still "works", only as one prompt without memb's tools, so memb says how it runs
//! each command wherever one is set or checked, and `memb curate --test` shows it.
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

/// Programs memb can run as an agent, with its curator tools and nothing else.
const AGENTS: [&str; 2] = ["claude", "opencode"];
/// Programs memb knows and gives one prompt.
const ONE_PROMPT: [&str; 2] = ["codex", "agy"];
/// What a script or a call to an API starts with. A program of the person's own, such as a local
/// model, is not in here: one prompt is what it is for.
const WRAPPERS: [&str; 18] = [
    "bash",
    "bun",
    "cmd",
    "curl",
    "deno",
    "env",
    "node",
    "npx",
    "perl",
    "powershell",
    "pwsh",
    "py",
    "python",
    "python3",
    "ruby",
    "sh",
    "uvx",
    "wget",
];

/// Endings of a script. A program that npm installs is found under its name without an ending, so its
/// `.cmd` does not count as one.
const SCRIPTS: [&str; 12] = [
    "bash", "bat", "cjs", "cmd", "js", "mjs", "pl", "ps1", "py", "rb", "sh", "ts",
];

fn is_script(program: &str) -> bool {
    let file = crate::diag::resolve_program(program).unwrap_or_else(|| program.into());
    file.extension()
        .is_some_and(|e| SCRIPTS.contains(&e.to_string_lossy().to_lowercase().as_str()))
}

/// How memb runs one model command.
#[derive(Debug, PartialEq)]
pub struct Way {
    pub agent: bool,
    /// Most likely not what was meant.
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
pub fn way(command: &str, protocol: &str) -> Way {
    let words: Vec<&str> = command.split_whitespace().collect();
    let program = words.first().map(|w| stem(w)).unwrap_or_default();
    let (agent, doubtful, text) = if memb_curator::backend::free_opencode_model(&words) {
        (
            protocol == "agentic",
            true,
            format!("does not work: {}", memb_curator::backend::REFUSED),
        )
    } else if AGENTS.contains(&program.as_str()) {
        if protocol == "agentic" {
            (
                true,
                false,
                "runs as an agent with memb's curator tools".to_string(),
            )
        } else {
            (
                false,
                true,
                "gets one prompt, like an API, because curator.protocol is \"text\"; `memb config set curator.protocol agentic` runs it as an agent".to_string(),
            )
        }
    } else if ONE_PROMPT.contains(&program.as_str()) {
        (
            false,
            false,
            "gets one prompt and gives one answer; memb cannot run it as an agent yet".to_string(),
        )
    } else if let Some(inner) = words[1.min(words.len())..]
        .iter()
        .map(|w| stem(w))
        .find(|s| AGENTS.contains(&s.as_str()))
    {
        (
            false,
            true,
            format!("gets one prompt, like an API: memb sees `{program}`, not `{inner}`, so `{inner}` has neither memb's tools nor its limits. Leave out what stands before `{inner}` to run it as an agent"),
        )
    } else if WRAPPERS.contains(&program.as_str()) || is_script(words.first().unwrap_or(&"")) {
        (
            false,
            true,
            "gets one prompt, like an API, without memb's tools. For an agent, name `claude` or `opencode` itself, with no script and no API key, for example `claude -p --model claude-haiku-5-5 --effort medium`".to_string(),
        )
    } else {
        (
            false,
            false,
            "gets one prompt and gives one answer, like an API; `claude` and `opencode` run as agents".to_string(),
        )
    };
    Way {
        agent,
        doubtful,
        text,
    }
}

fn commands(cfg: &Config) -> Vec<&str> {
    std::iter::once(cfg.curator.cli_command.as_str())
        .chain(cfg.curator.fallbacks())
        .collect()
}

/// One line for each model of the chain, in the order they are tried.
pub fn lines(cfg: &Config) -> Vec<String> {
    let line = |(i, command): (usize, &&str)| {
        let program = command.split_whitespace().next().unwrap_or("");
        let way = way(command, &cfg.curator.protocol);
        let mark = if way.doubtful { "CHECK " } else { "" };
        format!("  {} {mark}{}: {}", i + 1, stem(program), way.text)
    };
    commands(cfg).iter().enumerate().map(line).collect()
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
        way(command, &cfg.curator.protocol).agent,
        &log.unwrap_or_default(),
        result.map(|s| s.proposals.len()),
        secs,
    ))
}

/// Believes the record of the calls, not the reply: an agent worked as one when it used memb's tools.
fn judge(agent: bool, log: &str, result: Result<usize, String>, secs: u64) -> Tried {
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
    if agent && tools == 0 {
        return failed("it answered without using memb's tools");
    }
    let how = if agent {
        format!("worked as an agent, {tools} calls of memb's tools")
    } else {
        "answered one prompt, not as an agent".into()
    };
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
        let way = way(command, &cfg.curator.protocol);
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
        ] {
            let way = way(command, "agentic");
            assert!(way.agent && !way.doubtful, "{command}: {way:?}");
        }
        for command in [
            "cmd /C claude -p",
            "python ask_model.py",
            "npx claude -p",
            "curl https://api.example.invalid/v1/messages",
            "ask_model.py --model x",
            r"C:\tools\ask-model.BAT",
            "./ask.sh",
        ] {
            let way = way(command, "agentic");
            assert!(!way.agent && way.doubtful, "{command}: {way:?}");
        }
        let free = way(
            "opencode run -m opencode/deepseek-v4.1-flash-free",
            "agentic",
        );
        assert!(free.doubtful && free.text.contains("free models"));
        // Nothing is wrong with these; they are only no agents.
        for command in ["codex exec", "agy --model x", "ollama run llama"] {
            let way = way(command, "agentic");
            assert!(!way.agent && !way.doubtful, "{command}: {way:?}");
        }
        // Found on the search path or in a folder: a script by its ending, npm's programs by their name.
        let dir = std::env::temp_dir().join(format!("memb-chain-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["ask.bat", "tool", "tool.cmd"] {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        let named = |name: &str| way(&dir.join(name).to_string_lossy(), "agentic").doubtful;
        assert!(named("ask.bat") && !named("tool"));
        #[cfg(windows)]
        assert!(named("ask"), "Windows finds it without its ending");
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(way("claude -p", "text").doubtful);
        assert!(!way("curl -H key:SECRET1 x", "agentic")
            .text
            .contains("SECRET1"));
    }

    #[test]
    fn a_try_out_believes_the_record_of_the_calls() {
        let line = |outcome: &str, tools: u64| {
            format!(
                "{{\"purpose\":\"summary\",\"outcome\":\"ok\"}}\n{{\"purpose\":\"curate\",\"outcome\":\"{outcome}\",\"agentic\":{{\"tool_calls\":{tools}}}}}\n"
            )
        };
        assert!(judge(true, &line("ok", 9), Ok(2), 5).works);
        assert!(!judge(true, &line("ok", 0), Ok(0), 5).works, "no agent");
        assert!(!judge(true, &line("quota used up", 0), Ok(0), 5).works);
        assert!(!judge(false, "", Ok(0), 5).works, "never asked");
        let quota = "{\"purpose\":\"summary\",\"outcome\":\"quota used up\"}\n";
        let tried = judge(true, quota, Err("other".into()), 5);
        assert!(!tried.works && tried.text.contains("quota used up"));
        let silent = judge(false, &line("ok", 0), Ok(0), 5);
        assert!(silent.works && silent.text.contains("proposed nothing"));
    }
}
