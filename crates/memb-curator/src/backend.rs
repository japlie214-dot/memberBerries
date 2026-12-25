//! Runs the program the user configured as the curator (Claude Code, opencode, Antigravity or
//! Codex) once, as an agent with memb's curator tools. memb never picks a model or endpoint
//! itself, runs no shell, and takes away as many of the program's own tools as it lets it.
//!
//! What the agent did with memb's tools is its work. Its answer is kept for the log and is never
//! read for a result; of its events memb reads what they say about the run: tokens, limits, errors.
use crate::quota;
use serde_json::Value;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const MAX_OUTPUT_BYTES: usize = 64 * 1024;
pub const MAX_PROMPT_BYTES: usize = 96 * 1024;
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(180);
/// Largest event stream read from an agentic run.
const AGENTIC_STREAM_CAP: usize = 24 * 1024 * 1024;
const MAX_ARGS: usize = 64;
const MAX_ARG_BYTES: usize = 256;
const STDERR_KEEP_BYTES: usize = 16 * 1024;

/// A command line to run. The first word is the program; the rest are its arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backend {
    argv: Vec<String>,
    timeout: Duration,
    cwd: Option<std::path::PathBuf>,
    agy_home: Option<std::path::PathBuf>,
    /// opencode: the empty home directory its isolation points `HOME`, `USERPROFILE` and
    /// `XDG_CONFIG_HOME` at (see [`Backend::with_opencode`]).
    opencode_home: Option<std::path::PathBuf>,
    /// Claude Code: memb adds the confinement flags and reads its event stream (see
    /// [`Backend::with_claude`]).
    claude: bool,
    /// Codex: memb adds its curator server and switches off the shell and the web.
    codex: bool,
    /// The run as an agent: the curator tools it may use (see [`AgenticLaunch`]).
    agentic: Option<AgenticLaunch>,
}

/// What an agentic run needs to reach memb's curator tools.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgenticLaunch {
    /// The memb program the agent starts as `memb mcp --curator`.
    pub memb_exe: std::path::PathBuf,
    pub data_dir: std::path::PathBuf,
    pub run_id: String,
    pub token: String,
    /// The names of memb's tools in this run.
    pub tools: Vec<String>,
}

/// The name of memb's agent in Antigravity.
const AGY_AGENT: &str = "memb-curator";

/// Antigravity leaves out all of its own tools and instructions for an agent that says so.
const AGY_AGENT_FILE: &str = "---
name: memb-curator
description: Reads conversations and keeps memb's memories.
mainAgent: true
subagent: false
excludeDefaultComponents: true
tools: []
---

# System Prompt
You are the curator of memb. Do your work with memb's tools.
";

/// What stays closed should Antigravity give an agent more than it asked for. memb's own tools may
/// be used without asking: nobody is there to answer.
const AGY_SETTINGS: &str = r#"{"toolPermission":"request-review","allowNonWorkspaceAccess":false,"enableTerminalSandbox":true,"permissions":{"allow":["mcp(memb/*)"],"deny":["command(*)","unsandboxed(*)","read_file(*)","write_file(*)","read_url(*)","execute_url(*)"]}}"#;

const TOKEN_VAR: &str = "MEMB_CURATOR_TOKEN";

impl AgenticLaunch {
    /// Where Claude reads which MCP server to start. A file, because a command line of JSON does
    /// not survive every way a Windows program is started.
    fn claude_config_path(&self) -> std::path::PathBuf {
        self.data_dir
            .join("curator-run")
            .join(format!("{}.mcp.json", self.run_id))
    }

    /// The token is only named in the file; Claude fills it in from its environment.
    fn claude_config(&self) -> String {
        let environment: serde_json::Map<String, Value> = self
            .environment()
            .into_iter()
            .map(|(name, value)| {
                let value = if name == TOKEN_VAR {
                    format!("${{{TOKEN_VAR}}}")
                } else {
                    value
                };
                (name, value.into())
            })
            .collect();
        serde_json::json!({"mcpServers": {"memb": {
            "command": self.memb_exe.to_string_lossy(), "args": ["mcp", "--curator"],
            "env": environment}}})
        .to_string()
    }

    /// Writes Antigravity's agent, settings and MCP server into memb's own home for it. Returns the
    /// file that holds the token; it is removed after the run.
    fn write_agy_files(&self, home: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
        let config = home.join(".gemini").join("config");
        let cli = home.join(".gemini").join("antigravity-cli");
        std::fs::create_dir_all(config.join("agents"))?;
        std::fs::create_dir_all(&cli)?;
        std::fs::write(
            config.join("agents").join(format!("{AGY_AGENT}.md")),
            AGY_AGENT_FILE,
        )?;
        std::fs::write(cli.join("settings.json"), AGY_SETTINGS)?;
        let environment: serde_json::Map<String, Value> = self
            .environment()
            .into_iter()
            .map(|(name, value)| (name, value.into()))
            .collect();
        // Without `eager` the agent is given names only and would have to read files for the rest.
        let tools: serde_json::Map<String, Value> = self
            .tools
            .iter()
            .map(|t| (t.clone(), serde_json::json!({"eager": true})))
            .collect();
        let servers = config.join("mcp_config.json");
        let text = serde_json::json!({"mcpServers": {"memb": {
            "command": self.memb_exe.to_string_lossy(), "args": ["mcp", "--curator"],
            "env": environment, "tools": tools}}});
        std::fs::write(&servers, text.to_string())?;
        Ok(servers)
    }

    /// The words that give Codex memb's curator server and take away what it does not need. A
    /// string of JSON is one of TOML too. The token stays out of the command line, which other
    /// programs can read.
    fn codex_words(&self) -> Vec<String> {
        let text = |s: &str| Value::from(s).to_string();
        let environment: Vec<String> = self
            .environment()
            .into_iter()
            .filter(|(name, _)| name != TOKEN_VAR)
            .map(|(name, value)| format!("{name}={}", text(&value)))
            .collect();
        let mut words = vec!["--json".to_string()];
        for setting in [
            format!(
                "mcp_servers.memb.command={}",
                text(&self.memb_exe.to_string_lossy())
            ),
            r#"mcp_servers.memb.args=["mcp","--curator"]"#.into(),
            format!("mcp_servers.memb.env={{{}}}", environment.join(",")),
            format!(r#"mcp_servers.memb.env_vars=["{TOKEN_VAR}"]"#),
            r#"mcp_servers.memb.default_tools_approval_mode="approve""#.into(),
            // No AGENTS.md.
            "project_doc_max_bytes=0".into(),
            r#"web_search="disabled""#.into(),
            "features.shell_tool=false".into(),
            "features.unified_exec=false".into(),
        ] {
            words.extend(["-c".to_string(), setting]);
        }
        words
    }

    /// The environment of the curator server the agent starts.
    fn environment(&self) -> Vec<(String, String)> {
        let mut vars: Vec<(String, String)> = [
            ("MEMB_DATA_DIR", self.data_dir.to_string_lossy().as_ref()),
            ("MEMB_INTERNAL", "1"),
            ("MEMB_CURATOR_RUN", self.run_id.as_str()),
            (TOKEN_VAR, self.token.as_str()),
            // The agent sees relevance, not how many edges a node has.
            ("MEMB_RETRIEVAL_EDGE_BOOST", "0"),
            ("MEMB_RETRIEVAL_EDGE_FILL", "0"),
        ]
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .to_vec();
        // The curator server is memb's own process: it keeps the user's real profile.
        for name in ["MEMB_NO_CALL_TRANSCRIPTS", "USERPROFILE", "HOME"] {
            if let Some(value) = std::env::var_os(name) {
                vars.push((name.to_string(), value.to_string_lossy().into_owned()));
            }
        }
        vars
    }
}

/// Inline opencode configuration: no updates, no sharing, every permission denied (so the
/// model has no tools and only answers), no MCP servers, no extra instruction files, no plugins.
const OPENCODE_STERILE_CONFIG: &str = r#"{"autoupdate":false,"share":"disabled","permission":{"*":"deny"},"mcp":{},"instructions":[],"plugin":[]}"#;

/// What a configured `claude` command may say: which model, how hard it thinks, and which model
/// answers when that one is overloaded. Everything else is left out, so a flag memb does not know
/// cannot loosen the confinement either.
const CLAUDE_FLAGS: [&str; 3] = ["--model", "--effort", "--fallback-model"];

/// The MCP server name memb's curator tools have in an agentic Claude run.
const CLAUDE_TOOL_PREFIX: &str = "mcp__memb__";

/// What a configured `agy` command may say; how it is spoken to is up to memb.
const AGY_FLAGS: [&str; 2] = ["--model", "--effort"];

/// Codex without the user's settings, rules and saved sessions.
const CODEX_ALONE: [&str; 4] = [
    "--skip-git-repo-check",
    "--ephemeral",
    "--ignore-user-config",
    "--ignore-rules",
];

/// What of Codex a curator has no use for, and what could bring the user's setup in.
const CODEX_FEATURES_OFF: [&str; 4] = ["plugins", "apps", "hooks", "memories"];

/// The configured command with only these flags.
fn only_flags(argv: &[String], flags: &[&str]) -> Vec<String> {
    let mut words = vec![argv[0].clone()];
    let mut rest = argv[1..].iter().peekable();
    while let Some(word) = rest.next() {
        let (name, inline) = match word.split_once('=') {
            Some((name, _)) => (name, true),
            None => (word.as_str(), false),
        };
        if !flags.contains(&name) {
            continue;
        }
        if inline {
            words.push(word.clone());
        } else if let Some(value) = rest.next_if(|v| !v.starts_with('-')) {
            words.extend([word.clone(), value.clone()]);
        }
    }
    words
}

/// A variable of a Claude Code session that memb may itself run in. Handing it on would make
/// the model run behave as part of that session (its effort, its host, its identity). What a
/// sign-in or the choice of a provider needs is kept.
fn is_claude_session_var(name: &str) -> bool {
    name.starts_with("CLAUDE")
        && !matches!(
            name,
            "CLAUDE_CONFIG_DIR" | "CLAUDE_CODE_OAUTH_TOKEN" | "CLAUDE_CODE_GIT_BASH_PATH"
        )
        && !name.starts_with("CLAUDE_CODE_USE_")
        && !name.starts_with("CLAUDE_CODE_SKIP_")
}

/// Whether a line of Claude's event stream is its `init` event, and if so whether it lists a
/// tool that is not one of memb's (any tool at all for a run that gets none). A turn of the model
/// before that event counts as such a tool: nobody has said yet what it can use.
fn claude_init(line: &str, agentic: bool) -> Option<bool> {
    let v: Value = serde_json::from_str(line).ok()?;
    if v["type"] == "assistant" || v["type"] == "user" {
        return Some(true);
    }
    if v["type"] != "system" || v["subtype"] != "init" {
        return None;
    }
    let stray = v["tools"].as_array().is_none_or(|tools| {
        tools.iter().any(|t| {
            !agentic
                || !t
                    .as_str()
                    .is_some_and(|t| t.starts_with(CLAUDE_TOOL_PREFIX))
        })
    });
    Some(stray)
}

/// How the command is spoken to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    /// Plain text on stdin, the answer as plain text on stdout (`codex exec`).
    Text,
    /// Antigravity `agy`: one NDJSON user message on stdin, NDJSON events on stdout.
    AgyStream,
}

