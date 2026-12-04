//! The form definition: one closed JSON shape (`deny_unknown_fields`) with a `schema` number,
//! stored as canonical JSON bytes (design section 4.1 and 4.2).

use crate::{
    builtin::is_reserved_form_name, FORM_SCHEMA, MAX_DEFINITION_BYTES, MAX_DESCRIPTION_BYTES,
    MAX_FIELDS, MAX_INSTRUCTION_BYTES, MAX_SLOTS, MAX_SLOT_EDGES,
};
use memb_core::{
    reject_secrets, validate_edge_label, EdgeDir, ValidationError, MAX_DESC_BYTES, MAX_TITLE_BYTES,
    WARN_DESC_BYTES,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Largest value of a `string` field (single line).
pub const MAX_STRING_FIELD_BYTES: usize = 1024;
/// Largest value of a `text` field (multi-line).
pub const MAX_TEXT_FIELD_BYTES: usize = 4096;
/// Most values an `enum` field may list, and the longest one.
pub const MAX_ENUM_VALUES: usize = 32;
pub const MAX_ENUM_VALUE_BYTES: usize = 48;
/// Most items a `list` field may allow.
pub const MAX_LIST_ITEMS: usize = 32;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormDef {
    pub schema: u32,
    pub name: String,
    #[serde(default)]
    pub instruction: String,
    #[serde(default)]
    pub title: TitleRule,
    #[serde(default)]
    pub desc: DescRule,
    #[serde(default)]
    pub fields: Vec<FieldDef>,
    #[serde(default)]
    pub extra_properties: Extra,
    #[serde(default)]
    pub edges: Vec<SlotDef>,
    #[serde(default)]
    pub hygiene: Hygiene,
    #[serde(default)]
    pub supersedable: bool,
    #[serde(default)]
    pub retract: RetractRule,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TitleRule {
    pub max_bytes: usize,
}

impl Default for TitleRule {
    fn default() -> Self {
        TitleRule {
            max_bytes: MAX_TITLE_BYTES,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DescMode {
    #[default]
    Required,
    Optional,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DescRule {
    #[serde(default)]
    pub mode: DescMode,
    #[serde(default = "default_desc_max")]
    pub max_bytes: usize,
}

fn default_desc_max() -> usize {
    MAX_DESC_BYTES
}

impl Default for DescRule {
    fn default() -> Self {
        DescRule {
            mode: DescMode::Required,
            max_bytes: MAX_DESC_BYTES,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldType {
    String,
    Text,
    Integer,
    Number,
    Boolean,
    Enum,
    List,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ListItem {
    String,
    Integer,
}

/// One typed field, stored inside the node's `properties` under its name. Which of the optional
/// attributes a field may carry depends on its type; [`FormDef::check`] refuses the rest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldDef {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: FieldType,
    #[serde(default)]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// `string` and `text` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<usize>,
    /// `integer` and `number` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    /// `enum` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<Vec<String>>,
    /// `list` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<ListItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_items: Option<usize>,
}

impl FieldDef {
    /// The byte limit that applies to a `string` or `text` value.
    pub fn byte_limit(&self) -> usize {
        let ceiling = if self.ty == FieldType::Text {
            MAX_TEXT_FIELD_BYTES
        } else {
            MAX_STRING_FIELD_BYTES
        };
        self.max_bytes.unwrap_or(ceiling)
    }

    pub fn item_limit(&self) -> usize {
        self.max_items.unwrap_or(MAX_LIST_ITEMS)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Extra {
    #[default]
    Allow,
    Deny,
}

/// The label rule of an edge slot: one exact label, or any label with a default that fills in when
/// the caller gives none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "lowercase", deny_unknown_fields)]
pub enum LabelRule {
    Exact { value: String },
    Free { default: String },
}

impl LabelRule {
    /// The label an edge in this slot gets when the caller gives none.
    pub fn fill(&self) -> &str {
        match self {
            LabelRule::Exact { value } => value,
            LabelRule::Free { default } => default,
        }
    }

    pub fn accepts(&self, label: &str) -> bool {
        match self {
            LabelRule::Exact { value } => value == label,
            LabelRule::Free { .. } => true,
        }
    }
}

/// An edge slot: which edges a node of this form may (or must) declare.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlotDef {
    pub name: String,
    pub label: LabelRule,
    pub direction: EdgeDir,
    pub targets: Vec<String>,
    #[serde(default)]
    pub min: u32,
    pub max: u32,
    #[serde(default)]
    pub multi_label: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

impl SlotDef {
    /// Whether an edge pointing `dir` fits this slot's direction: an `out` slot takes `out`
    /// edges, an `in` slot `in` edges, and a `both` slot takes all three.
    pub fn accepts_dir(&self, dir: EdgeDir) -> bool {
        self.direction == EdgeDir::Both || self.direction == dir
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hygiene {
    #[serde(default = "default_warn")]
    pub warn_desc_bytes: usize,
    #[serde(default = "default_true")]
    pub dump_heuristics: bool,
}

fn default_warn() -> usize {
    WARN_DESC_BYTES
}

fn default_true() -> bool {
    true
}

impl Default for Hygiene {
    fn default() -> Self {
        Hygiene {
            warn_desc_bytes: WARN_DESC_BYTES,
            dump_heuristics: true,
        }
    }
}

/// What `retract` does when other nodes have edges to the node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetractRule {
    /// Refuse unless the dependents are re-pointed first or a cascade is forced.
    #[default]
    NoDependents,
    /// The compiled cascade rules of the three built-in forms. Reserved for them.
    Builtin,
}

fn bad(msg: impl Into<String>) -> ValidationError {
    ValidationError(msg.into())
}

/// `[a-z]` then up to `rest_max` of `[a-z0-9]` plus the extra characters given.
fn is_name(s: &str, rest_max: usize, extra: &[char]) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() => {}
        _ => return false,
    }
    let rest: Vec<char> = chars.collect();
    rest.len() <= rest_max
        && rest
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || extra.contains(c))
}

/// A form name: `[a-z][a-z0-9_-]{0,31}`.
pub fn is_form_name(s: &str) -> bool {
    is_name(s, 31, &['_', '-'])
}

/// A field or slot name: `[a-z][a-z0-9_]{0,31}`.
pub fn is_member_name(s: &str) -> bool {
    is_name(s, 31, &['_'])
}

fn check_plain_text(
    what: &str,
    text: &str,
    max: usize,
    multiline: bool,
) -> Result<(), ValidationError> {
    if text.len() > max {
        return Err(bad(format!("{what} exceeds {max} bytes")));
    }
    if text
        .chars()
        .any(|c| c.is_control() && !(multiline && matches!(c, '\n' | '\r' | '\t')))
    {
        return Err(bad(format!("{what} contains control characters")));
    }
    reject_secrets(text)
}

impl FormDef {
    /// Parses a definition from JSON and checks it as a custom form (built-in names are refused).
    pub fn parse(json: &Value) -> Result<FormDef, ValidationError> {
        let def: FormDef = serde_json::from_value(json.clone())
            .map_err(|e| bad(format!("form definition is not valid: {e}")))?;
        def.check()?;
        Ok(def)
    }

    /// The canonical stored bytes: every attribute written, in declaration order.
    pub fn canonical_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("a form definition always serializes")
    }

    /// Checks a custom form definition. A built-in name is refused here: the built-ins are
    /// compiled in and never come through this door.
    pub fn check(&self) -> Result<(), ValidationError> {
        if is_reserved_form_name(&self.name) {
            return Err(bad("built-in forms cannot be changed"));
        }
        if self.retract == RetractRule::Builtin {
            return Err(bad(
                "retract \"builtin\" is reserved for the built-in forms",
            ));
        }
        self.check_shape()
    }

    /// The structural rules every definition obeys, built-in or custom.
    pub(crate) fn check_shape(&self) -> Result<(), ValidationError> {
        if self.schema != FORM_SCHEMA {
            return Err(bad(format!("form definition schema must be {FORM_SCHEMA}")));
        }
        if !is_form_name(&self.name) {
            return Err(bad("form name must match [a-z][a-z0-9_-]{0,31}"));
        }
        check_plain_text(
            "form instruction",
            &self.instruction,
            MAX_INSTRUCTION_BYTES,
            false,
        )?;
        if !(1..=MAX_TITLE_BYTES).contains(&self.title.max_bytes) {
            return Err(bad(format!(
                "title max_bytes must be 1 to {MAX_TITLE_BYTES}"
            )));
        }
        if !(1..=MAX_DESC_BYTES).contains(&self.desc.max_bytes) {
            return Err(bad(format!("desc max_bytes must be 1 to {MAX_DESC_BYTES}")));
        }
        if self.hygiene.warn_desc_bytes > MAX_DESC_BYTES {
            return Err(bad(format!(
                "hygiene warn_desc_bytes must be at most {MAX_DESC_BYTES}"
            )));
        }
        if self.fields.len() > MAX_FIELDS {
            return Err(bad(format!("a form has at most {MAX_FIELDS} fields")));
        }
        for (i, f) in self.fields.iter().enumerate() {
            f.check()?;
            if self.fields[..i].iter().any(|g| g.name == f.name) {
                return Err(bad(format!("field \"{}\" is defined twice", f.name)));
            }
        }
        if self.edges.len() > MAX_SLOTS {
            return Err(bad(format!("a form has at most {MAX_SLOTS} edge slots")));
        }
        for (i, s) in self.edges.iter().enumerate() {
            s.check()?;
            if self.edges[..i].iter().any(|t| t.name == s.name) {
                return Err(bad(format!("edge slot \"{}\" is defined twice", s.name)));
            }
        }
        for (i, a) in self.edges.iter().enumerate() {
            for b in &self.edges[i + 1..] {
                if slots_overlap(a, b) {
                    return Err(bad(format!(
                        "edge slots \"{}\" and \"{}\" could both match the same edge",
                        a.name, b.name
                    )));
                }
            }
        }
        if self.canonical_bytes().len() > MAX_DEFINITION_BYTES {
            return Err(bad(format!(
                "a form definition is at most {MAX_DEFINITION_BYTES} bytes"
            )));
        }
        Ok(())
    }

    /// The form names this form's slots point at, other than itself.
    pub fn target_forms(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for s in &self.edges {
            for t in &s.targets {
                if t != &self.name && !out.contains(&t.as_str()) {
                    out.push(t);
                }
            }
        }
        out
    }

    pub fn field(&self, name: &str) -> Option<&FieldDef> {
        self.fields.iter().find(|f| f.name == name)
    }

    pub fn slot(&self, name: &str) -> Option<&SlotDef> {
        self.edges.iter().find(|s| s.name == name)
    }
}

/// Two slots overlap when one edge could match both: compatible directions, a shared target
/// form, and either label rule free or the same exact label.
fn slots_overlap(a: &SlotDef, b: &SlotDef) -> bool {
    let dirs = [EdgeDir::Out, EdgeDir::In, EdgeDir::Both];
    let dir_overlap = dirs.iter().any(|&d| a.accepts_dir(d) && b.accepts_dir(d));
    let target_overlap = a.targets.iter().any(|t| b.targets.contains(t));
    let label_overlap = match (&a.label, &b.label) {
        (LabelRule::Exact { value: x }, LabelRule::Exact { value: y }) => x == y,
        _ => true,
    };
    dir_overlap && target_overlap && label_overlap
}

fn number_of(v: &Value) -> Option<f64> {
    v.as_f64()
}

impl FieldDef {
    fn check(&self) -> Result<(), ValidationError> {
        if !is_member_name(&self.name) {
            return Err(bad("field name must match [a-z][a-z0-9_]{0,31}"));
        }
        let n = &self.name;
        check_plain_text(
            &format!("description of field \"{n}\""),
            &self.description,
            MAX_DESCRIPTION_BYTES,
            false,
        )?;
        let text_like = matches!(self.ty, FieldType::String | FieldType::Text);
        let numeric = matches!(self.ty, FieldType::Integer | FieldType::Number);
        let stray = (self.max_bytes.is_some() && !text_like)
            || ((self.min.is_some() || self.max.is_some()) && !numeric)
            || (self.values.is_some() && self.ty != FieldType::Enum)
            || ((self.items.is_some() || self.max_items.is_some()) && self.ty != FieldType::List);
        if stray {
            return Err(bad(format!(
                "field \"{n}\" has an attribute its type does not take"
            )));
        }
        if let Some(m) = self.max_bytes {
            let ceiling = if self.ty == FieldType::Text {
                MAX_TEXT_FIELD_BYTES
            } else {
                MAX_STRING_FIELD_BYTES
            };
            if !(1..=ceiling).contains(&m) {
                return Err(bad(format!(
                    "field \"{n}\" max_bytes must be 1 to {ceiling}"
                )));
            }
        }
        for bound in [self.min, self.max].into_iter().flatten() {
            if !bound.is_finite() || (self.ty == FieldType::Integer && bound.fract() != 0.0) {
                return Err(bad(format!(
                    "field \"{n}\" bounds must be finite numbers of its type"
                )));
            }
        }
        if let (Some(lo), Some(hi)) = (self.min, self.max) {
            if lo > hi {
                return Err(bad(format!("field \"{n}\" min is above its max")));
            }
        }
        if self.ty == FieldType::Enum {
            let values = self.values.as_deref().unwrap_or(&[]);
            if values.is_empty() || values.len() > MAX_ENUM_VALUES {
                return Err(bad(format!(
                    "field \"{n}\" needs 1 to {MAX_ENUM_VALUES} enum values"
                )));
            }
            for (i, v) in values.iter().enumerate() {
                if v.is_empty() || v.len() > MAX_ENUM_VALUE_BYTES || v.trim() != v {
                    return Err(bad(format!("enum values of field \"{n}\" must be 1 to {MAX_ENUM_VALUE_BYTES} bytes, trimmed")));
                }
                check_plain_text(
                    &format!("enum value of field \"{n}\""),
                    v,
                    MAX_ENUM_VALUE_BYTES,
                    false,
                )?;
                if values[..i].contains(v) {
                    return Err(bad(format!("field \"{n}\" lists an enum value twice")));
                }
            }
        }
        if self.ty == FieldType::List {
            if self.items.is_none() {
                return Err(bad(format!(
                    "list field \"{n}\" needs items: string or integer"
                )));
            }
            if let Some(m) = self.max_items {
                if !(1..=MAX_LIST_ITEMS).contains(&m) {
                    return Err(bad(format!(
                        "field \"{n}\" max_items must be 1 to {MAX_LIST_ITEMS}"
                    )));
                }
            }
        }
        if let Some(d) = &self.default {
            self.check_value(d)
                .map_err(|_| bad(format!("default of field \"{n}\" does not fit the field")))?;
        }
        Ok(())
    }

    /// Checks one property value against this field.
    pub fn check_value(&self, v: &Value) -> Result<(), String> {
        let n = &self.name;
        match self.ty {
            FieldType::String | FieldType::Text => {
                let Some(s) = v.as_str() else {
                    return Err(format!("property \"{n}\" must be text"));
                };
                let limit = self.byte_limit();
                if s.len() > limit {
                    return Err(format!("property \"{n}\" exceeds {limit} bytes"));
                }
                let multiline = self.ty == FieldType::Text;
                if s.chars()
                    .any(|c| c.is_control() && !(multiline && matches!(c, '\n' | '\r' | '\t')))
                {
                    return Err(format!("property \"{n}\" contains control characters"));
                }
                Ok(())
            }
            FieldType::Integer | FieldType::Number => {
                let ok_type = if self.ty == FieldType::Integer {
                    v.is_i64() || v.is_u64()
                } else {
                    v.is_number()
                };
                if !ok_type {
                    let what = if self.ty == FieldType::Integer {
                        "an integer"
                    } else {
                        "a number"
                    };
                    return Err(format!("property \"{n}\" must be {what}"));
                }
                let x = number_of(v).unwrap_or(f64::NAN);
                if self.min.is_some_and(|lo| x < lo) || self.max.is_some_and(|hi| x > hi) {
                    return Err(format!("property \"{n}\" is out of range"));
                }
                Ok(())
            }
            FieldType::Boolean => {
                if v.is_boolean() {
                    Ok(())
                } else {
                    Err(format!("property \"{n}\" must be true or false"))
                }
            }
            FieldType::Enum => {
                let values = self.values.as_deref().unwrap_or(&[]);
                match v.as_str() {
                    Some(s) if values.iter().any(|x| x == s) => Ok(()),
                    _ => Err(format!(
                        "property \"{n}\" must be one of {}",
                        values.join(", ")
                    )),
                }
            }
            FieldType::List => {
                let Some(items) = v.as_array() else {
                    return Err(format!("property \"{n}\" must be a list"));
                };
                let limit = self.item_limit();
                if items.len() > limit {
                    return Err(format!("property \"{n}\" has more than {limit} items"));
                }
                let ok = match self.items {
                    Some(ListItem::String) => items.iter().all(|i| {
                        i.as_str().is_some_and(|s| {
                            s.len() <= MAX_STRING_FIELD_BYTES && !s.chars().any(char::is_control)
                        })
                    }),
                    Some(ListItem::Integer) => items.iter().all(|i| i.is_i64() || i.is_u64()),
                    None => false,
                };
                if ok {
                    Ok(())
                } else {
                    Err(format!("items of property \"{n}\" do not fit the field"))
                }
            }
        }
    }
}

impl SlotDef {
    fn check(&self) -> Result<(), ValidationError> {
        if !is_member_name(&self.name) {
            return Err(bad("edge slot name must match [a-z][a-z0-9_]{0,31}"));
        }
        let n = &self.name;
        if n == "supersedes" {
            return Err(bad("edge slot name \"supersedes\" is reserved"));
        }
        check_plain_text(
            &format!("description of edge slot \"{n}\""),
            &self.description,
            MAX_DESCRIPTION_BYTES,
            false,
        )?;
        let label = match &self.label {
            LabelRule::Exact { value } => value,
            LabelRule::Free { default } => default,
        };
        let trimmed = validate_edge_label(label)?;
        if &trimmed != label {
            return Err(bad(format!(
                "label of edge slot \"{n}\" must not start or end with a space"
            )));
        }
        if self.targets.is_empty() {
            return Err(bad(format!(
                "edge slot \"{n}\" needs at least one target form"
            )));
        }
        for (i, t) in self.targets.iter().enumerate() {
            if !is_form_name(t) {
                return Err(bad(format!(
                    "targets of edge slot \"{n}\" must be form names"
                )));
            }
            if t == "knowledge" {
                return Err(bad(format!(
                    "edge slot \"{n}\" must name the form fact, not its old name knowledge"
                )));
            }
            if self.targets[..i].contains(t) {
                return Err(bad(format!("edge slot \"{n}\" lists a target form twice")));
            }
        }
        if self.max == 0 || self.max > MAX_SLOT_EDGES || self.min > self.max {
            return Err(bad(format!(
                "edge slot \"{n}\" needs 0 <= min <= max and 1 <= max <= {MAX_SLOT_EDGES}"
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn decision() -> Value {
        json!({
          "schema": 1,
          "name": "decision",
          "instruction": "A decision the project made. Say what was decided and why; link the decision it follows.",
          "title":  { "max_bytes": 120 },
          "desc":   { "mode": "optional", "max_bytes": 2000 },
          "fields": [
            { "name": "rationale", "type": "text", "required": true, "max_bytes": 1000, "description": "Why this was decided" },
            { "name": "status", "type": "enum", "values": ["proposed", "accepted", "rejected"], "default": "proposed" }
          ],
          "extra_properties": "allow",
          "edges": [
            { "name": "basis", "label": { "mode": "free", "default": "follows" }, "direction": "out",
              "targets": ["decision"], "min": 1, "max": 4, "multi_label": false,
              "description": "The decision this one follows from (or refutes, or replaces)" },
            { "name": "blockers", "label": { "mode": "exact", "value": "blocks" }, "direction": "in",
              "targets": ["decision"], "min": 0, "max": 4, "description": "Decisions that must happen first" }
          ],
          "hygiene": { "warn_desc_bytes": 1500, "dump_heuristics": true },
          "supersedable": true,
          "retract": "no_dependents"
        })
    }

    pub(crate) fn decision_def() -> FormDef {
        FormDef::parse(&decision()).unwrap()
    }

    #[test]
    fn the_design_example_parses_and_round_trips_canonically() {
        let def = decision_def();
        let bytes = def.canonical_bytes();
        let again: FormDef = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(again, def);
        assert_eq!(again.canonical_bytes(), bytes);
        // A minimal definition fills every default and writes them out.
        let min = FormDef::parse(&json!({"schema":1,"name":"memo"})).unwrap();
        let text = String::from_utf8(min.canonical_bytes()).unwrap();
        assert!(
            text.contains("\"max_bytes\":160") && text.contains("\"retract\":\"no_dependents\""),
            "{text}"
        );
    }

    fn refused(mut v: Value, edit: impl FnOnce(&mut Value)) -> String {
        edit(&mut v);
        FormDef::parse(&v).unwrap_err().0
    }

    #[test]
    fn unknown_keys_and_bad_shapes_are_refused() {
        assert!(refused(decision(), |v| v["colour"] = json!("red")).contains("not valid"));
        assert!(
            refused(decision(), |v| v["edges"][0]["label"]["extra"] = json!(1))
                .contains("not valid")
        );
        assert!(
            refused(decision(), |v| v["fields"][0]["type"] = json!("blob")).contains("not valid")
        );
        assert_eq!(
            refused(decision(), |v| v["schema"] = json!(2)),
            "form definition schema must be 1"
        );
        assert_eq!(
            refused(decision(), |v| v["name"] = json!("Decision")),
            "form name must match [a-z][a-z0-9_-]{0,31}"
        );
        assert_eq!(
            refused(decision(), |v| v["name"] = json!("a".repeat(33))),
            "form name must match [a-z][a-z0-9_-]{0,31}"
        );
        assert!(FormDef::parse(&json!({"schema":1,"name":"a".repeat(32)})).is_ok());
        for reserved in ["topic", "fact", "claim", "knowledge"] {
            assert_eq!(
                refused(decision(), |v| v["name"] = json!(reserved)),
                "built-in forms cannot be changed"
            );
        }
        assert!(refused(decision(), |v| v["retract"] = json!("builtin"))
            .contains("reserved for the built-in"));
        assert!(
            refused(decision(), |v| v["title"]["max_bytes"] = json!(161))
                .starts_with("title max_bytes")
        );
        assert!(
            refused(decision(), |v| v["desc"]["max_bytes"] = json!(4097))
                .starts_with("desc max_bytes")
        );
        assert!(
            refused(decision(), |v| v["instruction"] = json!("x".repeat(401)))
                .contains("exceeds 400")
        );
        assert!(refused(decision(), |v| v["instruction"] =
            json!("password: hunter2hunter2"))
        .contains("credential"));
        assert!(
            refused(decision(), |v| v["instruction"] = json!("line\nbreak")).contains("control")
        );
    }

    #[test]
    fn field_rules() {
        assert!(
            refused(decision(), |v| v["fields"][1]["name"] = json!("rationale"))
                .contains("defined twice")
        );
        assert!(
            refused(decision(), |v| v["fields"][0]["name"] = json!("Bad"))
                .starts_with("field name")
        );
        assert!(refused(decision(), |v| v["fields"][0]["min"] = json!(1)).contains("does not take"));
        assert!(
            refused(decision(), |v| v["fields"][0]["max_bytes"] = json!(4097))
                .contains("1 to 4096")
        );
        assert!(
            refused(decision(), |v| v["fields"][1]["values"] = json!([])).contains("enum values")
        );
        assert!(
            refused(decision(), |v| v["fields"][1]["values"] = json!(["a", "a"])).contains("twice")
        );
        assert!(
            refused(decision(), |v| v["fields"][1]["default"] = json!("maybe")).contains("default")
        );
        let too_many: Vec<Value> = (0..25)
            .map(|i| json!({"name": format!("f{i}"), "type": "boolean"}))
            .collect();
        assert!(
            refused(decision(), |v| v["fields"] = json!(too_many)).contains("at most 24 fields")
        );
        assert!(refused(decision(), |v| v["fields"] =
            json!([{"name":"n","type":"integer","min":1.5}]))
        .contains("bounds"));
        assert!(refused(decision(), |v| v["fields"] =
            json!([{"name":"n","type":"integer","min":3,"max":1}]))
        .contains("above"));
        assert!(refused(decision(), |v| v["fields"] =
            json!([{"name":"l","type":"list"}]))
        .contains("needs items"));
        assert!(FormDef::parse(&json!({"schema":1,"name":"m","fields":[{"name":"l","type":"list","items":"integer","max_items":3,"default":[1,2]}]})).is_ok());
    }

    #[test]
    fn slot_rules_and_ambiguity() {
        assert!(
            refused(decision(), |v| v["edges"][0]["name"] = json!("supersedes"))
                .contains("reserved")
        );
        assert!(
            refused(decision(), |v| v["edges"][1]["name"] = json!("basis"))
                .contains("defined twice")
        );
        assert!(refused(decision(), |v| v["edges"][0]["label"]["default"] =
            json!("elevenchars"))
        .contains("1 to 10"));
        assert!(refused(decision(), |v| v["edges"][0]["label"]["default"] =
            json!(" pad"))
        .contains("space"));
        assert!(
            refused(decision(), |v| v["edges"][0]["targets"] = json!([])).contains("at least one")
        );
        assert!(refused(decision(), |v| v["edges"][0]["max"] = json!(17)).contains("max <= 16"));
        assert!(refused(decision(), |v| v["edges"][0]["max"] = json!(0)).contains("1 <= max"));
        assert!(refused(decision(), |v| v["edges"][0]["min"] = json!(5)).contains("min <= max"));
        // `basis` is free and `out`; a `both` slot to the same target overlaps it.
        assert!(
            refused(decision(), |v| v["edges"][1]["direction"] = json!("both"))
                .contains("could both match")
        );
        // Two exact slots with different labels do not overlap; the same label does.
        let two_exact = |a: &str, b: &str| {
            json!({"schema":1,"name":"m","edges":[
            {"name":"x","label":{"mode":"exact","value":a},"direction":"out","targets":["m"],"max":2},
            {"name":"y","label":{"mode":"exact","value":b},"direction":"out","targets":["m"],"max":2}]})
        };
        assert!(FormDef::parse(&two_exact("one", "two")).is_ok());
        assert!(FormDef::parse(&two_exact("one", "one"))
            .unwrap_err()
            .0
            .contains("could both match"));
        let nine: Vec<Value> = (0..9).map(|i| json!({"name": format!("s{i}"), "label":{"mode":"exact","value":format!("l{i}")},"direction":"out","targets":["m"],"max":1})).collect();
        assert!(FormDef::parse(&json!({"schema":1,"name":"m","edges":nine}))
            .unwrap_err()
            .0
            .contains("at most 8 edge slots"));
    }

    #[test]
    fn a_definition_over_8_kib_is_refused() {
        let fields: Vec<Value> = (0..24)
            .map(|i| json!({"name": format!("field_{i}"), "type": "enum", "values": (0..32).map(|j| format!("value-{j:02}")).collect::<Vec<_>>()}))
            .collect();
        let err = FormDef::parse(&json!({"schema":1,"name":"big","fields":fields})).unwrap_err();
        assert_eq!(err.0, "a form definition is at most 8192 bytes");
    }
}
