use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;

pub mod handbook;

pub const MAX_TITLE_BYTES: usize = 160;
pub const MAX_DESC_BYTES: usize = 4096;
pub const MAX_PARENTS: usize = 8;
/// Most edges one node may declare (the built-in forms use at most `MAX_PARENTS` of them).
pub const MAX_EDGES: usize = 32;
/// An edge label is 1 to this many characters.
pub const MAX_EDGE_LABEL_CHARS: usize = 10;
/// The label used when a stored node has parents but no edges and its form has no default.
pub const LEGACY_EDGE_LABEL: &str = "parent";
pub const MAX_PROPERTIES_BYTES: usize = 4096;
pub const MAX_QUERY_BYTES: usize = 512;

/// The form of a node: one of the four built-in forms, or a custom form defined in the form
/// registry (T062 P3). A custom form's nodes live only in custom pockets; the Memory Pocket holds
/// built-in forms only.
///
/// `Form` stays `Copy`: a custom name is interned once (at most `MAX_INTERNED_FORMS` distinct
/// names per process) and shared as a `&'static str`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Topic,
    /// Written as `fact`. The old name `knowledge` is still accepted when reading stored nodes
    /// and tool input (a store written before 0.19.0 keeps working); only `fact` is written.
    Fact,
    Claim,
    /// What to do in a situation, learned from what the person had to correct (0.58.0). It hangs
    /// under topics like a fact. A program from before reads it as a custom form.
    Lesson,
    Custom(CustomForm),
}

/// The name of a custom form, checked against the form-name rules and interned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CustomForm(&'static str);

/// Most distinct custom form names one process keeps (the registry itself holds at most 64).
pub const MAX_INTERNED_FORMS: usize = 256;

/// The names reserved for the built-in forms (`knowledge` is the old name of `fact`).
pub const RESERVED_FORM_NAMES: [&str; 5] = ["topic", "fact", "claim", "lesson", "knowledge"];

/// A form name: `[a-z][a-z0-9_-]{0,31}`.
pub fn is_form_name(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 32
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_' || *c == b'-')
}

impl CustomForm {
    /// A valid, non-reserved form name. The text of the error never quotes the name.
    pub fn new(name: &str) -> Result<CustomForm, ValidationError> {
        if !is_form_name(name) || RESERVED_FORM_NAMES.contains(&name) {
            return Err(ValidationError("form name is not valid".into()));
        }
        static NAMES: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());
        let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(found) = names.iter().find(|n| **n == name) {
            return Ok(CustomForm(found));
        }
        if names.len() >= MAX_INTERNED_FORMS {
            return Err(ValidationError("too many distinct form names".into()));
        }
        let leaked: &'static str = Box::leak(name.to_owned().into_boxed_str());
        names.push(leaked);
        Ok(CustomForm(leaked))
    }

    pub fn name(self) -> &'static str {
        self.0
    }
}

impl Form {
    /// The form with this name: a built-in (`knowledge` is `fact`) or a custom name. A name that
    /// is not a valid form name is refused.
    pub fn from_name(name: &str) -> Result<Form, ValidationError> {
        match name {
            "topic" => Ok(Form::Topic),
            "fact" | "knowledge" => Ok(Form::Fact),
            "claim" => Ok(Form::Claim),
            "lesson" => Ok(Form::Lesson),
            other => CustomForm::new(other).map(Form::Custom),
        }
    }

    /// True for `topic`, `fact`, `claim` and `lesson`.
    pub fn is_builtin(self) -> bool {
        !matches!(self, Form::Custom(_))
    }
}

impl Serialize for Form {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.name())
    }
}

impl<'de> Deserialize<'de> for Form {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let name = String::deserialize(d)?;
        Form::from_name(&name).map_err(|_| serde::de::Error::custom("unknown form"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NodeStatus {
    #[default]
    Active,
    Superseded,
    Retracted,
}

/// Which way an edge points, relative to the node that declares it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EdgeDir {
    /// From the declaring node to the target.
    #[default]
    Out,
    /// From the target to the declaring node.
    In,
    /// Both ways (two arrows with the same label).
    Both,
}

impl EdgeDir {
    fn is_out(&self) -> bool {
        matches!(self, EdgeDir::Out)
    }
}

/// An edge as stored: an arrow between the declaring node and `to`, with a label of 1 to 10
/// characters. Stored once, on the node that declares it; `dir` is omitted when it is `out`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edge {
    pub to: u64,
    pub label: String,
    #[serde(default, skip_serializing_if = "EdgeDir::is_out")]
    pub dir: EdgeDir,
}

/// An edge as a caller gives it: the label may be left out (the form's default fills in) and
/// `dir` defaults to `out`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EdgeSpec {
    pub to: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "EdgeDir::is_out")]
    pub dir: EdgeDir,
}

impl EdgeSpec {
    /// An out-edge to `to` with the form's default label.
    pub fn to(to: u64) -> Self {
        EdgeSpec {
            to,
            label: None,
            dir: EdgeDir::Out,
        }
    }
}

impl From<&Edge> for EdgeSpec {
    fn from(e: &Edge) -> Self {
        EdgeSpec {
            to: e.to,
            label: Some(e.label.clone()),
            dir: e.dir,
        }
    }
}

/// Out-edges with the form's default label to each id (what `parents: [ids]` means).
pub fn edges_to(ids: &[u64]) -> Vec<EdgeSpec> {
    ids.iter().map(|&id| EdgeSpec::to(id)).collect()
}