impl Backend {
    /// Speaks the Antigravity stream protocol and runs the command with `USERPROFILE` and
    /// `HOME` set to this directory of memb's own, so none of the user's Antigravity plugins,
    /// MCP servers, rules or skills load. The agent it runs has no tools of Antigravity (see
    /// [`AGY_AGENT_FILE`]). Of the configured command only the model and the effort are used.
    pub fn with_agy(mut self, home: std::path::PathBuf) -> Self {
        self.argv = only_flags(&self.argv, &AGY_FLAGS);
        self.agy_home = Some(home);
        self
    }

    /// Codex. The words that keep the user's setup out of the run are added where the command does
    /// not have them.
    pub fn with_codex(mut self) -> Self {
        for word in CODEX_ALONE {
            if !self.argv.iter().any(|a| a == word) {
                self.argv.push(word.into());
            }
        }
        for feature in CODEX_FEATURES_OFF {
            let named = |w: &[String]| w[0] == "--disable" && w[1] == feature;
            if !self.argv.windows(2).any(named) {
                self.argv.extend(["--disable".into(), feature.into()]);
            }
        }
        if !self
            .argv
            .iter()
            .any(|a| a == "-s" || a.starts_with("--sandbox"))
        {
            self.argv.extend(["-s".into(), "read-only".into()]);
        }
        self.codex = true;
        self
    }

    /// Speaks the opencode JSON event protocol (`opencode run --format json`) and runs it
    /// isolated: `HOME`, `USERPROFILE` and `XDG_CONFIG_HOME` point at this (empty) directory so
    /// no user configuration, rules, skills, plugins or MCP servers load; `OPENCODE_CONFIG_CONTENT`
    /// denies every permission (the model has no tools); the flags that make opencode read
    /// project and Claude Code rules or skills found in parent directories are switched off.
    /// The data, cache and state directories stay the user's own (the sign-in lives there), so
    /// opencode keeps this session in its own store: `opencode export <session id>` shows it.
    pub fn with_opencode(mut self, home: std::path::PathBuf) -> Self {
        self.opencode_home = Some(home);
        // What is asked for has to be refused, so nothing may say yes in the user's place.
        self.argv.retain(|a| {
            let flag = a.split('=').next().unwrap_or(a);
            !["--auto", "--yolo", "--dangerously-skip-permissions"].contains(&flag)
        });
        // memb reads the answer from the events and a used-up quota from the log.
        let has = |argv: &[String], name: &str| {
            argv.iter()
                .any(|a| a == name || a.starts_with(&format!("{name}=")))
        };
        if !has(&self.argv, "--format") {
            self.argv.extend(["--format".into(), "json".into()]);
        }
        if !has(&self.argv, "--print-logs") {
            self.argv.push("--print-logs".into());
        }
        self
    }

    /// Whether `--standalone` has to be added. opencode 2 answers through a background service that
    /// is shared with the user's own sessions and never sees memb's isolation, unless it is told to
    /// run on its own. opencode 1 has no such service and refuses the flag; `--pure` is the mark of a
    /// command written for it, and without either flag `version` is asked. One that says nothing
    /// counts as opencode 2: then the run fails rather than leaving the isolation.
    fn needs_standalone(&self, version: impl FnOnce() -> Option<u32>) -> bool {
        self.opencode_home.is_some()
            && !self
                .argv
                .iter()
                .any(|a| a == "--standalone" || a == "--pure")
            && version().is_none_or(|major| major >= 2)
    }

    /// Speaks Claude Code's event stream and confines it: no built-in tools, no settings files,
    /// plugins, skills, hooks or MCP servers of the user, nothing kept on disk. The sign-in
    /// stays the user's own. Of the configured command only the model and the effort are used (see
    /// [`CLAUDE_FLAGS`]), so nothing in it can weaken this.
    pub fn with_claude(mut self) -> Self {
        self.argv = only_flags(&self.argv, &CLAUDE_FLAGS);
        self.argv.insert(1, "-p".into());
        self.claude = true;
        self
    }

    /// The flags of a Claude run; an agentic one gets memb's curator server and its tools only.
    fn claude_flags(&self) -> Vec<String> {
        let mut flags: Vec<String> = [
            "--tools=",
            "--strict-mcp-config",
            "--setting-sources=",
            "--disable-slash-commands",
            "--no-session-persistence",
            "--permission-mode=dontAsk",
            "--output-format=stream-json",
            "--verbose",
        ]
        .map(String::from)
        .to_vec();
        if let Some(a) = &self.agentic {
            flags.push(format!(
                "--mcp-config={}",
                a.claude_config_path().to_string_lossy()
            ));
            flags.push("--allowedTools=mcp__memb".into());
        }
        flags
    }

    /// Runs the command in this directory (memb uses an empty sandbox directory, so the
    /// model session starts with no project files to read or edit).
    pub fn with_cwd(mut self, cwd: std::path::PathBuf) -> Self {
        self.cwd = Some(cwd);
        self
    }

    /// Splits on whitespace (no quoting, no shell). Errors never repeat the command.
    pub fn from_command(command: &str) -> Result<Self, String> {
        let argv: Vec<String> = command.split_whitespace().map(str::to_owned).collect();
        if argv.is_empty() || argv.len() > MAX_ARGS {
            return Err("command must have between 1 and 64 words".into());
        }
        if argv
            .iter()
            .any(|w| w.len() > MAX_ARG_BYTES || w.contains('\0'))
        {
            return Err("command contains an invalid or oversized word".into());
        }
        Ok(Self {
            argv,
            timeout: DEFAULT_TIMEOUT,
            cwd: None,
            agy_home: None,
            opencode_home: None,
            claude: false,
            codex: false,
            agentic: None,
        })
    }

    /// True for a program that memb can run as an agent with its curator tools.
    pub fn supports_agentic(&self) -> bool {
        self.opencode_home.is_some() || self.claude || self.agy_home.is_some() || self.codex
    }

    /// Runs the program as an agent: it starts memb's curator tools itself, as
    /// `memb mcp --curator`. Time is the only budget (`timeout`).
    pub fn with_agentic(mut self, launch: AgenticLaunch, timeout: Duration) -> Self {
        self.agentic = Some(launch);
        self.timeout = timeout;
        self
    }

