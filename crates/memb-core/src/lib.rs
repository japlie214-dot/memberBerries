use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;

pub const MAX_TITLE_BYTES: usize = 160;
pub const MAX_DESC_BYTES: usize = 4096;
pub const MAX_PARENTS: usize = 8;
pub const MAX_PROPERTIES_BYTES: usize = 4096;
pub const MAX_QUERY_BYTES: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Form {
    Topic,
    /// Written as `fact`. The old name `knowledge` is still accepted when reading stored nodes
    /// and tool input (a store written before 0.19.0 keeps working); only `fact` is written.
    #[serde(rename = "fact", alias = "knowledge")]
    Fact,
    Claim,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NodeStatus {
    #[default]
    Active,
    Superseded,
    Retracted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    pub title: String,
    #[serde(alias = "body")]
    pub desc: String,
    /// The node's form: `topic`, `fact` or `claim`. The old field name `kind` is still accepted
    /// in tool input and stored data; only `form` is written.
    #[serde(alias = "kind")]
    pub form: Form,
    #[serde(default)]
    pub parents: Vec<u64>,
    #[serde(default)]
    pub properties: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodePatch {
    pub title: Option<String>,
    #[serde(alias = "body")]
    pub desc: Option<String>,
    pub parents: Option<Vec<u64>>,
    /// Merges keys into existing properties; null values remove the key.
    pub properties: Option<BTreeMap<String, Value>>,
}

/// The pocket every node belongs to until pockets exist: the one built-in memory pocket.
pub const DEFAULT_POCKET: &str = "memory";
/// The version of the form a node was written under. Built-in forms are at version 1.
pub const DEFAULT_FORM_VERSION: u32 = 1;

fn default_pocket() -> String {
    DEFAULT_POCKET.to_string()
}

fn default_form_version() -> u32 {
    DEFAULT_FORM_VERSION
}

/// A stored node. `form` is written as `form`; a record written before 0.23.0 carries the same
/// value under `kind`, which is still read (see `NodeWire`). `pocket` and `form_version` are
/// reserved for pockets and custom forms: every node today is in the `memory` pocket at form
/// version 1, and records written before 0.23.0 load with those defaults.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "NodeWire")]
pub struct Node {
    pub id: u64,
    pub title: String,
    pub desc: String,
    pub form: Form,
    #[serde(default)]
    pub status: NodeStatus,
    #[serde(default)]
    pub parents: Vec<u64>,
    #[serde(default)]
    pub properties: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<u64>,
    #[serde(default)]
    pub created_at_ms: u64,
    #[serde(default)]
    pub updated_at_ms: u64,
    #[serde(default = "default_pocket")]
    pub pocket: String,
    #[serde(default = "default_form_version")]
    pub form_version: u32,
}

/// What a stored node looks like on the wire. Both `form` and the old `kind` may be present
/// (the store writes both so that an older program can still read a newer store); `form` wins
/// and a disagreement is an error.
#[derive(Deserialize)]
struct NodeWire {
    id: u64,
    title: String,
    desc: String,
    #[serde(default)]
    form: Option<Form>,
    #[serde(default)]
    kind: Option<Form>,
    #[serde(default)]
    status: NodeStatus,
    #[serde(default)]
    parents: Vec<u64>,
    #[serde(default)]
    properties: BTreeMap<String, Value>,
    #[serde(default)]
    supersedes: Option<u64>,
    #[serde(default)]
    created_at_ms: u64,
    #[serde(default)]
    updated_at_ms: u64,
    #[serde(default = "default_pocket")]
    pocket: String,
    #[serde(default = "default_form_version")]
    form_version: u32,
}

impl TryFrom<NodeWire> for Node {
    type Error = String;
    fn try_from(w: NodeWire) -> Result<Self, String> {
        let form = match (w.form, w.kind) {
            (Some(f), Some(k)) if f != k => return Err("a node has both form and kind and they disagree".into()),
            (Some(f), _) | (None, Some(f)) => f,
            (None, None) => return Err("missing field `form`".into()),
        };
        Ok(Node {
            id: w.id,
            title: w.title,
            desc: w.desc,
            form,
            status: w.status,
            parents: w.parents,
            properties: w.properties,
            supersedes: w.supersedes,
            created_at_ms: w.created_at_ms,
            updated_at_ms: w.updated_at_ms,
            pocket: w.pocket,
            form_version: w.form_version,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError(pub String);

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ValidationError {}

fn secret_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)-----BEGIN +(?:[A-Z0-9]+ +)*PRIVATE +KEY-----|\b(?:AKIA|ASIA)[A-Z0-9]{16}\b|\b(?:gh[pousr]_|github_pat_|sk-(?:proj-|ant-)?|xox[baprs]-)[A-Z0-9_\-]{12,}|\b(?:bearer|api[_ -]?key|password|passwd|secret|access[_ -]?token)\s*[:= ]\s*\S{8,}")
            .expect("valid secret regex")
    })
}

pub fn reject_secrets(text: &str) -> Result<(), ValidationError> {
    if secret_regex().is_match(text) {
        return Err(ValidationError(
            "rejected: input appears to contain a credential or private key".into(),
        ));
    }
    Ok(())
}

pub fn validate_title(title: &str) -> Result<String, ValidationError> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return Err(ValidationError("title must not be empty".into()));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(ValidationError("title must be single-line".into()));
    }
    if trimmed.len() > MAX_TITLE_BYTES {
        return Err(ValidationError(format!("title exceeds {MAX_TITLE_BYTES} UTF-8 bytes")));
    }
    reject_secrets(trimmed)?;
    Ok(trimmed.to_string())
}