impl Form {
    /// The name a node of this form is stored and listed under.
    pub fn name(self) -> &'static str {
        match self {
            Form::Topic => "topic",
            Form::Fact => "fact",
            Form::Claim => "claim",
            Form::Lesson => "lesson",
            Form::Custom(c) => c.name(),
        }
    }

    /// The label an edge gets when the caller gives none: `about` (a fact points at its topic)
    /// and `cites` (a claim points at the fact it rests on). A topic declares no edges.
    pub fn default_edge_label(self) -> Option<&'static str> {
        match self {
            Form::Topic | Form::Custom(_) => None,
            Form::Fact | Form::Lesson => Some("about"),
            Form::Claim => Some("cites"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    pub title: String,
    pub desc: String,
    /// The node's form: `topic`, `fact`, `claim` or `lesson`.
    pub form: Form,
    /// The edges the node declares. A topic declares none; a fact 1 to 8 to topics; a claim 1 to
    /// 8 to facts.
    pub edges: Vec<EdgeSpec>,
    pub properties: BTreeMap<String, Value>,
}

/// What a tool call gives for a new node. `parents: [ids]` is accepted as the short form of
/// `edges` (out-edges with the form's default label); giving both is refused.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DraftWire {
    title: String,
    #[serde(alias = "body")]
    desc: String,
    /// The old field name `kind` is still accepted in tool input; only `form` is advertised.
    #[serde(alias = "kind")]
    form: Form,
    #[serde(default)]
    parents: Option<Vec<u64>>,
    #[serde(default)]
    edges: Option<Vec<EdgeSpec>>,
    #[serde(default)]
    properties: BTreeMap<String, Value>,
}

fn edges_from_input(
    parents: Option<Vec<u64>>,
    edges: Option<Vec<EdgeSpec>>,
) -> Result<Option<Vec<EdgeSpec>>, String> {
    match (parents, edges) {
        (Some(_), Some(_)) => Err("give edges or parents, not both".into()),
        (Some(p), None) => Ok(Some(edges_to(&p))),
        (None, Some(e)) => Ok(Some(e)),
        (None, None) => Ok(None),
    }
}

impl<'de> Deserialize<'de> for Draft {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let w = DraftWire::deserialize(d)?;
        let edges = edges_from_input(w.parents, w.edges)
            .map_err(serde::de::Error::custom)?
            .unwrap_or_default();
        Ok(Draft {
            title: w.title,
            desc: w.desc,
            form: w.form,
            edges,
            properties: w.properties,
        })
    }
}

impl Serialize for Draft {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut st = s.serialize_struct("Draft", 5)?;
        st.serialize_field("title", &self.title)?;
        st.serialize_field("desc", &self.desc)?;
        st.serialize_field("form", &self.form)?;
        st.serialize_field("edges", &self.edges)?;
        st.serialize_field("properties", &self.properties)?;
        st.end()
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct NodePatch {
    pub title: Option<String>,
    pub desc: Option<String>,
    /// Replaces the node's edges when present.
    pub edges: Option<Vec<EdgeSpec>>,
    /// Merges keys into existing properties; null values remove the key.
    pub properties: Option<BTreeMap<String, Value>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NodePatchWire {
    title: Option<String>,
    #[serde(alias = "body")]
    desc: Option<String>,
    #[serde(default)]
    parents: Option<Vec<u64>>,
    #[serde(default)]
    edges: Option<Vec<EdgeSpec>>,
    properties: Option<BTreeMap<String, Value>>,
}

impl<'de> Deserialize<'de> for NodePatch {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let w = NodePatchWire::deserialize(d)?;
        let edges = edges_from_input(w.parents, w.edges).map_err(serde::de::Error::custom)?;
        Ok(NodePatch {
            title: w.title,
            desc: w.desc,
            edges,
            properties: w.properties,
        })
    }
}

impl Serialize for NodePatch {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut st = s.serialize_struct("NodePatch", 4)?;
        st.serialize_field("title", &self.title)?;
        st.serialize_field("desc", &self.desc)?;
        st.serialize_field("edges", &self.edges)?;
        st.serialize_field("properties", &self.properties)?;
        st.end()
    }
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
    /// The edges this node declares. A record written before 0.25.0 has only `parents`; those
    /// load as out-edges with the form's default label (see `NodeWire`).
    #[serde(default)]
    pub edges: Vec<Edge>,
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
    edges: Option<Vec<Edge>>,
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
            (Some(f), Some(k)) if f != k => {
                return Err("a node has both form and kind and they disagree".into())
            }
            (Some(f), _) | (None, Some(f)) => f,
            (None, None) => return Err("missing field `form`".into()),
        };
        // `edges` wins when present. A record from before 0.25.0 has only `parents`: each becomes
        // an out-edge with the form's default label (nothing is written back until the node is
        // next written).
        let edges = match w.edges {
            Some(edges) => edges,
            None => w
                .parents
                .iter()
                .map(|&to| Edge {
                    to,
                    label: form
                        .default_edge_label()
                        .unwrap_or(LEGACY_EDGE_LABEL)
                        .to_string(),
                    dir: EdgeDir::Out,
                })
                .collect(),
        };
        Ok(Node {
            id: w.id,
            title: w.title,
            desc: w.desc,
            form,
            status: w.status,
            edges,
            properties: w.properties,
            supersedes: w.supersedes,
            created_at_ms: w.created_at_ms,
            updated_at_ms: w.updated_at_ms,
            pocket: w.pocket,
            form_version: w.form_version,
        })
    }
}

impl Node {
    /// The ids this node points at (out-edges), in order, without repeats: the old `parents`
    /// list, which the store still writes for programs from before 0.25.0.
    pub fn parent_ids(&self) -> Vec<u64> {
        let mut out = Vec::with_capacity(self.edges.len());
        for e in &self.edges {
            if matches!(e.dir, EdgeDir::Out) && !out.contains(&e.to) {
                out.push(e.to);
            }
        }
        out
    }