    /// The opencode configuration of this run.
    fn opencode_config(&self) -> String {
        let Some(a) = &self.agentic else {
            return OPENCODE_STERILE_CONFIG.to_string();
        };
        let environment: serde_json::Map<String, Value> = a
            .environment()
            .into_iter()
            .map(|(name, value)| (name, value.into()))
            .collect();
        let mut permission = serde_json::json!({"*": "deny", "memb_*": "allow"});
        if self.is_free_opencode() {
            // Shown to the model, and every use refused: `opencode run` has nobody to ask.
            permission["read"] = "ask".into();
        }
        serde_json::json!({
            "autoupdate": false, "share": "disabled", "instructions": [], "plugin": [],
            "permission": permission,
            "mcp": {"memb": {"type": "local", "enabled": true,
                "command": [a.memb_exe.to_string_lossy(), "mcp", "--curator"],
                "environment": environment}},
        })
        .to_string()
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// See [`free_opencode_model`].
    pub fn is_free_opencode(&self) -> bool {
        free_opencode_model(&self.argv.iter().map(String::as_str).collect::<Vec<_>>())
    }

    /// The program name only (never the arguments), for status messages.
    pub fn program(&self) -> &str {
        &self.argv[0]
    }

    /// Runs the command with `MEMB_INTERNAL=1` (so memb hooks never capture the model
    /// session this starts), writes `prompt` to its stdin and returns its stdout. The
    /// run is stopped if it exceeds the timeout or writes more than
    /// [`MAX_OUTPUT_BYTES`]. Error messages never include what the command wrote.
    pub fn run(&self, prompt: &str) -> Result<String, String> {
        self.run_classified(prompt).map_err(String::from)
    }

    /// Like [`Backend::run`], but tells "the model's quota is used up" (and when it says
    /// the quota returns) apart from other failures, so the caller can wait or switch
    /// models instead of retrying at once. What the command wrote is only matched, never
    /// repeated.
    pub fn run_classified(&self, prompt: &str) -> Result<String, RunError> {
        self.run_with_info(prompt).0
    }

    /// Like [`Backend::run_classified`], and also returns what is known about the call
    /// itself: the program, the model and reasoning effort (from the command line, then
    /// corrected by what the program reported), the session id the agent printed so its
    /// transcript can be found, token counts, duration and exit code. Never contains the
    /// prompt, the reply or any stderr text, only the fields named in [`CallInfo`].
    pub fn run_with_info(&self, prompt: &str) -> (Result<String, RunError>, CallInfo) {
        let mut info = CallInfo::for_command(
            &self.argv,
            self.agy_home.is_some(),
            self.opencode_home.is_some(),
            self.timeout,
            self.cwd.as_deref(),
        );
        info.protocol = match self.agentic.is_some() {
            true if self.claude => "claude-agentic",
            true if self.agy_home.is_some() => "agy-agentic",
            true if self.codex => "codex-agentic",
            true => "opencode-agentic",
            false => info.protocol,
        };
        // memb runs Claude without keeping the session.
        info.ephemeral |= self.claude;
        info.prompt_bytes = prompt.len();
        let started = Instant::now();
        let config = self
            .agentic
            .as_ref()
            .filter(|_| self.claude)
            .map(|a| (a.claude_config_path(), a.claude_config()));
        let ready = config.as_ref().is_none_or(|(path, text)| {
            path.parent()
                .is_some_and(|dir| std::fs::create_dir_all(dir).is_ok())
                && std::fs::write(path, text).is_ok()
        });
        let agy_files = match (&self.agentic, &self.agy_home) {
            (Some(a), Some(home)) => Some(a.write_agy_files(home)),
            _ => None,
        };
        let ready = ready && agy_files.as_ref().is_none_or(Result::is_ok);
        let result = if ready {
            self.run_inner(prompt, &mut info)
        } else {
            Err("could not write the curator run".into())
        };
        for path in config
            .iter()
            .map(|(path, _)| path)
            .chain(agy_files.iter().flatten())
        {
            let _ = std::fs::remove_file(path);
        }
        info.duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        if let Ok(reply) = &result {
            info.reply_bytes = reply.len();
        }
        // opencode keeps the session in its own store; this command shows it.
        if let (Some(_), Some(id)) = (&self.opencode_home, &info.session_id) {
            if id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                info.transcript = Some(format!("opencode export {id}"));
            }
        }
        // agy keeps each conversation under its (memb-owned) home directory.
        if let (Some(home), Some(id)) = (&self.agy_home, &info.session_id) {
            if id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                let path = home
                    .join(".gemini")
                    .join("antigravity-cli")
                    .join("brain")
                    .join(id)
                    .join(".system_generated")
                    .join("logs")
                    .join("transcript.jsonl");
                if path.is_file() {
                    info.transcript = Some(path.display().to_string());
                }
            }
        }
        (result, info)
    }

    fn run_inner(&self, prompt: &str, info: &mut CallInfo) -> Result<String, RunError> {
        if prompt.len() > MAX_PROMPT_BYTES {
            return Err("prompt too large".to_string().into());
        }
        let mut command = Command::new(resolve_program(&self.argv[0]));
        command.args(&self.argv[1..]).env("MEMB_INTERNAL", "1");
        if self.needs_standalone(|| major_version(&self.argv[0])) {
            command.arg("--standalone");
        }
        if let Some(home) = &self.agy_home {
            command.env("USERPROFILE", home).env("HOME", home).args([
                "--agent",
                AGY_AGENT,
                "--disable-slash-commands",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
            ]);
        }
        if let Some(a) = self.agentic.as_ref().filter(|_| self.codex) {
            command.args(a.codex_words()).env(TOKEN_VAR, &a.token);
        }
        if self.claude {
            for (name, _) in std::env::vars_os() {
                if name.to_str().is_some_and(is_claude_session_var) {
                    command.env_remove(name);
                }
            }
            command
                .args(self.claude_flags())
                .env("ENABLE_TOOL_SEARCH", "false")
                .env("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1")
                .env("DISABLE_AUTOUPDATER", "1");
            if let Some(a) = &self.agentic {
                command.env(TOKEN_VAR, &a.token);
            }
        }
        if let Some(home) = &self.opencode_home {
            // The sign-in is in opencode's data directory under the real profile, so those
            // three directories are named explicitly before the home is replaced.
            let real = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));
            let xdg = |var: &str, tail: &[&str]| {
                std::env::var_os(var).or_else(|| {
                    real.as_ref().map(|r| {
                        let mut p = std::path::PathBuf::from(r);
                        p.extend(tail);
                        p.into_os_string()
                    })
                })
            };
            for (var, tail) in [
                ("XDG_DATA_HOME", &[".local", "share"][..]),
                ("XDG_CACHE_HOME", &[".cache"][..]),
                ("XDG_STATE_HOME", &[".local", "state"][..]),
            ] {
                if let Some(v) = xdg(var, tail) {
                    command.env(var, v);
                }
            }
            command
                .env("HOME", home)
                .env("USERPROFILE", home)
                .env("XDG_CONFIG_HOME", home.join("config"))
                .env("OPENCODE_CONFIG_CONTENT", self.opencode_config())
                .env("OPENCODE_DISABLE_CLAUDE_CODE", "1")
                .env("OPENCODE_DISABLE_PROJECT_CONFIG", "1")
                .env("OPENCODE_DISABLE_EXTERNAL_SKILLS", "1");
        }
        if let Some(cwd) = &self.cwd {
            command.current_dir(cwd);
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Everything the command starts joins a kill-on-close job, so a program it leaves
        // running after it exits (`start /B`) is stopped too. The process starts suspended
        // and joins the job before it runs, so nothing it starts can escape. Best effort:
        // without a job the process-tree stop below still applies.
        let (mut child, mut job) = match memb_win::KillOnCloseJob::new() {
            Ok(j) => {
                let (child, assigned) = j
                    .spawn(&mut command)
                    .map_err(|_| "could not start the curation command".to_string())?;
                (child, assigned.then_some(j))
            }
            Err(_) => (
                command
                    .spawn()
                    .map_err(|_| "could not start the curation command".to_string())?,
                None,
            ),
        };
        // stderr is drained (a full pipe would stall the command) and its first bytes kept,
        // only to recognise a quota message.
        let stderr_text = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        if let Some(mut stderr) = child.stderr.take() {
            let keep = stderr_text.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                while let Ok(n) = stderr.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut kept) = keep.lock() {
                        let room = STDERR_KEEP_BYTES.saturating_sub(kept.len());
                        kept.extend_from_slice(&buf[..n.min(room)]);
                    }
                }
            });
        }
        let mut stdin = child.stdin.take().ok_or("curation command has no stdin")?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or("curation command has no stdout")?;
        let input = if self.agy_home.is_some() {
            let mut line =
                serde_json::json!({"event": "user", "message": {"content": prompt}}).to_string();
            line.push('\n');
            line.into_bytes()
        } else {
            prompt.as_bytes().to_vec()
        };
        // The stream protocol repeats the answer in its events, so it may be bigger on the wire.
        let read_cap = if self.agentic.is_some() {
            // An agent's event stream carries every tool result it read.
            AGENTIC_STREAM_CAP
        } else if self.agy_home.is_some() || self.opencode_home.is_some() || self.claude {
            MAX_OUTPUT_BYTES * 3
        } else {
            MAX_OUTPUT_BYTES
        };
        let writer = std::thread::spawn(move || {
            // A command that exits without reading its input breaks the pipe; that is
            // judged by its exit status and output, not here.
            let _ = stdin.write_all(&input);
        });
        let too_big = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = too_big.clone();
        let text_seen = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let text_flag = text_seen.clone();
        // Claude: its first event lists the tools it was given.
        let stray_tool = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stray_flag = stray_tool.clone();
        let (claude, agentic) = (self.claude, self.agentic.is_some());
        let reader = std::thread::spawn(move || {
            let mut out = Vec::new();
            let mut buf = [0u8; 8192];
            // Claude: where the first line not looked at yet starts, until its init event.
            let mut unread = claude.then_some(0usize);
            let mut searched = 0;
            loop {
                match stdout.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if out.len() + n > read_cap {
                            flag.store(true, std::sync::atomic::Ordering::SeqCst);
                            break;
                        }
                        out.extend_from_slice(&buf[..n]);
                        while let Some(start) = unread {
                            let from = start.max(searched);
                            let Some(end) = out[from..].iter().position(|b| *b == b'\n') else {
                                searched = out.len();
                                break;
                            };
                            let end = from + end - start;
                            let line = String::from_utf8_lossy(&out[start..start + end]);
                            unread = match claude_init(&line, agentic) {
                                Some(stray) => {
                                    stray_flag.store(stray, std::sync::atomic::Ordering::SeqCst);
                                    None
                                }
                                None => Some(start + end + 1),
                            };
                        }
                        // opencode: has any answer text been written yet? (the last bytes are
                        // included so a marker split across two reads is still seen)
                        let from = out.len().saturating_sub(n + 16);
                        if String::from_utf8_lossy(&out[from..]).contains("\"type\":\"text\"") {
                            text_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                    }
                }
            }
            out
        });
        let deadline = Instant::now() + self.timeout;
        let overflow = || too_big.load(std::sync::atomic::Ordering::SeqCst);
        let stray = || stray_tool.load(std::sync::atomic::Ordering::SeqCst);
        let mut timed_out = false;
        let mut early_error = false;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) => {}
                Err(_) => break None,
            }
            timed_out = Instant::now() >= deadline;
            // opencode does not exit after a failed model request: it logs the error and
            // waits. Once it has logged one and has written no answer, stop it now.
            if !timed_out
                && self.opencode_home.is_some()
                && !text_seen.load(std::sync::atomic::Ordering::SeqCst)
                && stderr_text
                    .lock()
                    .is_ok_and(|kept| opencode_stream_failed(&kept))
            {
                early_error = true;
            }
            if timed_out || overflow() || early_error || stray() {
                // Out of time, or too much output: stop the command and everything it
                // started (a wrapper such as `cmd /C` runs the real program as a child).
                if let Some(j) = &job {
                    j.terminate();
                }
                stop_tree(&mut child);
                break None;
            }
            std::thread::sleep(Duration::from_millis(25));
        };
        // The command has exited; let the reader drain what is left, but never wait past
        // the deadline: a program it started may still hold the output pipe open.
        // The writer is never joined (it ends when the pipe closes).
        drop(writer);
        // The command has exited: close the job now so anything it left running dies and
        // releases the output pipe.
        drop(job.take());
        if status.is_some() {
            while !reader.is_finished() && !overflow() {
                if Instant::now() >= deadline {
                    timed_out = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        if overflow() {
            return Err("curation command wrote too much output".into());
        }
        if stray() {
            return Err("the model had tools other than memb's, so it was stopped".into());
        }
        if timed_out {
            return Err("curation command timed out".into());
        }
        let out = reader
            .join()
            .map_err(|_| "curation command output failed".to_string())?;
        info.exit_code = status.and_then(|s| s.code());
        if let Ok(kept) = stderr_text.lock() {
            info.absorb(&out, &kept);
        }
        // Everything the command wrote, only to look for a quota message.
        let opencode = self.opencode_home.is_some();
        let quota = || {
            // opencode: stdout is protocol events, never an error message; only its ERROR
            // log lines (below) can say a quota is used up.
            // The stream of an agent repeats what the tools returned, so only its own error and
            // limit events count.
            let mut all = if opencode {
                String::new()
            } else if self.claude {
                claude_limit_text(&String::from_utf8_lossy(&out))
            } else if self.agy_home.is_some() || (self.codex && self.agentic.is_some()) {
                failure_text(&String::from_utf8_lossy(&out))
            } else {
                String::from_utf8_lossy(&out).into_owned()
            };
            if let Ok(kept) = stderr_text.lock() {
                all.push('\n');
                // opencode logs everything at INFO to stderr; only its ERROR lines can say
                // that a quota is used up (other lines may mention the words in passing).
                all.push_str(&if opencode {
                    opencode_error_lines(&kept)
                } else {
                    String::from_utf8_lossy(&kept).into_owned()
                });
            }
            // The same sentence stands for "a tool of opencode has to be on" and for a free allowance
            // that is used up. Where memb left one on, it can only be the second.
            if opencode && says_refused(&all) {
                return Some(if self.is_free_opencode() {
                    RunError::Quota(opencode_retry_after(&String::from_utf8_lossy(&out)))
                } else {
                    RunError::Refused
                });
            }
            quota::is_quota_error(&all).then(|| {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as u64);
                RunError::Quota(quota::parse_reset(
                    &all,
                    now,
                    memb_win::local_utc_offset_minutes(),
                ))
            })
        };
        if self.claude && status.is_some_and(|s| s.success()) {
            // An answer without a tool list, or with a bad or cut one in a last line without its end,
            // is not trusted either.
            let text = String::from_utf8_lossy(&out);
            let mut lists = text
                .lines()
                .filter_map(|line| claude_init(line, self.agentic.is_some()));
            // Only the first counts: the model's turns come after it.
            if lists.next() != Some(false) {
                return Err(quota().unwrap_or_else(|| {
                    RunError::Other("the model did not show that it had memb's tools only, so its answer was not used".into())
                }));
            }
        }
        if early_error {
            return Err(
                quota().unwrap_or_else(|| RunError::Other("the model request failed".to_string()))
            );
        }
        match status {
            Some(s) if s.success() => {
                let text = String::from_utf8(out.clone())
                    .map_err(|_| "curation command output was not text".to_string())?;
                if self.claude {
                    parse_claude_stream(&text).map_err(|e| quota().unwrap_or(RunError::Other(e)))
                } else if self.agy_home.is_some() {
                    parse_agy_stream(&text).map_err(|e| quota().unwrap_or(RunError::Other(e)))
                } else if self.codex && self.agentic.is_some() {
                    Ok(codex_answer(&text))
                } else if opencode && self.agentic.is_some() {
                    // The work is in the tool calls; the closing sentence may be missing.
                    match parse_opencode_stream(&text) {
                        Ok(reply) => Ok(reply),
                        Err(e) => quota().map_or_else(
                            || {
                                if text.contains("\"type\":\"step_finish\"") {
                                    Ok(String::new())
                                } else {
                                    Err(RunError::Other(e))
                                }
                            },
                            Err,
                        ),
                    }
                } else if opencode {
                    parse_opencode_stream(&text).map_err(|e| quota().unwrap_or(RunError::Other(e)))
                } else {
                    Ok(text)
                }
            }
            Some(s) => Err(quota().unwrap_or_else(|| {
                RunError::Other(format!(
                    "curation command failed (exit {})",
                    s.code().map_or_else(|| "signal".into(), |c| c.to_string())
                ))
            })),
            None => Err("curation command stopped unexpectedly".to_string().into()),
        }
    }
}