pub fn validate_desc(desc: &str) -> Result<String, ValidationError> {
    let trimmed = desc.trim();
    if trimmed.is_empty() {
        return Err(ValidationError("desc must not be empty".into()));
    }
    if trimmed.len() > MAX_DESC_BYTES {
        return Err(ValidationError(format!("desc exceeds {MAX_DESC_BYTES} UTF-8 bytes")));
    }
    if trimmed.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')) {
        return Err(ValidationError("desc contains control characters".into()));
    }
    reject_secrets(trimmed)?;
    Ok(trimmed.to_string())
}

pub fn validate_properties(props: &BTreeMap<String, Value>) -> Result<(), ValidationError> {
    let serialized = serde_json::to_string(props)
        .map_err(|e| ValidationError(format!("invalid properties JSON: {e}")))?;
    if serialized.len() > MAX_PROPERTIES_BYTES {
        return Err(ValidationError(format!(
            "properties JSON exceeds {MAX_PROPERTIES_BYTES} bytes"
        )));
    }
    fn check_value(value: &Value) -> Result<(), ValidationError> {
        match value {
            Value::String(text) => reject_secrets(text),
            Value::Array(values) => { for value in values { check_value(value)?; } Ok(()) },
            Value::Object(map) => {
                for (key, value) in map {
                    reject_secrets(key)?;
                    if let Value::String(text) = value {
                        reject_secrets(&format!("{key}={text}"))?;
                    }
                    check_value(value)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
    for (key, value) in props {
        reject_secrets(key)?;
        if let Value::String(text) = value {
            reject_secrets(&format!("{key}={text}"))?;
        }
        check_value(value)?;
    }
    Ok(())
}

pub fn validate_parents_shape(form: Form, parents: &[u64]) -> Result<Vec<u64>, ValidationError> {
    if parents.len() > MAX_PARENTS { return Err(ValidationError("too many parents".into())); }
    let mut dedup = Vec::with_capacity(parents.len());
    for &p in parents {
        if dedup.contains(&p) { return Err(ValidationError("duplicate parent".into())); }
        dedup.push(p);
    }
    match form {
        Form::Topic => {
            if !dedup.is_empty() {
                return Err(ValidationError("topic nodes must not have parents".into()));
            }
        }
        Form::Fact | Form::Claim => {
            if dedup.is_empty() || dedup.len() > MAX_PARENTS {
                return Err(ValidationError(format!(
                    "{:?} nodes require 1..={MAX_PARENTS} parents",
                    form
                )));
            }
        }
    }
    Ok(dedup)
}

impl Draft {
    pub fn validate(self) -> Result<Self, ValidationError> {
        let title = validate_title(&self.title)?;
        let desc = validate_desc(&self.desc)?;
        let parents = validate_parents_shape(self.form, &self.parents)?;
        validate_properties(&self.properties)?;
        Ok(Self {
            title,
            desc,
            form: self.form,
            parents,
            properties: self.properties,
        })
    }
}

pub fn validate_query(query: &str) -> Result<String, ValidationError> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Err(ValidationError("query must not be empty".into()));
    }
    if trimmed.len() > MAX_QUERY_BYTES {
        return Err(ValidationError(format!("query exceeds {MAX_QUERY_BYTES} bytes")));
    }
    Ok(trimmed.to_string())
}

/// A node body longer than this many UTF-8 bytes gets a "large node" warning. The hard limit is
/// `MAX_DESC_BYTES`; this softer bound is about a third of it, a judgement call: a durable fact
/// or decision rarely needs more than a few paragraphs.
pub const WARN_DESC_BYTES: usize = 1500;

fn dump_line_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // Lines that look machine-made rather than written: timestamps, hex dumps, stack frames,
        // table rows, code fences, and shell prompts.
        Regex::new(
            r#"(?ix)^\s*(?:
                \[?\d{4}-\d{2}-\d{2}[\sT]\d{2}:\d{2}
              | \[?\d{2}:\d{2}:\d{2}
              | (?:0x)?[0-9a-f]{8}\s*[:\s][0-9a-f]{2}\s
              | at\s+\S+\(.*\)
              | at\s+\S+\s+\(
              | File\s+".*",\s+line\s+\d+
              | \|.*\|.*\|
              | ```
              | [$>]\s+\S
            )"#,
        )
        .expect("valid dump regex")
    })
}

fn temp_path_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:\\AppData\\Local\\Temp\\|\\Temp\\|\bC:\\tmp\\|(?:^|[\s`'\x22(])/tmp/|/var/folders/)")
            .expect("valid temp path regex")
    })
}

fn todo_line_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?im)^\s*(?:[-*]\s*\[[ xX]\]|TODO\b|FIXME\b)").expect("valid todo regex"))
}

/// Hygiene warnings for a node body, shown to the model in the tool result. They never block a
/// write: the node is stored exactly as given. Heuristics only, so they can be wrong in both
/// directions; the point is to nudge the model away from saving dumps, progress logs and scratch
/// paths, which crowd out the durable facts memory is for.
pub fn hygiene_warnings(desc: &str) -> Vec<String> {
    let mut out = Vec::new();
    let text = desc.trim();
    if text.len() > WARN_DESC_BYTES {
        out.push(format!(
            "large node: {} bytes; memory is for short durable facts, so consider keeping only the decision or fact and linking the detail elsewhere",
            text.len()
        ));
    }
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let flagged = lines.iter().filter(|l| dump_line_regex().is_match(l)).count();
    if flagged >= 6 && flagged * 2 >= lines.len() {
        out.push(format!(
            "looks like a raw dump: {flagged} of {} lines look like logs, code, a table or a trace; save the conclusion instead of the output",
            lines.len()
        ));
    }
    if todo_line_regex().find_iter(text).count() >= 3 {
        out.push("looks like task progress or a TODO list; memory is for durable facts and decisions, not work in progress".into());
    }
    if temp_path_regex().is_match(text) {
        out.push("mentions a temporary path, which will not exist later; save the lasting fact instead".into());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_is_written_as_fact_and_the_old_names_are_still_read() {
        assert_eq!(serde_json::to_string(&Form::Fact).unwrap(), "\"fact\"");
        assert_eq!(serde_json::from_str::<Form>("\"fact\"").unwrap(), Form::Fact);
        assert_eq!(serde_json::from_str::<Form>("\"knowledge\"").unwrap(), Form::Fact);
        assert!(serde_json::from_str::<Form>("\"fakt\"").is_err());
        // A stored node written before 0.19.0 (field `kind`, value `knowledge`) reads back and is
        // rewritten as `form: fact`, in the memory pocket at form version 1.
        let old = r#"{"id":2,"title":"t","desc":"d","kind":"knowledge","status":"active","parents":[1],"properties":{},"supersedes":null,"created_at_ms":1,"updated_at_ms":1}"#;
        let node: Node = serde_json::from_str(old).unwrap();
        assert_eq!(node.form, Form::Fact);
        let written = serde_json::to_string(&node).unwrap();
        assert!(written.contains("\"form\":\"fact\"") && !written.contains("\"kind\""), "{written}");
        assert!(written.contains("\"pocket\":\"memory\"") && written.contains("\"form_version\":1"), "{written}");
        // A record carrying both names (the transition format the store writes) reads; a
        // disagreement or neither name is an error.
        let both = r#"{"id":2,"title":"t","desc":"d","form":"fact","kind":"fact","parents":[1]}"#;
        assert_eq!(serde_json::from_str::<Node>(both).unwrap().form, Form::Fact);
        let clash = r#"{"id":2,"title":"t","desc":"d","form":"fact","kind":"claim","parents":[1]}"#;
        assert!(serde_json::from_str::<Node>(clash).is_err());
        let neither = r#"{"id":2,"title":"t","desc":"d","parents":[1]}"#;
        assert!(serde_json::from_str::<Node>(neither).is_err());
        // Tool input: `form` is the name, `kind` is accepted, both together are refused.
        let d1: Draft = serde_json::from_str(r#"{"title":"t","desc":"d","form":"topic"}"#).unwrap();
        let d2: Draft = serde_json::from_str(r#"{"title":"t","desc":"d","kind":"topic"}"#).unwrap();
        assert_eq!(d1, d2);
        assert!(serde_json::from_str::<Draft>(r#"{"title":"t","desc":"d","form":"topic","kind":"topic"}"#).is_err());
        assert!(!serde_json::to_string(&d1).unwrap().contains("kind"));
    }

    #[test]
    fn normal_nodes_get_no_hygiene_warning() {
        assert!(hygiene_warnings("Water the orchard on Mondays; the Friday schedule was dropped after the pump change.").is_empty());
        let paragraphs = "The decision is to keep one redb store. ".repeat(20);
        assert!(paragraphs.len() < WARN_DESC_BYTES);
        assert!(hygiene_warnings(&paragraphs).is_empty());
        assert!(hygiene_warnings("Use `cargo test --workspace`.\n\n```\ncargo test\n```").is_empty());
    }

    #[test]
    fn oversized_nodes_warn_but_stay_valid() {
        let long = "A durable sentence about the orchard. ".repeat(60);
        assert!(long.len() > WARN_DESC_BYTES && long.len() <= MAX_DESC_BYTES);
        let warnings = hygiene_warnings(&long);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].starts_with("large node"));
        assert!(validate_desc(&long).is_ok());
    }

    #[test]
    fn dumps_warn() {
        let log = (0..10)
            .map(|i| format!("2026-12-01 10:0{i}:00 INFO worker {i} finished"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(hygiene_warnings(&log).iter().any(|w| w.starts_with("looks like a raw dump")));
        let trace = "Traceback (most recent call last):\n  File \"a.py\", line 1, in x\n  File \"b.py\", line 2, in y\n  File \"c.py\", line 3, in z\n  File \"d.py\", line 4, in w\n  File \"e.py\", line 5, in v\n  File \"f.py\", line 6, in u\nValueError: bad";
        assert!(hygiene_warnings(trace).iter().any(|w| w.starts_with("looks like a raw dump")));
        let table = "| a | b | c |\n|---|---|---|\n| 1 | 2 | 3 |\n| 4 | 5 | 6 |\n| 7 | 8 | 9 |\n| 1 | 2 | 3 |";
        assert!(hygiene_warnings(table).iter().any(|w| w.starts_with("looks like a raw dump")));
    }

    #[test]
    fn progress_lists_and_temp_paths_warn() {
        let todo = "- [x] first\n- [ ] second\n- [ ] third\n";
        assert!(hygiene_warnings(todo).iter().any(|w| w.contains("task progress")));
        assert!(hygiene_warnings(r"The build output is in C:\Users\x\AppData\Local\Temp\build.log").iter().any(|w| w.contains("temporary path")));
        assert!(hygiene_warnings("Scratch files live in /tmp/build and are gone after reboot").iter().any(|w| w.contains("temporary path")));
    }

    #[test]
    fn hygiene_warnings_do_not_replace_the_secret_check() {
        assert!(validate_desc("password=synthetic-value-123").is_err());
    }

    #[test]
    fn validates_draft_with_desc_and_properties() {
        let mut props = BTreeMap::new();
        props.insert("confidence".into(), serde_json::json!(0.92));
        let d = Draft {
            title: "Unified Graph".into(),
            desc: "Single redb store without project scoping.".into(),
            form: Form::Topic,
            parents: vec![],
            properties: props,
        };
        assert!(d.validate().is_ok());
    }

    #[test]
    fn rejects_nested_credential_fields_and_unescaped_values() {
        for value in [serde_json::json!({"password": "synthetic-value-123"}),
                      serde_json::json!([{"api_key": "synthetic-value-123"}]),
                      serde_json::json!({"text": "password=synthetic-value-123"})] {
            let props = BTreeMap::from([("nested".to_string(), value)]);
            assert!(validate_properties(&props).is_err());
        }
        assert!(validate_properties(&BTreeMap::from([("confidence".into(), serde_json::json!(0.9))])).is_ok());
    }

    #[test]
    fn rejects_secret_in_properties() {
        let mut props = BTreeMap::new();
        props.insert("token".into(), serde_json::json!("sk-1234567890abcdefghijkl"));
        let d = Draft {
            title: "Bad Node".into(),
            desc: "Clean desc".into(),
            form: Form::Topic,
            parents: vec![],
            properties: props,
        };
        assert!(d.validate().is_err());
    }
}