    /// True when this node declares an edge to `id` (any direction).
    pub fn has_edge_to(&self, id: u64) -> bool {
        self.edges.iter().any(|e| e.to == id)
    }

    /// Drops every edge to `id`; true when something was removed.
    pub fn remove_edges_to(&mut self, id: u64) -> bool {
        let before = self.edges.len();
        self.edges.retain(|e| e.to != id);
        self.edges.len() != before
    }

    /// Re-points the edges to `from` at `dest`, keeping the first one's label and direction. The
    /// old edges are removed and the new one goes last, unless the node already has an edge to
    /// `dest` (then it only loses the old ones). This is what moving a fact to another topic
    /// always did to its parent list.
    pub fn retarget_edges(&mut self, from: u64, dest: u64) {
        let Some(first) = self.edges.iter().find(|e| e.to == from).cloned() else {
            return;
        };
        self.edges.retain(|e| e.to != from);
        if !self.has_edge_to(dest) {
            self.edges.push(Edge { to: dest, ..first });
        }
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

pub fn validate_title(title: &str) -> Result<String, ValidationError> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return Err(ValidationError("title must not be empty".into()));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(ValidationError("title must be single-line".into()));
    }
    if trimmed.len() > MAX_TITLE_BYTES {
        return Err(ValidationError(format!(
            "title exceeds {MAX_TITLE_BYTES} UTF-8 bytes"
        )));
    }
    Ok(trimmed.to_string())
}

pub fn validate_desc(desc: &str) -> Result<String, ValidationError> {
    let trimmed = desc.trim();
    if trimmed.is_empty() {
        return Err(ValidationError("desc must not be empty".into()));
    }
    if trimmed.len() > MAX_DESC_BYTES {
        return Err(ValidationError(format!(
            "desc exceeds {MAX_DESC_BYTES} UTF-8 bytes"
        )));
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(ValidationError("desc contains control characters".into()));
    }
    Ok(trimmed.to_string())
}

/// The `details` of a lesson have room of their own and do not count here.
pub fn validate_properties(
    form: Form,
    props: &BTreeMap<String, Value>,
) -> Result<(), ValidationError> {
    let counted: BTreeMap<&String, &Value> = props
        .iter()
        .filter(|(k, _)| form != Form::Lesson || *k != DETAILS)
        .collect();
    let serialized = serde_json::to_string(&counted)
        .map_err(|e| ValidationError(format!("invalid properties JSON: {e}")))?;
    if serialized.len() > MAX_PROPERTIES_BYTES {
        return Err(ValidationError(format!(
            "properties JSON exceeds {MAX_PROPERTIES_BYTES} bytes"
        )));
    }
    Ok(())
}

/// Most lessons a session starts with.
pub const MOST_AT_START: usize = 7;
/// A lesson is read at the start of every session it counts for, so its texts are short.
pub const MAX_LESSON_DESC_BYTES: usize = 500;
pub const MAX_LESSON_FIELD_BYTES: usize = 240;
/// The property with the second layer of a lesson: steps, examples, what was tried, pitfalls. A chat is
/// given the rule and told that there is more; only a lesson of the Handbook brings its details along.
pub const DETAILS: &str = "details";
pub const MAX_LESSON_DETAILS_BYTES: usize = 4096;

/// Most trigger phrases of one lesson, and how long one may be.
pub const MAX_TRIGGERS: usize = 12;
pub const MAX_TRIGGER_BYTES: usize = 60;

/// What a lesson needs beyond the rules of every node: `when` and `aim`, `unless` and `triggers` if it
/// has them, and `start` as a yes or no. Other forms pass.
pub fn validate_lesson(
    form: Form,
    desc: &str,
    props: &BTreeMap<String, Value>,
) -> Result<(), ValidationError> {
    if form != Form::Lesson {
        return Ok(());
    }
    if desc.len() > MAX_LESSON_DESC_BYTES {
        return Err(ValidationError(format!(
            "lesson desc exceeds {MAX_LESSON_DESC_BYTES} bytes"
        )));
    }
    for (name, must) in [("when", true), ("aim", true), ("unless", false)] {
        let fits = |v: &Value| {
            v.as_str().is_some_and(|t| {
                !t.trim().is_empty()
                    && t.len() <= MAX_LESSON_FIELD_BYTES
                    && !t.chars().any(char::is_control)
            })
        };
        match props.get(name) {
            Some(v) if fits(v) => {}
            None if !must => {}
            _ => {
                return Err(ValidationError(format!(
                    "lesson property {name} must be one line of 1 to {MAX_LESSON_FIELD_BYTES} bytes"
                )))
            }
        }
    }
    let is_text = |v: &Value| {
        v.as_str().is_some_and(|t| {
            !t.trim().is_empty()
                && t.len() <= MAX_LESSON_DETAILS_BYTES
                && !t
                    .chars()
                    .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        })
    };
    if props.get(DETAILS).is_some_and(|v| !is_text(v)) {
        return Err(ValidationError(format!(
            "lesson property details must be text of 1 to {MAX_LESSON_DETAILS_BYTES} bytes"
        )));
    }
    if props.get("start").is_some_and(|v| !v.is_boolean()) {
        return Err(ValidationError(
            "lesson property start must be true or false".into(),
        ));
    }
    let phrases = |v: &Value| {
        v.as_array().is_some_and(|all| {
            all.len() <= MAX_TRIGGERS
                && all.iter().all(|t| {
                    t.as_str().is_some_and(|t| {
                        plain_words(t).chars().count() >= 4
                            && t.len() <= MAX_TRIGGER_BYTES
                            && !t.chars().any(char::is_control)
                    })
                })
        })
    };
    if props.get("triggers").is_some_and(|v| !phrases(v)) {
        return Err(ValidationError(format!(
            "lesson property triggers must be a list of up to {MAX_TRIGGERS} phrases of 4 characters to {MAX_TRIGGER_BYTES} bytes"
        )));
    }
    let names = |v: &Value| {
        v.as_array().is_some_and(|all| {
            all.iter()
                .all(|p| p.as_str().is_some_and(|p| !p.trim().is_empty()))
        })
    };
    if props.get("projects").is_some_and(|v| !names(v)) {
        return Err(ValidationError(
            "lesson property projects must be a list of project names".into(),
        ));
    }
    Ok(())
}