/// What is known about one agent call. Holds no conversation text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallInfo {
    /// Program name only (`agy`, `codex`).
    pub program: String,
    /// `agy-stream` or `text`.
    pub protocol: &'static str,
    pub model: Option<String>,
    /// Reasoning effort (`medium`); `None` when the command does not set one.
    pub effort: Option<String>,
    pub provider: Option<String>,
    /// The agent's own session or conversation id: what its own tools open.
    pub session_id: Option<String>,
    /// The command line asks the agent not to keep a session (`--ephemeral`), so the id
    /// names nothing that can be reopened.
    pub ephemeral: bool,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub duration_ms: u64,
    pub exit_code: Option<i32>,
    pub prompt_bytes: usize,
    pub reply_bytes: usize,
    pub timeout_secs: u64,
    pub cwd: Option<String>,
    /// Where the agent kept this call's own transcript, when memb can say (agy).
    pub transcript: Option<String>,
    /// An agentic run: tool calls, refusals, proposals and deferrals (counts and fixed
    /// sentences only), filled in by `memb curate` from the curator server's event log.
    pub agentic: Option<serde_json::Value>,
}

fn arg_value(argv: &[String], long: &str, short: Option<&str>) -> Option<String> {
    let eq = format!("{long}=");
    let mut i = 1;
    while i < argv.len() {
        let a = &argv[i];
        if let Some(v) = a.strip_prefix(&eq) {
            return Some(v.to_string());
        }
        if (a == long || short.is_some_and(|s| a == s)) && i + 1 < argv.len() {
            return Some(argv[i + 1].clone());
        }
        i += 1;
    }
    None
}

impl CallInfo {
    fn for_command(
        argv: &[String],
        agy_stream: bool,
        opencode: bool,
        timeout: Duration,
        cwd: Option<&std::path::Path>,
    ) -> Self {
        let program = std::path::Path::new(&argv[0])
            .file_stem()
            .map_or_else(|| argv[0].clone(), |s| s.to_string_lossy().into_owned());
        // `-c model_reasoning_effort=medium` (codex) or `--reasoning-effort medium`.
        let effort = argv
            .windows(2)
            .find_map(|w| {
                (w[0] == "-c" || w[0] == "--config")
                    .then(|| w[1].strip_prefix("model_reasoning_effort="))
                    .flatten()
                    .map(|v| v.trim_matches(|c| c == '"' || c == '\'').to_string())
            })
            .or_else(|| arg_value(argv, "--reasoning-effort", None))
            .or_else(|| arg_value(argv, "--effort", None))
            .or_else(|| arg_value(argv, "--variant", None));
        Self {
            program,
            protocol: match (agy_stream, opencode) {
                (true, _) => "agy-stream",
                (_, true) => "opencode-json",
                _ => "text",
            },
            model: arg_value(argv, "--model", Some("-m")),
            effort,
            ephemeral: argv.iter().any(|a| a == "--ephemeral"),
            timeout_secs: timeout.as_secs(),
            cwd: cwd.map(|p| p.display().to_string()),
            ..Self::default()
        }
    }

    /// Reads the fields the agent reports about itself: the agy stream's `init` and
    /// `result` events, or the header codex prints on stderr. Only these fields are
    /// kept; nothing else of what the command wrote is stored.
    fn absorb(&mut self, stdout: &[u8], stderr: &[u8]) {
        for line in String::from_utf8_lossy(stdout).lines() {
            let Ok(v) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if v["type"].as_str().is_some() && v["sessionID"].is_string() {
                // opencode: every event carries the session id; each step reports its tokens.
                if let Some(id) = v["sessionID"].as_str() {
                    self.session_id = Some(clip(id));
                }
                if v["type"] == "step_finish" {
                    let t = &v["part"]["tokens"];
                    let add = |slot: &mut Option<u64>, n: Option<u64>| {
                        if let Some(n) = n {
                            *slot = Some(slot.unwrap_or(0) + n);
                        }
                    };
                    add(&mut self.input_tokens, t["input"].as_u64());
                    add(&mut self.output_tokens, t["output"].as_u64());
                    add(&mut self.total_tokens, t["total"].as_u64());
                }
                continue;
            }
            if let (Some(kind), Some(id)) = (v["type"].as_str(), v["session_id"].as_str()) {
                // Claude: the model from its first event, the token counts from its last.
                self.session_id = Some(clip(id));
                if kind == "system" && v["subtype"] == "init" {
                    if let Some(m) = v["model"].as_str() {
                        self.model = Some(clip(m));
                    }
                } else if kind == "result" {
                    let u = &v["usage"];
                    let read = [
                        "input_tokens",
                        "cache_creation_input_tokens",
                        "cache_read_input_tokens",
                    ]
                    .iter()
                    .filter_map(|k| u[*k].as_u64())
                    .reduce(|a, b| a + b);
                    self.input_tokens = read.or(self.input_tokens);
                    self.output_tokens = u["output_tokens"].as_u64().or(self.output_tokens);
                }
                continue;
            }
            if let Some(id) = v["thread_id"].as_str() {
                self.session_id = Some(clip(id));
            } else if v["type"] == "turn.completed" {
                let u = &v["usage"];
                self.input_tokens = u["input_tokens"].as_u64().or(self.input_tokens);
                self.output_tokens = u["output_tokens"].as_u64().or(self.output_tokens);
            }
            match v["event"].as_str() {
                Some("init") => {
                    if let Some(id) = v["conversation_id"].as_str() {
                        self.session_id = Some(clip(id));
                    }
                    if let Some(m) = v["init"]["model"].as_str() {
                        self.model = Some(clip(m));
                    }
                }
                Some("result") => {
                    if let Some(id) = v["result"]["conversation_id"].as_str() {
                        self.session_id = Some(clip(id));
                    }
                    let u = &v["result"]["usage"];
                    self.input_tokens = u["input_tokens"].as_u64().or(self.input_tokens);
                    self.output_tokens = u["output_tokens"].as_u64().or(self.output_tokens);
                    self.total_tokens = u["total_tokens"].as_u64().or(self.total_tokens);
                }
                _ => {}
            }
        }
        let text = String::from_utf8_lossy(stderr);
        let mut lines = text.lines();
        // The header ends at the first `user` line, so a model that echoes `model: x` in
        // its answer is never read as the header.
        for line in lines.by_ref() {
            let line = line.trim();
            if line == "user" {
                break;
            }
            for (key, slot) in [
                ("model: ", &mut self.model),
                ("provider: ", &mut self.provider),
                ("reasoning effort: ", &mut self.effort),
                ("session id: ", &mut self.session_id),
            ] {
                if let Some(v) = line.strip_prefix(key) {
                    *slot = Some(clip(v.trim()));
                }
            }
        }
        // `tokens used` is followed by the count (`12,519`) near the end.
        let mut tail = text.lines().rev().map(str::trim).filter(|l| !l.is_empty());
        if let Some(last) = tail.next() {
            let digits: String = last.chars().filter(char::is_ascii_digit).collect();
            let counted =
                !digits.is_empty() && last.chars().all(|c| c.is_ascii_digit() || c == ',');
            if counted && tail.next() == Some("tokens used") {
                self.total_tokens = digits.parse().ok().or(self.total_tokens);
            }
        }
    }

    /// One line for a log: `agy gemini-4-hydrogen-medium effort - session 4f76... ok 3.1s`.
    pub fn summary(&self) -> String {
        let tokens = match (self.input_tokens, self.output_tokens, self.total_tokens) {
            (Some(i), Some(o), Some(t)) => format!(", tokens in {i} out {o} total {t}"),
            (Some(i), Some(o), None) => format!(", tokens in {i} out {o}"),
            (_, _, Some(t)) => format!(", tokens {t}"),
            _ => String::new(),
        };
        format!(
            "{} model {} effort {} session {}{} ({}), {:.1}s, prompt {} B, reply {} B{}",
            self.program,
            self.model.as_deref().unwrap_or("unknown"),
            self.effort.as_deref().unwrap_or("not set"),
            self.session_id.as_deref().unwrap_or("none reported"),
            if self.ephemeral {
                " [ephemeral: not kept by the agent]"
            } else {
                ""
            },
            self.protocol,
            self.duration_ms as f64 / 1000.0,
            self.prompt_bytes,
            self.reply_bytes,
            tokens,
        )
    }
}

/// An id or model name read from agent output: bounded and printable only.
fn clip(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(120).collect()
}

/// Why a model run failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunError {
    /// The model's usage quota or rate limit is used up; the wait it asked for, if it said.
    Quota(Option<Duration>),
    /// opencode's service does not serve this free model to memb (see [`free_opencode_model`]).
    Refused,
    Other(String),
}

/// Why one of opencode's free models does not work here, for every place that says so.
pub const REFUSED: &str = "opencode did not serve this free model, or chose one itself because the command names none and no provider is signed in; name a model with `-m`, or set another model with `memb config set curator.cli_command \"<command>\"`, or `curator.fallback_command` where it is a fallback";

/// Whether a command names a free model of opencode's own service. That service answers them only
/// while a tool of opencode's own is on. For them memb leaves `read` visible, and opencode refuses
/// each use of it; everything else is off as always. Seen with opencode 2.6.7.
/// A command that names no model does not count: some free models are there to collect data, so
/// chats go to one only when the person chose it.
pub fn free_opencode_model(argv: &[&str]) -> bool {
    let is_opencode = argv.first().is_some_and(|p| {
        let name = p.rsplit(['/', '\\']).next().unwrap_or(p).to_lowercase();
        name.split('.').next() == Some("opencode")
    });
    let named = argv.iter().enumerate().find_map(|(i, a)| match *a {
        "-m" | "--model" => argv.get(i + 1).copied(),
        _ => a.strip_prefix("--model=").or_else(|| a.strip_prefix("-m=")),
    });
    is_opencode
        && named
            .and_then(|m| m.strip_prefix("opencode/"))
            .map(|m| m.split('#').next().unwrap_or(m))
            .is_some_and(|m| m.ends_with("-free") || m == "big-pickle")
}

impl RunError {
    /// The wait that the model asked for, if it said.
    pub fn wait(&self) -> Option<Duration> {
        match self {
            Self::Quota(wait) => *wait,
            _ => None,
        }
    }
}

impl From<String> for RunError {
    fn from(s: String) -> Self {
        Self::Other(s)
    }
}

impl From<&str> for RunError {
    fn from(s: &str) -> Self {
        Self::Other(s.to_string())
    }
}

impl From<RunError> for String {
    fn from(e: RunError) -> Self {
        match e {
            RunError::Quota(_) => "the model's usage quota is used up".into(),
            RunError::Refused => REFUSED.into(),
            RunError::Other(s) => s,
        }
    }
}

/// The final answer of an `agy --output-format stream-json` run: the `result` event.
pub fn parse_agy_stream(text: &str) -> Result<String, String> {
    for line in text.lines().rev() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v["event"] != "result" {
            continue;
        }
        return match (
            v["result"]["status"].as_str(),
            v["result"]["response"].as_str(),
        ) {
            (Some("SUCCESS"), Some(r)) if r.len() <= MAX_OUTPUT_BYTES => Ok(r.to_string()),
            (Some("SUCCESS"), Some(_)) => Err("curation command wrote too much output".into()),
            _ => Err("the model run did not succeed".into()),
        };
    }
    Err("the model run returned no result".into())
}

/// A program given by bare name is looked up in each `PATH` directory in turn as `.exe`,
/// `.com`, `.cmd` or `.bat` (in that order within one directory), because a Windows process start does not try `.cmd` (the npm shims of
/// `opencode` are `opencode.cmd`) and an extensionless shim next to it is a shell script that
/// cannot be started. A name that has a path or an extension is used as given.
fn resolve_program(program: &str) -> std::ffi::OsString {
    #[cfg(windows)]
    {
        if !program.contains(['\\', '/']) && std::path::Path::new(program).extension().is_none() {
            if let Some(path) = std::env::var_os("PATH") {
                for dir in std::env::split_paths(&path) {
                    for ext in ["exe", "com", "cmd", "bat"] {
                        let candidate = dir.join(format!("{program}.{ext}"));
                        if candidate.is_file() {
                            return candidate.into_os_string();
                        }
                    }
                }
            }
        }
    }
    program.into()
}

/// The first number of what `<program> --version` prints; `None` when it does not say within ten seconds.
fn major_version(program: &str) -> Option<u32> {
    let mut child = Command::new(resolve_program(program))
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while child.try_wait().ok()?.is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut said = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take()?, &mut said).ok()?;
    major(&said)
}

/// `1.19.6`, `v2.0.1` or `opencode 2.0.1`.
fn major(said: &str) -> Option<u32> {
    let last = said.split_whitespace().last()?;
    last.trim_start_matches('v').split('.').next()?.parse().ok()
}

/// The answer of an `opencode run --format json` run: the `text` parts, in order.
pub fn parse_opencode_stream(text: &str) -> Result<String, String> {
    let mut answer = String::new();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v["type"] == "text" {
            if let Some(t) = v["part"]["text"].as_str() {
                answer.push_str(t);
            }
        }
    }
    if answer.trim().is_empty() {
        return Err("the model run returned no result".into());
    }
    if answer.len() > MAX_OUTPUT_BYTES {
        return Err("curation command wrote too much output".into());
    }
    Ok(answer)
}

/// The final answer of a `claude --output-format stream-json` run: its `result` event.
pub fn parse_claude_stream(text: &str) -> Result<String, String> {
    for line in text.lines().rev() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v["type"] != "result" {
            continue;
        }
        return match (v["is_error"].as_bool(), v["result"].as_str()) {
            (Some(false), Some(r)) if r.len() <= MAX_OUTPUT_BYTES => Ok(r.to_string()),
            (Some(false), Some(_)) => Err("curation command wrote too much output".into()),
            _ => Err("the model run did not succeed".into()),
        };
    }
    Err("the model run returned no result".into())
}

/// The last message of a `codex exec --json` run, for the log.
fn codex_answer(text: &str) -> String {
    text.lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|v| v["type"] == "item.completed" && v["item"]["type"] == "agent_message")
        .and_then(|v| v["item"]["text"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// The lines of an agent's stream in which the program itself says that the run failed (agy: a
/// `result` that is no success; Codex: `error` and `turn.failed`), and those that are no events.
fn failure_text(stream: &str) -> String {
    let failed = |line: &&str| match serde_json::from_str::<Value>(line) {
        Err(_) => true,
        Ok(v) => {
            v["type"] == "error"
                || v["type"] == "turn.failed"
                || (v["event"] == "result" && v["result"]["status"] != "SUCCESS")
        }
    };
    let lines: Vec<&str> = stream.lines().filter(failed).collect();
    lines.join("\n")
}

/// What a Claude event stream says about a used-up limit: the text of a failed `result` event,
/// and a refused `rate_limit_event`, whose return time is put in words `quota` reads.
fn claude_limit_text(stream: &str) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut said = String::new();
    for line in stream.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v["type"] == "result" && v["is_error"] == true {
            let error = v["result"].as_str().unwrap_or("");
            // "You've hit your limit · resets 3pm": not the wording other programs use.
            if error.to_lowercase().contains("hit your limit") {
                said.push_str("usage limit ");
            }
            said.push_str(error);
            said.push('\n');
        } else if v["type"] == "rate_limit_event" && v["rate_limit_info"]["status"] == "rejected" {
            said.push_str("usage limit");
            if let Some(at) = v["rate_limit_info"]["resetsAt"].as_u64() {
                said.push_str(&format!(" resets in {}s", at.saturating_sub(now)));
            }
            said.push('\n');
        }
    }
    said
}