/// The projects a lesson is limited to; none means that it counts everywhere.
pub fn lesson_projects(node: &Node) -> Vec<&str> {
    node.properties
        .get("projects")
        .and_then(Value::as_array)
        .map(|all| all.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

/// A text as its words in lower case with one space between them, so that spelling, punctuation and line
/// breaks do not keep a phrase from being found.
pub fn plain_words(text: &str) -> String {
    let straight = text.replace(['’', '‘'], "'").to_lowercase();
    straight
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The phrases by which a lesson is recognised in what the person writes. The curator chooses them.
pub fn triggers(node: &Node) -> Vec<&str> {
    if node.form != Form::Lesson {
        return Vec::new();
    }
    node.properties
        .get("triggers")
        .and_then(Value::as_array)
        .map(|all| all.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

/// The second layer of a lesson, when it has one.
pub fn details(node: &Node) -> Option<&str> {
    let text = node
        .properties
        .get(DETAILS)
        .filter(|_| node.form == Form::Lesson)?;
    text.as_str().map(str::trim).filter(|t| !t.is_empty())
}

/// How many letters of the text's words the lesson's triggers cover, 0 when none is in it: two
/// phrases or a longer one say more than a short one. `said` is the text as `plain_words` gives it.
pub fn triggered(node: &Node, said: &str) -> usize {
    let said = format!(" {said} ");
    triggers(node)
        .iter()
        .map(|t| plain_words(t))
        .filter(|t| !t.is_empty() && said.contains(&format!(" {t} ")))
        .map(|t| t.chars().count())
        .sum()
}

/// What a lesson is found by besides its title and `desc`; empty for other forms.
pub fn lesson_hints(node: &Node) -> String {
    let mut parts = triggers(node);
    if node.form == Form::Lesson {
        parts.extend(node.properties.get("when").and_then(Value::as_str));
    }
    parts.join(". ")
}

/// Two lessons whose meanings are at least this close may be one. Measured with EmbeddingGemma on
/// `scripts/battle-curator/lesson_groups.json` (example `lesson_probe`): of 18 pairs that say the same
/// 9 are this close, of 307 others none. Facts need 0.88: lessons are short and reworded more freely.
pub const LESSONS_ALIKE: f32 = 0.79;
/// A new lesson this close to another is questioned once. Lower, for the answer costs little: 13 of the
/// 18 pairs, and 22 of the 307 others.
pub const LESSON_NEAR: f32 = 0.74;

/// Whether two lessons are limited to the same projects, however they are spelt.
pub fn same_projects(a: &Node, b: &Node) -> bool {
    let (a, b) = (lesson_projects(a), lesson_projects(b));
    let within = |x: &[&str], y: &[&str]| x.iter().all(|p| y.iter().any(|q| same_project(p, q)));
    within(&a, &b) && within(&b, &a)
}

/// Two spellings of a project's name are one project: `parcel-relay`, "Parcel Relay".
pub fn same_project(a: &str, b: &str) -> bool {
    let key = |text: &str| -> String {
        text.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect()
    };
    key(a) == key(b)
}

/// Whether a session in `project` starts with this lesson.
pub fn starts_with_lesson(node: &Node, project: Option<&str>) -> bool {
    node.form == Form::Lesson
        && node.status == NodeStatus::Active
        && node.properties.get("start") == Some(&Value::Bool(true))
        && lesson_counts_in(node, project)
}

/// Whether a lesson counts in `project`.
pub fn lesson_counts_in(node: &Node, project: Option<&str>) -> bool {
    let named = lesson_projects(node);
    named.is_empty() || project.is_some_and(|p| named.iter().any(|n| same_project(n, p)))
}

/// The label rules: 1 to 10 characters (at most 40 bytes), after trimming; no control characters
/// or line breaks; no credential. Labels are compared exactly (case-sensitive).
pub fn validate_edge_label(label: &str) -> Result<String, ValidationError> {
    let trimmed = label.trim();
    let chars = trimmed.chars().count();
    if chars == 0 || chars > MAX_EDGE_LABEL_CHARS || trimmed.len() > MAX_EDGE_LABEL_CHARS * 4 {
        return Err(ValidationError(format!(
            "edge label must be 1 to {MAX_EDGE_LABEL_CHARS} characters"
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(ValidationError(
            "edge label must not contain control characters".into(),
        ));
    }
    Ok(trimmed.to_string())
}

/// The form-independent part of edge validation: labels, the cap, no repeated (to, label,
/// direction), and an `out` edge plus an `in` edge with the same target and label becoming one
/// `both` edge. Order is kept (a merged edge sits where the first of the pair was).
pub fn canonicalize_edges(edges: Vec<Edge>) -> Result<Vec<Edge>, ValidationError> {
    if edges.len() > MAX_EDGES {
        return Err(ValidationError("too many edges".into()));
    }
    let mut out: Vec<Edge> = Vec::with_capacity(edges.len());
    for mut e in edges {
        e.label = validate_edge_label(&e.label)?;
        if let Some(pos) = out.iter().position(|x| x.to == e.to && x.label == e.label) {
            let x = &mut out[pos];
            if x.dir == e.dir || x.dir == EdgeDir::Both || e.dir == EdgeDir::Both {
                return Err(ValidationError("duplicate edge".into()));
            }
            x.dir = EdgeDir::Both;
            continue;
        }
        out.push(e);
    }
    Ok(out)
}

/// Turns the edges a caller gave into the node's stored edges and checks the shape rules of the
/// built-in forms: a topic declares none; a fact or claim declares 1 to 8 edges, every one
/// pointing out of the node, at most one per target; labels are free (the form's default fills in
/// when none is given). Whether each target exists and has the right form is the store's check.
pub fn normalize_edges(form: Form, specs: &[EdgeSpec]) -> Result<Vec<Edge>, ValidationError> {
    if specs.len() > MAX_EDGES {
        return Err(ValidationError("too many edges".into()));
    }
    if let Form::Custom(_) = form {
        // A custom form's edges are checked against its definition (memb-forms), never here.
        return Err(ValidationError(
            "a custom form is checked against its definition".into(),
        ));
    }
    let Some(default_label) = form.default_edge_label() else {
        if specs.is_empty() {
            return Ok(Vec::new());
        }
        return Err(ValidationError("topic nodes must not have edges".into()));
    };
    if specs.is_empty() || specs.len() > MAX_PARENTS {
        return Err(ValidationError(format!(
            "{form:?} nodes require 1..={MAX_PARENTS} edges"
        )));
    }
    let mut edges: Vec<Edge> = Vec::with_capacity(specs.len());
    for spec in specs {
        if spec.dir != EdgeDir::Out {
            return Err(ValidationError(
                "edges of a fact, claim or lesson must point out of it".into(),
            ));
        }
        if edges.iter().any(|e| e.to == spec.to) {
            return Err(ValidationError("duplicate edge target".into()));
        }
        let label = match &spec.label {
            Some(l) => validate_edge_label(l)?,
            None => default_label.to_string(),
        };
        edges.push(Edge {
            to: spec.to,
            label,
            dir: EdgeDir::Out,
        });
    }
    canonicalize_edges(edges)
}

/// A draft whose text, edges and properties passed validation.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidDraft {
    pub title: String,
    pub desc: String,
    pub form: Form,
    pub edges: Vec<Edge>,
    pub properties: BTreeMap<String, Value>,
}

impl Draft {
    pub fn validate(self) -> Result<ValidDraft, ValidationError> {
        let title = validate_title(&self.title)?;
        let desc = validate_desc(&self.desc)?;
        let edges = normalize_edges(self.form, &self.edges)?;
        validate_properties(self.form, &self.properties)?;
        validate_lesson(self.form, &desc, &self.properties)?;
        Ok(ValidDraft {
            title,
            desc,
            form: self.form,
            edges,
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
        return Err(ValidationError(format!(
            "query exceeds {MAX_QUERY_BYTES} bytes"
        )));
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
    RE.get_or_init(|| {
        Regex::new(r"(?im)^\s*(?:[-*]\s*\[[ xX]\]|TODO\b|FIXME\b)").expect("valid todo regex")
    })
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
    let flagged = lines
        .iter()
        .filter(|l| dump_line_regex().is_match(l))
        .count();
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
        out.push(
            "mentions a temporary path, which will not exist later; save the lasting fact instead"
                .into(),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_is_written_as_fact_and_the_old_names_are_still_read() {
        assert_eq!(serde_json::to_string(&Form::Fact).unwrap(), "\"fact\"");
        assert_eq!(
            serde_json::from_str::<Form>("\"fact\"").unwrap(),
            Form::Fact
        );
        assert_eq!(
            serde_json::from_str::<Form>("\"knowledge\"").unwrap(),
            Form::Fact
        );
        // A name that is not a form name is refused; a valid unknown name is a custom form (T062 P3).
        assert!(serde_json::from_str::<Form>("\"Fakt\"").is_err());
        assert!(matches!(
            serde_json::from_str::<Form>("\"fakt\"").unwrap(),
            Form::Custom(_)
        ));
        // A stored node written before 0.19.0 (field `kind`, value `knowledge`) reads back and is
        // rewritten as `form: fact`, in the memory pocket at form version 1.
        let old = r#"{"id":2,"title":"t","desc":"d","kind":"knowledge","status":"active","parents":[1],"properties":{},"supersedes":null,"created_at_ms":1,"updated_at_ms":1}"#;
        let node: Node = serde_json::from_str(old).unwrap();
        assert_eq!(node.form, Form::Fact);
        let written = serde_json::to_string(&node).unwrap();
        assert!(
            written.contains("\"form\":\"fact\"") && !written.contains("\"kind\""),
            "{written}"
        );
        assert!(
            written.contains("\"pocket\":\"memory\"") && written.contains("\"form_version\":1"),
            "{written}"
        );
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
        assert!(serde_json::from_str::<Draft>(
            r#"{"title":"t","desc":"d","form":"topic","kind":"topic"}"#
        )
        .is_err());
        assert!(!serde_json::to_string(&d1).unwrap().contains("kind"));
    }

    #[test]
    fn normal_nodes_get_no_hygiene_warning() {
        assert!(hygiene_warnings(
            "Water the orchard on Mondays; the Friday schedule was dropped after the pump change."
        )
        .is_empty());
        let paragraphs = "The decision is to keep one redb store. ".repeat(20);
        assert!(paragraphs.len() < WARN_DESC_BYTES);
        assert!(hygiene_warnings(&paragraphs).is_empty());
        assert!(
            hygiene_warnings("Use `cargo test --workspace`.\n\n```\ncargo test\n```").is_empty()
        );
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
        assert!(hygiene_warnings(&log)
            .iter()
            .any(|w| w.starts_with("looks like a raw dump")));
        let trace = "Traceback (most recent call last):\n  File \"a.py\", line 1, in x\n  File \"b.py\", line 2, in y\n  File \"c.py\", line 3, in z\n  File \"d.py\", line 4, in w\n  File \"e.py\", line 5, in v\n  File \"f.py\", line 6, in u\nValueError: bad";
        assert!(hygiene_warnings(trace)
            .iter()
            .any(|w| w.starts_with("looks like a raw dump")));
        let table = "| a | b | c |\n|---|---|---|\n| 1 | 2 | 3 |\n| 4 | 5 | 6 |\n| 7 | 8 | 9 |\n| 1 | 2 | 3 |";
        assert!(hygiene_warnings(table)
            .iter()
            .any(|w| w.starts_with("looks like a raw dump")));
    }

    #[test]
    fn progress_lists_and_temp_paths_warn() {
        let todo = "- [x] first\n- [ ] second\n- [ ] third\n";
        assert!(hygiene_warnings(todo)
            .iter()
            .any(|w| w.contains("task progress")));
        assert!(hygiene_warnings(
            r"The build output is in C:\Users\x\AppData\Local\Temp\build.log"
        )
        .iter()
        .any(|w| w.contains("temporary path")));
        assert!(
            hygiene_warnings("Scratch files live in /tmp/build and are gone after reboot")
                .iter()
                .any(|w| w.contains("temporary path"))
        );
    }

    #[test]
    fn validates_draft_with_desc_and_properties() {
        let mut props = BTreeMap::new();
        props.insert("confidence".into(), serde_json::json!(0.92));
        let d = Draft {
            title: "Unified Graph".into(),
            desc: "Single redb store without project scoping.".into(),
            form: Form::Topic,
            edges: vec![],
            properties: props,
        };
        assert!(d.validate().is_ok());
    }
}

#[cfg(test)]
mod edge_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_details_of_a_lesson_have_room_of_their_own() {
        let check = |form: Form, details: Value, other: usize| {
            let props = BTreeMap::from([
                ("when".to_string(), json!("w")),
                ("aim".to_string(), json!("a")),
                ("details".to_string(), details),
                ("source".to_string(), json!("s".repeat(other))),
            ]);
            validate_properties(form, &props).and_then(|()| validate_lesson(form, "d", &props))
        };
        let full = json!("x".repeat(MAX_LESSON_DETAILS_BYTES));
        assert!(check(Form::Lesson, full.clone(), 4000).is_ok());
        assert!(check(Form::Lesson, json!("1. Do\n2. Look"), 0).is_ok());
        assert!(check(Form::Lesson, full.clone(), MAX_PROPERTIES_BYTES).is_err());
        assert!(check(Form::Fact, full, 4000).is_err(), "only a lesson");
        for bad in [
            json!("x".repeat(MAX_LESSON_DETAILS_BYTES + 1)),
            json!(" "),
            json!(["a"]),
        ] {
            assert!(check(Form::Lesson, bad, 0).is_err());
        }
    }

    #[test]
    fn triggers_are_a_short_list_of_short_phrases() {
        let check = |t: Value| {
            let props = BTreeMap::from([
                ("when".to_string(), json!("w")),
                ("aim".to_string(), json!("a")),
                ("triggers".to_string(), t),
            ]);
            validate_lesson(Form::Lesson, "d", &props).is_ok()
        };
        assert!(check(json!(["why not you", "cek dulu"])));
        assert!(check(json!([])));
        assert!(!check(json!("why not you")), "a list, not a text");
        assert!(!check(json!(["no!"])), "3 characters are too few");
        assert!(!check(json!(["x".repeat(61)])), "61 bytes are too many");
        assert!(!check(json!(["why\nnot you"])), "control character");
        assert!(!check(json!(vec!["four words here"; 13])), "13 phrases");
        assert!(!check(json!([7])), "a number is no phrase");
    }

    #[test]
    fn a_phrase_is_found_as_whole_words() {
        let mut n: Node = serde_json::from_value(json!({"id": 1, "form": "lesson", "title": "t",
            "desc": "d", "properties": {"triggers": ["why not you"]}}))
        .unwrap();
        assert!(triggered(&n, &plain_words("Why NOT you?")) > 0);
        assert!(triggered(&n, &plain_words("Why\nnot   you")) > 0);
        assert_eq!(triggered(&n, &plain_words("why not your turn")), 0);
        n.form = Form::Fact;
        assert_eq!(
            triggered(&n, &plain_words("why not you")),
            0,
            "facts have none"
        );
    }

    fn out(to: u64, label: &str) -> Edge {
        Edge {
            to,
            label: label.into(),
            dir: EdgeDir::Out,
        }
    }

    #[test]
    fn a_label_is_one_to_ten_characters_after_trimming() {
        assert!(validate_edge_label("").is_err(), "0 characters");
        assert!(
            validate_edge_label("   ").is_err(),
            "only spaces is 0 characters"
        );
        assert_eq!(validate_edge_label("a").unwrap(), "a", "1 character");
        assert_eq!(
            validate_edge_label("0123456789").unwrap(),
            "0123456789",
            "10 characters"
        );
        assert!(validate_edge_label("01234567890").is_err(), "11 characters");
        assert_eq!(
            validate_edge_label("  about ").unwrap(),
            "about",
            "surrounding spaces are trimmed"
        );
        // The limit counts characters, not bytes: ten two-byte characters fit, eleven do not.
        assert!(validate_edge_label(&"\u{e9}".repeat(10)).is_ok());
        assert!(validate_edge_label(&"\u{e9}".repeat(11)).is_err());
        assert!(validate_edge_label("a\nb").is_err(), "a line break");
        assert!(validate_edge_label("a\tb").is_err(), "a control character");
    }

    #[test]
    fn a_label_is_compared_exactly() {
        let edges = canonicalize_edges(vec![out(1, "About"), out(1, "about")]).unwrap();
        assert_eq!(
            edges.len(),
            2,
            "case matters: two different labels on one pair are two edges"
        );
    }

    #[test]
    fn canonicalize_refuses_a_repeated_edge_and_merges_out_with_in_into_both() {
        assert_eq!(
            canonicalize_edges(vec![out(1, "x"), out(1, "x")])
                .unwrap_err()
                .0,
            "duplicate edge"
        );
        let merged = canonicalize_edges(vec![
            out(1, "x"),
            out(2, "y"),
            Edge {
                to: 1,
                label: "x".into(),
                dir: EdgeDir::In,
            },
        ])
        .unwrap();
        assert_eq!(merged.len(), 2);
        assert_eq!(
            merged[0],
            Edge {
                to: 1,
                label: "x".into(),
                dir: EdgeDir::Both
            },
            "the merged edge keeps the first one's place"
        );
        assert_eq!(merged[1], out(2, "y"));
        let both = Edge {
            to: 1,
            label: "x".into(),
            dir: EdgeDir::Both,
        };
        assert_eq!(
            canonicalize_edges(vec![both.clone(), out(1, "x")])
                .unwrap_err()
                .0,
            "duplicate edge",
            "out is already covered by both"
        );
        assert!(canonicalize_edges(vec![out(1, "x"), both]).is_err());
        // The same target with a different label or direction stays separate.
        let two = canonicalize_edges(vec![
            out(1, "x"),
            Edge {
                to: 1,
                label: "y".into(),
                dir: EdgeDir::In,
            },
        ])
        .unwrap();
        assert_eq!(two.len(), 2);
    }

    #[test]
    fn a_node_may_declare_at_most_32_edges() {
        let ok: Vec<Edge> = (1..=32).map(|i| out(i, "x")).collect();
        assert_eq!(canonicalize_edges(ok).unwrap().len(), 32);
        let too_many: Vec<Edge> = (1..=33).map(|i| out(i, "x")).collect();
        assert_eq!(
            canonicalize_edges(too_many).unwrap_err().0,
            "too many edges"
        );
        let specs: Vec<EdgeSpec> = (1..=33).map(EdgeSpec::to).collect();
        assert_eq!(
            normalize_edges(Form::Fact, &specs).unwrap_err().0,
            "too many edges"
        );
    }

    #[test]
    fn the_built_in_forms_have_their_shape_rules() {
        assert!(normalize_edges(Form::Topic, &[]).unwrap().is_empty());
        assert_eq!(
            normalize_edges(Form::Topic, &edges_to(&[1])).unwrap_err().0,
            "topic nodes must not have edges"
        );
        assert_eq!(
            normalize_edges(Form::Fact, &[]).unwrap_err().0,
            "Fact nodes require 1..=8 edges"
        );
        assert_eq!(
            normalize_edges(Form::Claim, &[]).unwrap_err().0,
            "Claim nodes require 1..=8 edges"
        );
        let nine: Vec<EdgeSpec> = (1..=9).map(EdgeSpec::to).collect();
        assert_eq!(
            normalize_edges(Form::Fact, &nine).unwrap_err().0,
            "Fact nodes require 1..=8 edges"
        );
        let eight: Vec<EdgeSpec> = (1..=8).map(EdgeSpec::to).collect();
        assert_eq!(normalize_edges(Form::Fact, &eight).unwrap().len(), 8);
        assert_eq!(
            normalize_edges(Form::Fact, &edges_to(&[1, 1]))
                .unwrap_err()
                .0,
            "duplicate edge target"
        );
        let two_labels = [
            EdgeSpec {
                to: 1,
                label: Some("a".into()),
                dir: EdgeDir::Out,
            },
            EdgeSpec {
                to: 1,
                label: Some("b".into()),
                dir: EdgeDir::Out,
            },
        ];
        assert_eq!(
            normalize_edges(Form::Claim, &two_labels).unwrap_err().0,
            "duplicate edge target",
            "a built-in slot has one edge per target"
        );
    }

    #[test]
    fn built_in_edges_point_out_and_fill_in_the_default_label() {
        let fact = normalize_edges(Form::Fact, &edges_to(&[3])).unwrap();
        assert_eq!(fact, vec![out(3, "about")]);
        let claim = normalize_edges(Form::Claim, &edges_to(&[4])).unwrap();
        assert_eq!(claim, vec![out(4, "cites")]);
        let custom = normalize_edges(
            Form::Claim,
            &[EdgeSpec {
                to: 4,
                label: Some(" refutes ".into()),
                dir: EdgeDir::Out,
            }],
        )
        .unwrap();
        assert_eq!(
            custom,
            vec![out(4, "refutes")],
            "any label is accepted, trimmed"
        );
        for dir in [EdgeDir::In, EdgeDir::Both] {
            let spec = EdgeSpec {
                to: 4,
                label: None,
                dir,
            };
            assert_eq!(
                normalize_edges(Form::Fact, &[spec]).unwrap_err().0,
                "edges of a fact, claim or lesson must point out of it"
            );
        }
        assert_eq!(
            normalize_edges(
                Form::Fact,
                &[EdgeSpec {
                    to: 4,
                    label: Some("way too long label".into()),
                    dir: EdgeDir::Out
                }]
            )
            .unwrap_err()
            .0,
            "edge label must be 1 to 10 characters"
        );
    }

    #[test]
    fn an_edge_serializes_without_dir_when_it_points_out() {
        assert_eq!(
            serde_json::to_string(&out(3, "about")).unwrap(),
            r#"{"to":3,"label":"about"}"#
        );
        let both = Edge {
            to: 3,
            label: "x".into(),
            dir: EdgeDir::Both,
        };
        assert_eq!(
            serde_json::to_string(&both).unwrap(),
            r#"{"to":3,"label":"x","dir":"both"}"#
        );
        let back: Edge = serde_json::from_str(r#"{"to":3,"label":"x","dir":"in"}"#).unwrap();
        assert_eq!(back.dir, EdgeDir::In);
        assert!(serde_json::from_str::<Edge>(r#"{"to":3,"label":"x","dir":"sideways"}"#).is_err());
        assert!(
            serde_json::from_str::<Edge>(r#"{"to":3,"label":"x","lable":"y"}"#).is_err(),
            "unknown keys are refused"
        );
    }

    #[test]
    fn input_parents_is_the_short_form_of_edges() {
        let d: Draft =
            serde_json::from_str(r#"{"title":"t","desc":"d","form":"fact","parents":[1,2]}"#)
                .unwrap();
        assert_eq!(d.edges, edges_to(&[1, 2]));
        let d: Draft = serde_json::from_str(
            r#"{"title":"t","desc":"d","form":"fact","edges":[{"to":1,"label":"about"},{"to":2}]}"#,
        )
        .unwrap();
        assert_eq!(d.edges[0].label.as_deref(), Some("about"));
        assert_eq!(d.edges[1], EdgeSpec::to(2));
        let d: Draft = serde_json::from_str(r#"{"title":"t","desc":"d","form":"topic"}"#).unwrap();
        assert!(d.edges.is_empty());
        assert!(
            serde_json::from_str::<Draft>(
                r#"{"title":"t","desc":"d","form":"fact","parents":[1],"edges":[{"to":1}]}"#
            )
            .is_err(),
            "both at once"
        );
        assert!(
            serde_json::from_str::<Draft>(
                r#"{"title":"t","desc":"d","form":"fact","edges":[{"label":"x"}]}"#
            )
            .is_err(),
            "an edge needs a target"
        );
        let p: NodePatch = serde_json::from_str(r#"{"parents":[7]}"#).unwrap();
        assert_eq!(p.edges, Some(edges_to(&[7])));
        let p: NodePatch = serde_json::from_str(r#"{"title":"x"}"#).unwrap();
        assert_eq!(p.edges, None);
        assert!(serde_json::from_str::<NodePatch>(r#"{"parents":[7],"edges":[]}"#).is_err());
    }

    #[test]
    fn a_stored_record_with_only_parents_loads_with_default_labelled_edges() {
        let fact: Node = serde_json::from_str(
            r#"{"id":2,"title":"t","desc":"d","form":"fact","kind":"fact","parents":[1,5]}"#,
        )
        .unwrap();
        assert_eq!(fact.edges, vec![out(1, "about"), out(5, "about")]);
        assert_eq!(fact.parent_ids(), vec![1, 5]);
        let claim: Node =
            serde_json::from_str(r#"{"id":3,"title":"t","desc":"d","kind":"claim","parents":[2]}"#)
                .unwrap();
        assert_eq!(claim.edges, vec![out(2, "cites")]);
        // A legacy topic that has parents (a migrated v1 project) still loads; its label is the neutral one.
        let odd: Node =
            serde_json::from_str(r#"{"id":4,"title":"t","desc":"d","form":"topic","parents":[2]}"#)
                .unwrap();
        assert_eq!(odd.edges, vec![out(2, LEGACY_EDGE_LABEL)]);
    }

    #[test]
    fn edges_win_over_parents_when_a_record_has_both() {
        let n: Node = serde_json::from_str(r#"{"id":2,"title":"t","desc":"d","form":"fact","edges":[{"to":9,"label":"mine"}],"parents":[1]}"#).unwrap();
        assert_eq!(n.edges, vec![out(9, "mine")]);
        let none: Node = serde_json::from_str(
            r#"{"id":2,"title":"t","desc":"d","form":"topic","edges":[],"parents":[]}"#,
        )
        .unwrap();
        assert!(none.edges.is_empty());
    }

    #[test]
    fn parent_ids_are_the_out_edge_targets_in_order_without_repeats() {
        let mut n: Node = serde_json::from_str(
            r#"{"id":2,"title":"t","desc":"d","form":"fact","parents":[3,1]}"#,
        )
        .unwrap();
        n.edges.push(Edge {
            to: 7,
            label: "x".into(),
            dir: EdgeDir::In,
        });
        n.edges.push(out(3, "again"));
        assert_eq!(
            n.parent_ids(),
            vec![3, 1],
            "an in-edge is not a parent, a repeat is dropped"
        );
        assert!(n.has_edge_to(7), "any direction counts for has_edge_to");
    }

    #[test]
    fn retargeting_keeps_the_label_and_never_duplicates_a_target() {
        let mut n: Node = serde_json::from_str(r#"{"id":2,"title":"t","desc":"d","form":"fact","edges":[{"to":1,"label":"mine"},{"to":5,"label":"other"}]}"#).unwrap();
        n.retarget_edges(1, 9);
        assert_eq!(
            n.edges,
            vec![out(5, "other"), out(9, "mine")],
            "removed then appended, as a parent list always was"
        );
        n.retarget_edges(5, 9);
        assert_eq!(
            n.edges,
            vec![out(9, "mine")],
            "the node already pointed at 9"
        );
        n.retarget_edges(42, 1);
        assert_eq!(n.edges, vec![out(9, "mine")], "nothing pointed at 42");
        assert!(n.remove_edges_to(9));
        assert!(!n.remove_edges_to(9));
    }
}