/// opencode's own error lines in its stderr log (`--print-logs`): `level=ERROR ...`.
fn opencode_error_lines(stderr: &[u8]) -> String {
    String::from_utf8_lossy(stderr)
        .lines()
        .filter(|l| l.contains("level=ERROR"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// When opencode says that a request may be made again: `retryAfterMs` of its `error` event.
fn opencode_retry_after(stream: &str) -> Option<Duration> {
    stream
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|v| v["type"] == "error")
        .find_map(|v| v["error"]["retryAfterMs"].as_u64())
        .map(Duration::from_millis)
}

/// What opencode's service says when it does not serve a free model.
fn says_refused(text: &str) -> bool {
    text.to_lowercase().contains("free models work in opencode")
}

/// opencode logged a failed model request (it may then wait instead of exiting).
fn opencode_stream_failed(stderr: &[u8]) -> bool {
    String::from_utf8_lossy(stderr)
        .lines()
        .any(|l| l.contains("level=ERROR") && (l.contains("stream error") || says_refused(l)))
}

/// Stops the command and, on Windows, the processes it started.
fn stop_tree(child: &mut std::process::Child) {
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Keys of a field name taken from model text for a log line: plain name characters only,
/// at most 24 of them.
fn clip_name(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .take(24)
        .collect()
}

/// One short reason why an item of the model's reply is not an action memb can read. Built
/// from fixed sentences and, at most, a clipped field name: model text is never repeated.
pub(crate) fn why_not_an_action(object: &serde_json::Map<String, Value>) -> String {
    const ACTIONS: [(&str, &[&str], &[&str]); 8] = [
        (
            "TOPIC_ADD",
            &["title", "desc"],
            &["title", "desc", "properties"],
        ),
        (
            "KNOWLEDGE_UPSERT",
            &["title", "desc", "parents"],
            &["title", "desc", "parents", "properties"],
        ),
        (
            "CLAIM_ADD",
            &["title", "desc", "parents"],
            &["title", "desc", "parents", "properties"],
        ),
        (
            "CLAIM_SUPERSEDE",
            &["old_id", "title", "desc", "parents"],
            &["old_id", "title", "desc", "parents", "properties"],
        ),
        (
            "LESSON_ADD",
            &["title", "desc", "parents", "properties"],
            &["title", "desc", "parents", "properties"],
        ),
        (
            "LESSON_MERGE",
            &["keep_id", "retire_id", "patch"],
            &["keep_id", "retire_id", "patch"],
        ),
        ("UPDATE", &["id", "patch"], &["id", "patch"]),
        (
            "RETRACT",
            &["id"],
            &["id", "migrate_to_topic_id", "force_cascade"],
        ),
    ];
    let name = object.get("action").and_then(Value::as_str).unwrap_or("");
    let Some((_, required, allowed)) = ACTIONS.iter().find(|(n, _, _)| *n == name) else {
        return "action is missing or not a known action".into();
    };
    let id_problem = |field: &str, v: &Value| match v {
        Value::Number(n) if n.is_u64() => None,
        Value::Number(_) => Some(format!("{field} is not a whole number from 0 up")),
        Value::String(_) => Some(format!("{field} is a string, not a number")),
        _ => Some(format!("{field} is not a number")),
    };
    for field in ["id", "old_id", "keep_id", "retire_id"] {
        if let Some(problem) = object.get(field).and_then(|v| id_problem(field, v)) {
            return problem;
        }
    }
    if let Some(v) = object.get("migrate_to_topic_id").filter(|v| !v.is_null()) {
        if let Some(problem) = id_problem("migrate_to_topic_id", v) {
            return problem;
        }
    }
    for (label, list) in [
        ("parents", object.get("parents")),
        (
            "patch.parents",
            object.get("patch").and_then(|p| p.get("parents")),
        ),
    ] {
        match list {
            Some(Value::Array(items)) => {
                for (i, v) in items.iter().enumerate() {
                    if let Some(problem) = id_problem(&format!("{label}[{i}]"), v) {
                        return problem;
                    }
                }
            }
            Some(Value::Null) | None => {}
            Some(_) => return format!("{label} is not a list"),
        }
    }
    if let Some(field) = required.iter().find(|f| !object.contains_key(**f)) {
        return format!("missing field `{field}`");
    }
    if let Some(key) = object
        .keys()
        .find(|k| *k != "action" && !allowed.contains(&k.as_str()))
    {
        return format!("unknown field `{}`", clip_name(key));
    }
    for field in ["title", "desc"] {
        if object.get(field).is_some_and(|v| !v.is_string()) {
            return format!("{field} is not a string");
        }
    }
    "the fields do not match the action".into()
}

#[cfg(test)]
mod tests {
    #[test]
    fn call_info_reads_the_agy_stream_and_the_codex_header_and_nothing_else() {
        let argv = |s: &str| -> Vec<String> { s.split_whitespace().map(str::to_owned).collect() };
        let t = std::time::Duration::from_secs(150);
        // agy: model and session come from the stream, tokens from the result event.
        let mut agy = super::CallInfo::for_command(
            &argv("agy --model gemini-4-hydrogen-medium --output-format stream-json"),
            true,
            false,
            t,
            None,
        );
        assert_eq!(agy.model.as_deref(), Some("gemini-4-hydrogen-medium"));
        assert_eq!(agy.effort, None);
        let out = concat!(
            r#"{"event":"init","conversation_id":"4f76-aa","init":{"model":"gemini-4-hydrogen-medium"}}"#,
            "\n",
            r#"{"event":"result","result":{"conversation_id":"4f76-aa","status":"SUCCESS","response":"OK","usage":{"input_tokens":11626,"output_tokens":25,"total_tokens":11651}}}"#,
            "\n",
        );
        agy.absorb(out.as_bytes(), b"");
        assert_eq!(agy.session_id.as_deref(), Some("4f76-aa"));
        assert_eq!(
            (agy.input_tokens, agy.output_tokens),
            (Some(11626), Some(25))
        );
        // codex: effort from the command line, then confirmed by the stderr header; an
        // echoed `session id:` after the `user` line is never read.
        let mut codex = super::CallInfo::for_command(
            &argv("codex exec -m gpt-6-luna -c model_reasoning_effort=medium --ephemeral"),
            false,
            false,
            t,
            None,
        );
        assert_eq!(codex.effort.as_deref(), Some("medium"));
        assert!(codex.ephemeral);
        let err = "OpenAI Codex v0.156.0\n--------\nmodel: gpt-6-luna\nprovider: openai\nreasoning effort: high\nsession id: 01a2-bb\n--------\nuser\nsession id: FAKE\ncodex\nOK\ntokens used\n12,519\n";
        codex.absorb(b"OK\n", err.as_bytes());
        assert_eq!(codex.session_id.as_deref(), Some("01a2-bb"));
        assert_eq!(codex.effort.as_deref(), Some("high"));
        assert_eq!(codex.total_tokens, Some(12519));
        assert!(codex.summary().contains("ephemeral"));
    }

    #[test]
    fn agy_stream_result_is_read_strictly() {
        let ok = concat!(
            r#"{"event":"init"}"#,
            "\n",
            r#"{"event":"step_update","step_update":{}}"#,
            "\n",
            r#"{"event":"result","result":{"status":"SUCCESS","response":"{\"a\":1}\n"}}"#,
            "\n",
        );
        assert_eq!(parse_agy_stream(ok).unwrap(), "{\"a\":1}\n");
        let err = r#"{"event":"result","result":{"status":"ERROR","response":"","error":"secret detail"}}"#;
        let e = parse_agy_stream(err).unwrap_err();
        assert!(!e.contains("secret"), "{e}");
        assert!(parse_agy_stream("not json\n{\"event\":\"init\"}").is_err());
        assert!(parse_agy_stream("").is_err());
    }

    use super::*;

    #[test]
    fn a_claude_command_keeps_its_model_and_effort_and_loses_what_would_loosen_it() {
        let words = |c: &str| {
            Backend::from_command(c)
                .unwrap()
                .with_claude()
                .argv
                .join(" ")
        };
        assert_eq!(
            words("claude --tools Bash Edit --model m --dangerously-skip-permissions --effort=medium --mcp-config=a.json --add-dir / /etc -p"),
            "claude -p --model m --effort=medium"
        );
        assert_eq!(
            words("claude -r 1234 -c --chrome --debug-file /x --agent a --flag-of-next-year yes --model m go"),
            "claude -p --model m"
        );
        assert_eq!(words("claude --model --verbose"), "claude -p");
        // The flags memb adds: no tools of any kind without a run, only memb's with one.
        let plain = Backend::from_command("claude -p").unwrap().with_claude();
        let flags = plain.claude_flags();
        assert!(flags.contains(&"--tools=".to_string()), "{flags:?}");
        assert!(!flags.iter().any(|f| f.starts_with("--mcp-config")));
        let run = plain.with_agentic(
            super::AgenticLaunch {
                memb_exe: "/m/memb".into(),
                data_dir: "/d".into(),
                run_id: "r1".into(),
                token: "SECRET-TOKEN".into(),
                tools: Vec::new(),
            },
            std::time::Duration::from_secs(5),
        );
        let flags = run.claude_flags().join("\n");
        assert!(flags.contains("--tools=\n") && flags.contains("--allowedTools=mcp__memb"));
        assert!(!flags.contains("SECRET-TOKEN"));
        let config = run.agentic.as_ref().unwrap().claude_config();
        assert!(config.contains("${MEMB_CURATOR_TOKEN}") && !config.contains("SECRET-TOKEN"));
    }

    #[test]
    fn a_claude_session_around_memb_is_not_handed_on_but_the_sign_in_is() {
        for name in ["CLAUDECODE", "CLAUDE_EFFORT", "CLAUDE_CODE_SESSION_ID"] {
            assert!(super::is_claude_session_var(name), "{name}");
        }
        for name in [
            "CLAUDE_CONFIG_DIR",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "CLAUDE_CODE_USE_BEDROCK",
            "ANTHROPIC_API_KEY",
            "PATH",
        ] {
            assert!(!super::is_claude_session_var(name), "{name}");
        }
    }

    #[test]
    fn a_tool_that_is_not_membs_is_seen_in_claudes_first_event() {
        let init = |tools: &str| {
            format!(r#"{{"type":"system","subtype":"init","tools":{tools},"model":"m"}}"#)
        };
        let memb = init(r#"["mcp__memb__search","mcp__memb__propose"]"#);
        assert_eq!(super::claude_init(&memb, true), Some(false));
        assert_eq!(super::claude_init(&memb, false), Some(true));
        let bash = init(r#"["mcp__memb__search","Bash"]"#);
        assert_eq!(super::claude_init(&bash, true), Some(true));
        assert_eq!(super::claude_init(&init("[]"), false), Some(false));
        // No list at all is not a promise that there are no tools.
        assert_eq!(super::claude_init(&init("null"), true), Some(true));
        assert_eq!(
            super::claude_init(r#"{"type":"rate_limit_event"}"#, true),
            None
        );
        // The model at work before anyone said what it can use.
        assert_eq!(
            super::claude_init(r#"{"type":"assistant"}"#, true),
            Some(true)
        );
    }

    #[test]
    fn a_claude_answer_and_a_used_up_limit_are_read_from_its_own_events_only() {
        let ok = r#"{"type":"user","message":"usage limit quota"}
{"type":"result","is_error":false,"result":"[]"}"#;
        assert_eq!(super::parse_claude_stream(ok).unwrap(), "[]");
        assert_eq!(super::claude_limit_text(ok), "");
        let hit =
            r#"{"type":"result","is_error":true,"result":"You've hit your limit · resets 3pm"}"#;
        assert!(super::parse_claude_stream(hit).is_err());
        assert!(crate::quota::is_quota_error(&super::claude_limit_text(hit)));
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 7200;
        let refused = format!(
            r#"{{"type":"rate_limit_event","rate_limit_info":{{"status":"rejected","resetsAt":{at}}}}}"#
        );
        let wait = crate::quota::parse_reset(&super::claude_limit_text(&refused), 0, 0).unwrap();
        assert!((7190..=7200).contains(&wait.as_secs()), "{wait:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_claude_run_with_a_stray_tool_is_stopped_before_it_can_go_on() {
        use std::os::unix::fs::PermissionsExt;
        let script = std::env::temp_dir().join(format!("memb-claude-{}", std::process::id()));
        let started_with = |first: &str, rest: &str| {
            std::fs::write(&script, format!("#!/bin/sh\n{first}\n{rest}\n")).unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
            Backend::from_command(&script.display().to_string())
                .unwrap()
                .with_claude()
                .with_timeout(std::time::Duration::from_secs(20))
                .run_with_info("p")
        };
        let init = |tools: &str| {
            format!(
                r#"{{"type":"system","subtype":"init","session_id":"s1","model":"m","tools":{tools}}}"#
            )
        };
        let run = |tools: &str, rest: &str| started_with(&format!("echo '{}'", init(tools)), rest);
        let started = std::time::Instant::now();
        let (stopped, _) = run(r#"["Bash"]"#, "sleep 15");
        assert_eq!(
            stopped,
            Err(super::RunError::Other(
                "the model had tools other than memb's, so it was stopped".into()
            ))
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(8));
        let (answer, info) = run(
            "[]",
            r#"echo '{"type":"result","session_id":"s1","is_error":false,"result":"hello","usage":{"input_tokens":2,"cache_read_input_tokens":5,"output_tokens":3}}'"#,
        );
        assert_eq!(answer.unwrap(), "hello");
        assert_eq!((info.input_tokens, info.output_tokens), (Some(7), Some(3)));
        assert_eq!(info.model.as_deref(), Some("m"));
        // The list may arrive in pieces.
        let (head, tail) = (&init(r#"["Bash"]"#)[..40], &init(r#"["Bash"]"#)[40..]);
        let started = std::time::Instant::now();
        let (pieces, _) = started_with(
            &format!("printf '%s' '{head}'; sleep 0.3; echo '{tail}'"),
            "sleep 15",
        );
        assert!(pieces.is_err() && started.elapsed() < std::time::Duration::from_secs(8));
        // A turn of the model before the list stops the run.
        let started = std::time::Instant::now();
        let (early, _) = started_with(r#"echo '{"type":"assistant"}'"#, "sleep 15");
        assert!(early.is_err() && started.elapsed() < std::time::Duration::from_secs(8));
        // No list, or one in a line that never ends: the answer is not used.
        let answer = r#"{"type":"result","is_error":false,"result":"hello"}"#;
        let (silent, _) = started_with(&format!("echo '{answer}'"), "");
        assert!(silent.is_err());
        let (cut, _) = started_with(
            &format!("echo '{answer}'; printf '%s' '{}'", init(r#"["Bash"]"#)),
            "",
        );
        assert!(cut.is_err());
        let _ = std::fs::remove_file(&script);
    }

    #[test]
    fn only_a_free_model_that_is_named_sees_a_tool_of_opencode_and_may_not_use_it() {
        let launch = |c: &str| {
            Backend::from_command(c)
                .unwrap()
                .with_opencode("/h".into())
                .with_agentic(
                    AgenticLaunch {
                        memb_exe: "/m/memb".into(),
                        data_dir: "/d".into(),
                        run_id: "r1".into(),
                        token: "t".into(),
                        tools: Vec::new(),
                    },
                    DEFAULT_TIMEOUT,
                )
        };
        let permission = |c: &str| {
            serde_json::from_str::<Value>(&launch(c).opencode_config()).unwrap()["permission"]
                .clone()
        };
        let closed = serde_json::json!({"*": "deny", "memb_*": "allow"});
        assert_eq!(permission("opencode run -m azure/x"), closed);
        assert_eq!(permission("opencode run"), closed);
        let free = "opencode run --auto -m opencode/deepseek-v4.1-flash-free --yolo=true";
        assert_eq!(
            permission(free),
            serde_json::json!({"*": "deny", "memb_*": "allow", "read": "ask"})
        );
        let argv = launch(free).argv.join(" ");
        assert!(
            !argv.contains("--auto") && !argv.contains("--yolo"),
            "{argv}"
        );
    }

    #[test]
    fn a_free_model_of_opencode_is_known_by_its_name() {
        let free = |c: &str| Backend::from_command(c).unwrap().is_free_opencode();
        for c in [
            "opencode run -m opencode/deepseek-v4.1-flash-free",
            "opencode run --model=opencode/hy4-flash-free#high",
            "/usr/bin/opencode run --model opencode/big-pickle",
        ] {
            assert!(free(c), "{c}");
        }
        for c in [
            "opencode run -m azure/gpt-6-luna#high",
            "opencode run -m other/some-free",
            "opencode run -m opencode/some-paid",
            "opencode run",
            "opencode run -m",
            "claude -p --model opencode/x-free",
        ] {
            assert!(!free(c), "{c}");
        }
    }

    #[test]
    fn opencode_never_answers_through_its_shared_service() {
        let of = |c: &str| Backend::from_command(c).unwrap().with_opencode("/h".into());
        let adds = |c: &str, version| of(c).needs_standalone(|| version);
        assert!(adds("opencode run -m a/b", Some(2)));
        assert!(adds("opencode run -m a/b", None), "in doubt it is isolated");
        assert!(!adds("opencode run -m a/b", Some(1)), "it refuses the flag");
        assert!(!adds("opencode run --standalone -m a/b", Some(2)));
        assert!(!adds("opencode run --pure -m a/b", Some(1)));
        // What opencode 1.19.6 prints, and other ways to say it.
        for (said, want) in [
            ("1.19.6\n", Some(1)),
            ("opencode v2.0.1", Some(2)),
            ("", None),
        ] {
            assert_eq!(super::major(said), want, "{said}");
        }
        // What memb reads the answer with is there once, whoever wrote it.
        for c in ["opencode run", "opencode run --print-logs --format json"] {
            let words = of(c).argv;
            for flag in ["--format", "--print-logs"] {
                assert_eq!(words.iter().filter(|a| *a == flag).count(), 1, "{c}");
            }
        }
    }

    #[test]
    fn command_is_split_without_a_shell_and_bounded() {
        let b = Backend::from_command("claude -p").unwrap();
        assert_eq!(b.program(), "claude");
        assert!(Backend::from_command("   ").is_err());
        assert!(Backend::from_command(&"x ".repeat(65)).is_err());
        assert!(Backend::from_command(&"y".repeat(300)).is_err());
        let err = Backend::from_command(&"y".repeat(300)).unwrap_err();
        assert!(!err.contains("yyy"));
    }

    #[test]
    fn opencode_events_are_read_and_nothing_else() {
        let out = concat!(
            r#"{"type":"step_start","sessionID":"ses_abc","part":{"type":"step-start"}}"#,
            "\n",
            r#"{"type":"text","sessionID":"ses_abc","part":{"type":"text","text":"[{\"action\":\"DEFER\"}]"}}"#,
            "\n",
            r#"{"type":"step_finish","sessionID":"ses_abc","part":{"reason":"stop","tokens":{"total":958,"input":953,"output":5}}}"#,
            "\n",
        );
        assert_eq!(
            super::parse_opencode_stream(out).unwrap(),
            "[{\"action\":\"DEFER\"}]"
        );
        assert!(super::parse_opencode_stream("").is_err());
        assert!(super::parse_opencode_stream("level=INFO not json\n").is_err());
        let mut info = super::CallInfo::for_command(
            &"opencode run --pure --format json --variant medium -m azure/gpt-6-luna"
                .split(' ')
                .map(str::to_owned)
                .collect::<Vec<_>>(),
            false,
            true,
            std::time::Duration::from_secs(150),
            None,
        );
        assert_eq!(info.protocol, "opencode-json");
        assert_eq!(info.model.as_deref(), Some("azure/gpt-6-luna"));
        assert_eq!(info.effort.as_deref(), Some("medium"));
        info.absorb(out.as_bytes(), b"");
        assert_eq!(info.session_id.as_deref(), Some("ses_abc"));
        assert_eq!(
            (info.input_tokens, info.output_tokens, info.total_tokens),
            (Some(953), Some(5), Some(958))
        );
        // Only a logged ERROR about a failed request counts as a failure to stop at; an INFO
        // line that mentions the words is not an error.
        assert!(super::opencode_stream_failed(
            b"level=ERROR message=\"stream error\" x\n"
        ));
        assert!(!super::opencode_stream_failed(
            b"level=INFO message=\"stream error\" x\n"
        ));
        assert!(
            super::opencode_error_lines(b"level=INFO quota\nlevel=ERROR usage limit\n")
                .contains("usage limit")
        );
        assert!(!super::opencode_error_lines(b"level=INFO quota\n").contains("quota"));
    }

    #[cfg(windows)]
    fn stub_script(name: &str, body: &str) -> Backend {
        let path = std::env::temp_dir().join(format!("memb-oc-{}-{name}.cmd", std::process::id()));
        std::fs::write(&path, format!("@echo off\r\n{body}\r\n")).unwrap();
        Backend::from_command(&format!("cmd /C {}", path.display())).unwrap()
    }

    #[cfg(not(windows))]
    #[test]
    fn a_free_model_that_opencode_refuses_is_no_quota_and_stops_the_run() {
        let dir = std::env::temp_dir().join(format!("memb-oc-refused-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // The line is what opencode 2.6.7 wrote, without its stack. It ended by itself then; one that
        // stays is stopped at once too.
        for then in ["exit 1", "sleep 30"] {
            let script = dir.join("opencode.sh");
            std::fs::write(&script, format!("echo 'timestamp=2026-12-25T10:47:38.374Z level=ERROR run=804a8ca6 message=\"Failed to drain Session\" cause=\"AI.Error: Free usage limit reached. Free models work in OpenCode (https://opencode.ai); subscribe to OpenCode Go to keep going\"' >&2\n{then}\n")).unwrap();
            let started = std::time::Instant::now();
            let refused = Backend::from_command(&format!("sh {}", script.display()))
                .unwrap()
                .with_opencode(dir.clone())
                .with_timeout(Duration::from_secs(25))
                .run_classified("p");
            assert_eq!(refused.unwrap_err(), RunError::Refused, "{then}");
            assert!(started.elapsed() < Duration::from_secs(12), "{then}");
        }
        // The same words to a free model that was named, and so had its tool: the allowance is used up.
        let script = dir.join("opencode");
        std::fs::write(&script, "#!/bin/sh\necho '{\"type\":\"error\",\"error\":{\"type\":\"provider.free-limit\",\"status\":429,\"retryAfterMs\":3869000}}'\necho 'level=ERROR cause=\"AI.Error: Free usage limit reached. Free models work in OpenCode\"' >&2\nexit 1\n").unwrap();
        let named = Backend::from_command(&format!(
            "{} run --standalone -m opencode/x-free",
            script.display()
        ))
        .unwrap()
        .with_opencode(dir.clone());
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .unwrap();
        assert_eq!(
            named
                .with_timeout(Duration::from_secs(25))
                .run_classified("p")
                .unwrap_err(),
            RunError::Quota(Some(Duration::from_millis(3_869_000)))
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn an_opencode_run_is_isolated_read_and_stopped_early_on_a_quota_error() {
        use std::time::Instant;
        let home = std::env::temp_dir().join(format!("memb-oc-home-{}", std::process::id()));
        // The answer comes from the stream; the isolation flags reach the process.
        let ok = stub_script(
            "ok",
            r#"echo {"type":"text","sessionID":"ses_t1","part":{"text":"HELLO %OPENCODE_DISABLE_CLAUDE_CODE%%OPENCODE_DISABLE_PROJECT_CONFIG%%OPENCODE_DISABLE_EXTERNAL_SKILLS%"}}"#,
        )
        .with_opencode(home.clone());
        let (reply, info) = ok.run_with_info("p");
        assert_eq!(reply.unwrap().trim(), "HELLO 111");
        assert_eq!(info.session_id.as_deref(), Some("ses_t1"));
        assert_eq!(info.transcript.as_deref(), Some("opencode export ses_t1"));
        // A quota error on stderr with no answer: the run is stopped at once, not at the timeout.
        let hang = stub_script(
            "quota",
            "echo level=ERROR message=\"stream error\" error.error=\"AI_APICallError: Free usage limit reached. subscribe\" 1>&2\r\nping -n 30 127.0.0.1 >nul",
        )
        .with_opencode(home.clone())
        .with_timeout(Duration::from_secs(25));
        let started = Instant::now();
        let err = hang.run_classified("p").unwrap_err();
        assert!(matches!(err, RunError::Quota(_)), "{err:?}");
        assert!(
            started.elapsed() < Duration::from_secs(12),
            "{:?}",
            started.elapsed()
        );
        // opencode 2 refuses its free models without its own tools: no quota, and waiting does not
        // help. The line is what opencode 2.6.7 wrote, without its stack. It ended by itself then; one
        // that stays is stopped at once too.
        for (name, then) in [
            ("refused", "exit /b 1"),
            ("refused-stays", "ping -n 30 127.0.0.1 >nul"),
        ] {
            let refused = stub_script(
                name,
                &format!("echo timestamp=2026-12-25T10:47:38.374Z level=ERROR run=804a8ca6 message=\"Failed to drain Session\" cause=\"AI.Error: Free usage limit reached. Free models work in OpenCode (https://opencode.ai); subscribe to OpenCode Go to keep going\" 1>&2\r\n{then}"),
            )
            .with_opencode(home.clone())
            .with_timeout(Duration::from_secs(25));
            let started = Instant::now();
            assert_eq!(
                refused.run_classified("p").unwrap_err(),
                RunError::Refused,
                "{name}"
            );
            assert!(started.elapsed() < Duration::from_secs(12), "{name}");
        }
        // A failed request that is not a quota message is an ordinary failure, also stopped early.
        let other = stub_script(
            "other",
            "echo level=ERROR message=\"stream error\" error.error=\"model not found\" 1>&2\r\nping -n 30 127.0.0.1 >nul",
        )
        .with_opencode(home.clone())
        .with_timeout(Duration::from_secs(25));
        let started = Instant::now();
        assert!(matches!(
            other.run_classified("p").unwrap_err(),
            RunError::Other(_)
        ));
        assert!(started.elapsed() < Duration::from_secs(12));
        // The words on stdout (protocol events) are not an error message either: only ERROR log lines count.
        let stdout_words = stub_script(
            "stdout",
            "echo {\"type\":\"step_start\",\"sessionID\":\"ses_q\",\"part\":{\"text\":\"usage limit quota\"}}\r\nexit /b 1",
        )
        .with_opencode(home.clone());
        assert!(matches!(
            stdout_words.run_classified("p").unwrap_err(),
            RunError::Other(_)
        ));
        // A session event on stdout before the failed request does not keep the run waiting.
        let after_event = stub_script(
            "event",
            "echo {\"type\":\"step_start\",\"sessionID\":\"ses_e\",\"part\":{}}\r\necho level=ERROR message=\"stream error\" error.error=\"Free usage limit reached\" 1>&2\r\nping -n 30 127.0.0.1 >nul",
        )
        .with_opencode(home.clone())
        .with_timeout(Duration::from_secs(25));
        let started = Instant::now();
        assert!(matches!(
            after_event.run_classified("p").unwrap_err(),
            RunError::Quota(_)
        ));
        assert!(
            started.elapsed() < Duration::from_secs(12),
            "{:?}",
            started.elapsed()
        );
        // An INFO line that mentions "quota" on a failing run is not read as a quota error.
        let info_only = stub_script(
            "info",
            "echo level=INFO message=\"quota check ok\" 1>&2\r\nexit /b 1",
        )
        .with_opencode(home.clone());
        assert!(matches!(
            info_only.run_classified("p").unwrap_err(),
            RunError::Other(_)
        ));
        let _ = std::fs::remove_dir_all(&home);
    }

    // A real child process: Windows commands that echo stdin and the environment.
    #[cfg(windows)]
    #[test]
    fn the_command_gets_stdin_and_memb_internal_and_cannot_flood_or_hang() {
        let echo = Backend::from_command("findstr ^").unwrap();
        assert_eq!(
            echo.run("hello\r\nworld\r\n").unwrap().trim(),
            "hello\r\nworld"
        );
        let env = Backend::from_command("cmd /C echo %MEMB_INTERNAL%").unwrap();
        assert_eq!(env.run("").unwrap().trim(), "1");
        // The command starts in the directory it is given, not in the caller's.
        let sandbox =
            std::env::temp_dir().join(format!("memb-sandbox-test-{}", std::process::id()));
        std::fs::create_dir_all(&sandbox).unwrap();
        // `cd` prints the real long path, so the sandbox is spelled that way too (8.3 temp folders).
        let sandbox = std::path::PathBuf::from(
            std::fs::canonicalize(&sandbox)
                .unwrap()
                .to_string_lossy()
                .trim_start_matches(r"\\?\"),
        );
        let in_sandbox = Backend::from_command("cmd /C cd")
            .unwrap()
            .with_cwd(sandbox.clone());
        let shown = in_sandbox.run("").unwrap();
        assert_eq!(
            shown.trim().to_lowercase(),
            sandbox
                .canonicalize()
                .unwrap()
                .to_string_lossy()
                .trim_start_matches(r"\\?\")
                .to_lowercase()
        );
        let _ = std::fs::remove_dir_all(&sandbox);
        let fail = Backend::from_command("cmd /C exit 3").unwrap();
        assert!(fail.run("").unwrap_err().contains("exit 3"));
        let missing = Backend::from_command("memb-no-such-program-xyz").unwrap();
        assert!(missing.run("").is_err());
        let slow = Backend::from_command("ping -n 30 127.0.0.1")
            .unwrap()
            .with_timeout(Duration::from_millis(600));
        let started = Instant::now();
        assert!(slow.run("").unwrap_err().contains("timed out"));
        assert!(started.elapsed() < Duration::from_secs(10));
        // A wrapper (cmd /C) runs the real program as a child: the limit must still stop it.
        let wrapped = Backend::from_command("cmd /C ping -n 30 127.0.0.1")
            .unwrap()
            .with_timeout(Duration::from_millis(600));
        let started = Instant::now();
        assert!(wrapped.run("").unwrap_err().contains("timed out"));
        assert!(
            started.elapsed() < Duration::from_secs(8),
            "{:?}",
            started.elapsed()
        );
        let flood_wrapped = Backend::from_command("cmd /C ping -n 30 127.0.0.1 -t")
            .unwrap()
            .with_timeout(Duration::from_millis(300));
        assert!(flood_wrapped.run("").is_err());
        // A program the command leaves running after it exits is stopped with the job.
        let left = Backend::from_command("cmd /C start /B ping -n 37 127.0.0.1 >nul")
            .unwrap()
            .with_timeout(Duration::from_secs(20));
        let started = Instant::now();
        left.run("").unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        std::thread::sleep(Duration::from_millis(800));
        let alive = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", "(Get-CimInstance Win32_Process | Where-Object { $_.Name -eq 'PING.EXE' -and $_.CommandLine -like '*-n 37 *' }).Count"])
            .output()
            .unwrap();
        assert!(
            String::from_utf8_lossy(&alive.stdout).trim().is_empty()
                || String::from_utf8_lossy(&alive.stdout).trim() == "0",
            "left-over ping: {}",
            String::from_utf8_lossy(&alive.stdout)
        );
        let flood = Backend::from_command(
            "cmd /C for /L %i in (1,1,20000) do @echo 0123456789012345678901234567890123456789",
        )
        .unwrap();
        assert!(flood.run("").unwrap_err().contains("too much output"));
    }

    /// The Unix twins of the two Windows tests above, with shell scripts for `cmd` lines.
    #[cfg(unix)]
    mod unix {
        use super::*;

        fn script(name: &str, body: &str) -> Backend {
            let path =
                std::env::temp_dir().join(format!("memb-oc-{}-{name}.sh", std::process::id()));
            std::fs::write(&path, body).unwrap();
            Backend::from_command(&format!("sh {}", path.display())).unwrap()
        }

        #[test]
        fn the_command_gets_stdin_and_memb_internal_and_cannot_flood_or_hang() {
            let echo = Backend::from_command("cat").unwrap();
            assert_eq!(echo.run("hello\nworld\n").unwrap(), "hello\nworld\n");
            assert_eq!(
                script("env", "echo $MEMB_INTERNAL").run("").unwrap().trim(),
                "1"
            );
            let sandbox = std::env::temp_dir().canonicalize().unwrap();
            let shown = Backend::from_command("pwd")
                .unwrap()
                .with_cwd(sandbox.clone());
            assert_eq!(shown.run("").unwrap().trim(), sandbox.to_str().unwrap());
            assert!(script("fail", "exit 3")
                .run("")
                .unwrap_err()
                .contains("exit 3"));
            assert!(Backend::from_command("memb-no-such-program-xyz")
                .unwrap()
                .run("")
                .is_err());
            // The limit stops the command and what a wrapper started; the output pipe is let go.
            for (name, body) in [
                ("slow", "exec sleep 30"),
                ("wrapped", "sleep 30; echo late"),
            ] {
                let started = Instant::now();
                let slow = script(name, body).with_timeout(Duration::from_millis(600));
                assert!(slow.run("").unwrap_err().contains("timed out"));
                assert!(started.elapsed() < Duration::from_secs(8), "{name}");
            }
            let flood = script("flood", "yes 0123456789012345678901234567890123456789");
            assert!(flood.run("").unwrap_err().contains("too much output"));
        }

        #[test]
        fn a_program_the_command_leaves_running_is_stopped_with_it() {
            let left = script("left", "sleep 37 & echo $!").with_timeout(Duration::from_secs(20));
            let started = Instant::now();
            let pid = left.run("").unwrap().trim().to_owned();
            assert!(started.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(300));
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"));
            assert!(stat.map_or(true, |s| s.contains(") Z ")), "still running");
        }

        #[test]
        fn an_opencode_run_is_isolated_read_and_stopped_early_on_a_quota_error() {
            let home = std::env::temp_dir().join(format!("memb-oc-home-{}", std::process::id()));
            let ok = script(
                "ok",
                r#"echo '{"type":"text","sessionID":"ses_t1","part":{"text":"HELLO '$OPENCODE_DISABLE_CLAUDE_CODE$OPENCODE_DISABLE_PROJECT_CONFIG$OPENCODE_DISABLE_EXTERNAL_SKILLS' '$HOME'"}}'"#,
            )
            .with_opencode(home.clone());
            let (reply, info) = ok.run_with_info("p");
            assert_eq!(
                reply.unwrap().trim(),
                format!("HELLO 111 {}", home.display())
            );
            assert_eq!(info.transcript.as_deref(), Some("opencode export ses_t1"));
            for (name, said, quota) in [
                ("hang", "Free usage limit reached. subscribe", true),
                ("other", "model not found", false),
            ] {
                let body = format!(
                    "echo 'level=ERROR message=\"stream error\" error.error=\"{said}\"' 1>&2\nsleep 30"
                );
                let run = script(name, &body)
                    .with_opencode(home.clone())
                    .with_timeout(Duration::from_secs(25));
                let started = Instant::now();
                let e = run.run_classified("p").unwrap_err();
                assert_eq!(matches!(e, RunError::Quota(_)), quota, "{e:?}");
                assert!(started.elapsed() < Duration::from_secs(12));
            }
            let _ = std::fs::remove_dir_all(&home);
        }
    }
    fn launch(root: &std::path::Path) -> AgenticLaunch {
        AgenticLaunch {
            memb_exe: r"C:\Program Files\memb.exe".into(),
            data_dir: root.join("data"),
            run_id: "r1".into(),
            token: "TOKEN-1".into(),
            tools: vec!["propose".into(), "finish".into()],
        }
    }

    #[test]
    fn agy_gets_an_agent_without_its_own_tools_and_membs_server() {
        let root = std::env::temp_dir().join(format!("memb-agyfiles-{}", std::process::id()));
        let servers = launch(&root).write_agy_files(&root).unwrap();
        let text = std::fs::read_to_string(&servers).unwrap();
        let v: Value = serde_json::from_str(&text).unwrap();
        let memb = &v["mcpServers"]["memb"];
        assert_eq!(memb["args"], serde_json::json!(["mcp", "--curator"]));
        assert_eq!(memb["env"][TOKEN_VAR], "TOKEN-1");
        assert_eq!(memb["tools"]["propose"]["eager"], true);
        let gemini = root.join(".gemini");
        let agent = std::fs::read_to_string(gemini.join("config/agents/memb-curator.md")).unwrap();
        assert!(agent.contains("excludeDefaultComponents: true\ntools: []"));
        let settings =
            std::fs::read_to_string(gemini.join("antigravity-cli/settings.json")).unwrap();
        let settings: Value = serde_json::from_str(&settings).unwrap();
        assert_eq!(settings["permissions"]["allow"][0], "mcp(memb/*)");
        std::fs::remove_dir_all(&root).unwrap();
        // Of the configured command only the model and the effort are used.
        let agy = Backend::from_command(
            "agy --model g --dangerously-skip-permissions --effort low --print-timeout 150s",
        )
        .unwrap()
        .with_agy(root);
        assert_eq!(agy.argv, ["agy", "--model", "g", "--effort", "low"]);
    }

    #[test]
    fn codex_gets_membs_server_in_words_that_are_toml_and_hold_no_token() {
        let words = launch(std::path::Path::new("/x")).codex_words();
        assert!(!words.iter().any(|w| w.contains("TOKEN-1")), "{words:?}");
        let has = |w: &str| words.iter().any(|x| x == w);
        assert!(
            has(r#"mcp_servers.memb.command="C:\\Program Files\\memb.exe""#),
            "{words:?}"
        );
        assert!(has("features.shell_tool=false") && has(r#"web_search="disabled""#));
        // Every run, also one with a command of the user's own, goes without an AGENTS.md.
        assert!(has("project_doc_max_bytes=0"), "{words:?}");
        assert!(words
            .iter()
            .any(|w| w.starts_with("mcp_servers.memb.env={")
                && w.contains("MEMB_CURATOR_RUN=\"r1\"")));
    }

    #[test]
    fn a_codex_command_of_ones_own_leaves_the_setup_out_too() {
        let argv = |c: &str| Backend::from_command(c).unwrap().with_codex().argv;
        let own = argv("codex exec -m x --disable hooks").join(" ");
        for word in [
            "--ignore-user-config",
            "--ignore-rules",
            "--disable plugins",
            "-s read-only",
        ] {
            assert!(own.contains(word), "{own}");
        }
        assert_eq!(own.matches("--disable hooks").count(), 1, "{own}");
    }

    #[test]
    fn what_an_agent_read_is_not_taken_for_a_limit() {
        let read = r#"{"type":"item.completed","item":{"type":"mcp_tool_call","result":"usage limit reached"}}"#;
        let failed =
            r#"{"type":"turn.failed","error":{"message":"You have hit your usage limit."}}"#;
        assert_eq!(failure_text(read), "");
        assert_eq!(failure_text(&format!("{read}\n{failed}")), failed);
        let agy = r#"{"event":"result","result":{"status":"ERROR","error":"RESOURCE_EXHAUSTED"}}"#;
        assert_eq!(failure_text(agy), agy);
        let done =
            r#"{"event":"result","result":{"status":"SUCCESS","response":"the usage limit is 5"}}"#;
        assert_eq!(failure_text(done), "");
    }
}
