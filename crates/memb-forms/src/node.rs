//! The check of a node against its form (design section 4.2, "How an edge is matched to a slot").
//!
//! For the three built-in forms this gives the same accept or reject, and the same stored edges,
//! as the compiled write path of the Memory Pocket (`memb_core::normalize_edges` plus the store's
//! target check); `tests/differential.rs` proves it over a generated corpus.

use crate::def::{DescMode, Extra, FormDef, SlotDef};
use memb_core::{
    canonicalize_edges, hygiene_warnings, validate_desc, validate_edge_label, validate_properties,
    validate_title, Edge, EdgeDir, EdgeSpec, Form, ValidationError, MAX_EDGES,
};
use serde_json::Value;
use std::collections::BTreeMap;

/// What the check needs to know about an edge target: its form name and whether it is active.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetInfo {
    pub form: String,
    pub active: bool,
}

/// The parts of a node a form governs, as a caller gives them.
#[derive(Debug, Clone, Copy)]
pub struct FormNodeInput<'a> {
    pub title: &'a str,
    pub desc: &'a str,
    pub edges: &'a [EdgeSpec],
    pub properties: &'a BTreeMap<String, Value>,
}

/// A node that passed its form: trimmed text, stored edges (labels filled, `out` plus `in`
/// merged to `both`), properties with field defaults filled in, and hygiene warnings.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidNode {
    pub title: String,
    pub desc: String,
    pub edges: Vec<Edge>,
    pub properties: BTreeMap<String, Value>,
    pub warnings: Vec<String>,
}

fn bad(msg: impl Into<String>) -> ValidationError {
    ValidationError(msg.into())
}

/// `knowledge` is the old name of `fact`, wherever a form name is compared.
fn canonical_form(name: &str) -> &str {
    if name == "knowledge" {
        "fact"
    } else {
        name
    }
}

fn dir_word(d: EdgeDir) -> &'static str {
    match d {
        EdgeDir::Out => "out",
        EdgeDir::In => "in",
        EdgeDir::Both => "both ways",
    }
}

fn slot_takes(slot: &SlotDef, dir: EdgeDir, target_form: &str) -> bool {
    slot.accepts_dir(dir) && slot.targets.iter().any(|t| t == target_form)
}

/// Checks a node against `def`. `target` looks up an edge target by id.
pub fn validate_node(
    def: &FormDef,
    input: FormNodeInput<'_>,
    target: impl Fn(u64) -> Option<TargetInfo>,
) -> Result<ValidNode, ValidationError> {
    let form = &def.name;

    let title = validate_title(input.title)?;
    if title.len() > def.title.max_bytes {
        return Err(bad(format!(
            "title exceeds {} UTF-8 bytes",
            def.title.max_bytes
        )));
    }

    let desc = if def.desc.mode == DescMode::Optional && input.desc.trim().is_empty() {
        String::new()
    } else {
        validate_desc(input.desc)?
    };
    if desc.len() > def.desc.max_bytes {
        return Err(bad(format!(
            "desc exceeds {} UTF-8 bytes",
            def.desc.max_bytes
        )));
    }

    let mut properties = input.properties.clone();
    for field in &def.fields {
        match properties.get(&field.name) {
            Some(v) => field.check_value(v).map_err(bad)?,
            None => match &field.default {
                Some(d) => {
                    properties.insert(field.name.clone(), d.clone());
                }
                None if field.required => {
                    return Err(bad(format!(
                        "property \"{}\" is required by form \"{form}\"",
                        field.name
                    )));
                }
                None => {}
            },
        }
    }
    if def.extra_properties == Extra::Deny {
        if let Some(k) = properties.keys().find(|k| def.field(k).is_none()) {
            return Err(bad(format!("form \"{form}\" allows no property \"{k}\"")));
        }
    }
    // The details of a lesson have room of their own; every other form counts all it has.
    let counted_as = if form == "lesson" {
        Form::Lesson
    } else {
        Form::Fact
    };
    validate_properties(counted_as, &properties)?;

    let edges = check_edges(def, input.edges, &target)?;

    let mut warnings = if def.hygiene.dump_heuristics {
        hygiene_warnings(&desc)
    } else {
        Vec::new()
    };
    warnings.retain(|w| !w.starts_with("large node"));
    if desc.len() > def.hygiene.warn_desc_bytes {
        warnings.insert(
            0,
            format!(
                "large node: {} bytes; memory is for short durable facts, so consider keeping only the decision or fact and linking the detail elsewhere",
                desc.len()
            ),
        );
    }

    Ok(ValidNode {
        title,
        desc,
        edges,
        properties,
        warnings,
    })
}

fn check_edges(
    def: &FormDef,
    specs: &[EdgeSpec],
    target: &impl Fn(u64) -> Option<TargetInfo>,
) -> Result<Vec<Edge>, ValidationError> {
    let form = &def.name;
    if specs.len() > MAX_EDGES {
        return Err(bad("too many edges"));
    }

    // Every target exists and is active; remember its form.
    let mut target_form: BTreeMap<u64, String> = BTreeMap::new();
    for spec in specs {
        let info = target(spec.to)
            .ok_or_else(|| bad(format!("edge target node {} does not exist", spec.to)))?;
        if !info.active {
            return Err(bad(format!("edge target node {} is not active", spec.to)));
        }
        target_form.insert(spec.to, canonical_form(&info.form).to_string());
    }

    // Fill missing labels from the one slot the edge can belong to.
    let mut edges = Vec::with_capacity(specs.len());
    for spec in specs {
        let tf = &target_form[&spec.to];
        let label = match &spec.label {
            Some(l) => validate_edge_label(l)?,
            None => {
                let mut fills: Vec<&str> = def
                    .edges
                    .iter()
                    .filter(|s| slot_takes(s, spec.dir, tf))
                    .map(|s| s.label.fill())
                    .collect();
                fills.dedup();
                match fills.as_slice() {
                    [] => {
                        return Err(bad(format!(
                            "form \"{form}\" allows no {} edge to a node of form \"{tf}\"",
                            dir_word(spec.dir)
                        )))
                    }
                    [one] => one.to_string(),
                    _ => {
                        return Err(bad(format!(
                            "form \"{form}\" has several edge slots for a node of form \"{tf}\"; give the edge a label"
                        )))
                    }
                }
            }
        };
        edges.push(Edge {
            to: spec.to,
            label,
            dir: spec.dir,
        });
    }
    let edges = canonicalize_edges(edges)?;

    // Match every stored edge to its slot, then count per slot.
    let mut per_slot: Vec<Vec<&Edge>> = vec![Vec::new(); def.edges.len()];
    for e in &edges {
        let tf = &target_form[&e.to];
        let Some(i) = def
            .edges
            .iter()
            .position(|s| slot_takes(s, e.dir, tf) && s.label.accepts(&e.label))
        else {
            return Err(bad(format!(
                "form \"{form}\" allows no {} edge with that label to a node of form \"{tf}\"",
                dir_word(e.dir)
            )));
        };
        per_slot[i].push(e);
    }
    for (slot, list) in def.edges.iter().zip(&per_slot) {
        if !slot.multi_label {
            for (i, e) in list.iter().enumerate() {
                if list[..i].iter().any(|x| x.to == e.to) {
                    return Err(bad(format!(
                        "edge slot \"{}\" of form \"{form}\" allows one edge per target node",
                        slot.name
                    )));
                }
            }
        }
        let n = list.len() as u32;
        if n < slot.min || n > slot.max {
            return Err(bad(format!(
                "form \"{form}\" needs {} to {} edges in slot \"{}\" ({} to nodes of form {}), got {n}",
                slot.min,
                slot.max,
                slot.name,
                dir_word(slot.direction),
                slot.targets.join(" or ")
            )));
        }
    }
    Ok(edges)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin::builtin_form;
    use serde_json::json;

    fn decision() -> FormDef {
        FormDef::parse(&json!({
          "schema": 1, "name": "decision",
          "title": { "max_bytes": 40 },
          "desc": { "mode": "optional", "max_bytes": 200 },
          "fields": [
            { "name": "rationale", "type": "text", "required": true, "max_bytes": 100 },
            { "name": "status", "type": "enum", "values": ["proposed", "accepted"], "default": "proposed" },
            { "name": "score", "type": "integer", "min": 0, "max": 10 },
            { "name": "tags", "type": "list", "items": "string", "max_items": 2 }
          ],
          "extra_properties": "deny",
          "edges": [
            { "name": "basis", "label": { "mode": "free", "default": "follows" }, "direction": "out", "targets": ["decision"], "min": 0, "max": 2 },
            { "name": "blockers", "label": { "mode": "exact", "value": "blocks" }, "direction": "in", "targets": ["decision"], "max": 2 },
            { "name": "peers", "label": { "mode": "exact", "value": "sees" }, "direction": "both", "targets": ["topic"], "max": 3, "multi_label": true }
          ],
          "hygiene": { "warn_desc_bytes": 20, "dump_heuristics": false }
        }))
        .unwrap()
    }

    fn lookup(id: u64) -> Option<TargetInfo> {
        let (form, active) = match id {
            1..=4 => ("decision", true),
            5 => ("decision", false),
            6 | 7 => ("topic", true),
            8 => ("knowledge", true),
            _ => return None,
        };
        Some(TargetInfo {
            form: form.into(),
            active,
        })
    }

    fn props(v: Value) -> BTreeMap<String, Value> {
        serde_json::from_value(v).unwrap()
    }

    fn run(def: &FormDef, desc: &str, p: Value, edges: Value) -> Result<ValidNode, String> {
        let edges: Vec<EdgeSpec> = serde_json::from_value(edges).unwrap();
        let p = props(p);
        validate_node(
            def,
            FormNodeInput {
                title: "T",
                desc,
                edges: &edges,
                properties: &p,
            },
            lookup,
        )
        .map_err(|e| e.0)
    }

    #[test]
    fn fields_defaults_and_extra_properties() {
        let d = decision();
        let ok = run(&d, "", json!({"rationale": "why"}), json!([])).unwrap();
        assert_eq!(ok.desc, "");
        assert_eq!(ok.properties["status"], json!("proposed"));
        assert_eq!(
            run(&d, "", json!({}), json!([])).unwrap_err(),
            "property \"rationale\" is required by form \"decision\""
        );
        assert_eq!(
            run(
                &d,
                "",
                json!({"rationale": "w", "status": "maybe"}),
                json!([])
            )
            .unwrap_err(),
            "property \"status\" must be one of proposed, accepted"
        );
        assert_eq!(
            run(&d, "", json!({"rationale": "w", "score": 11}), json!([])).unwrap_err(),
            "property \"score\" is out of range"
        );
        assert_eq!(
            run(&d, "", json!({"rationale": "w", "score": 1.5}), json!([])).unwrap_err(),
            "property \"score\" must be an integer"
        );
        assert_eq!(
            run(&d, "", json!({"rationale": 3}), json!([])).unwrap_err(),
            "property \"rationale\" must be text"
        );
        assert_eq!(
            run(&d, "", json!({"rationale": "x".repeat(101)}), json!([])).unwrap_err(),
            "property \"rationale\" exceeds 100 bytes"
        );
        assert!(
            run(&d, "", json!({"rationale": "line\nline"}), json!([])).is_ok(),
            "text fields are multi-line"
        );
        assert_eq!(
            run(
                &d,
                "",
                json!({"rationale": "w", "tags": ["a", "b", "c"]}),
                json!([])
            )
            .unwrap_err(),
            "property \"tags\" has more than 2 items"
        );
        assert_eq!(
            run(&d, "", json!({"rationale": "w", "other": 1}), json!([])).unwrap_err(),
            "form \"decision\" allows no property \"other\""
        );
        assert_eq!(
            run(&d, &"d".repeat(201), json!({"rationale": "w"}), json!([])).unwrap_err(),
            "desc exceeds 200 UTF-8 bytes"
        );
        let long_title = "t".repeat(41);
        let p = props(json!({"rationale": "w"}));
        let err = validate_node(
            &d,
            FormNodeInput {
                title: &long_title,
                desc: "",
                edges: &[],
                properties: &p,
            },
            lookup,
        )
        .unwrap_err();
        assert_eq!(err.0, "title exceeds 40 UTF-8 bytes");
        // The form's own hygiene threshold, without the dump heuristics.
        assert!(run(
            &d,
            &"word ".repeat(10),
            json!({"rationale": "w"}),
            json!([])
        )
        .unwrap()
        .warnings[0]
            .starts_with("large node"));
    }

    #[test]
    fn edges_take_slot_defaults_and_obey_the_slot_rules() {
        let d = decision();
        let p = json!({"rationale": "w"});
        let ok = run(&d, "", p.clone(), json!([{"to": 1}, {"to": 2, "label": "refutes"}, {"to": 3, "label": "blocks", "dir": "in"}])).unwrap();
        assert_eq!(
            serde_json::to_value(&ok.edges).unwrap(),
            json!([{"to":1,"label":"follows"},{"to":2,"label":"refutes"},{"to":3,"label":"blocks","dir":"in"}])
        );
        // The exact slot fills its label; an `in` edge with another label matches no slot.
        let ok = run(&d, "", p.clone(), json!([{"to": 3, "dir": "in"}])).unwrap();
        assert_eq!(ok.edges[0].label, "blocks");
        assert_eq!(
            run(
                &d,
                "",
                p.clone(),
                json!([{"to": 3, "label": "waits", "dir": "in"}])
            )
            .unwrap_err(),
            "form \"decision\" allows no in edge with that label to a node of form \"decision\""
        );
        // A `both` slot takes out, in and both; an out and an in edge with the same label merge.
        let ok = run(&d, "", p.clone(), json!([{"to": 6, "label": "sees"}, {"to": 6, "label": "sees", "dir": "in"}, {"to": 7, "dir": "both"}])).unwrap();
        assert_eq!(
            serde_json::to_value(&ok.edges).unwrap(),
            json!([{"to":6,"label":"sees","dir":"both"},{"to":7,"label":"sees","dir":"both"}])
        );
        assert_eq!(
            run(&d, "", p.clone(), json!([{"to": 1}, {"to": 1}])).unwrap_err(),
            "duplicate edge"
        );
        assert_eq!(
            run(
                &d,
                "",
                p.clone(),
                json!([{"to": 1}, {"to": 1, "label": "refutes"}])
            )
            .unwrap_err(),
            "edge slot \"basis\" of form \"decision\" allows one edge per target node"
        );
        assert_eq!(
            run(&d, "", p.clone(), json!([{"to": 1}, {"to": 2}, {"to": 3}])).unwrap_err(),
            "form \"decision\" needs 0 to 2 edges in slot \"basis\" (out to nodes of form decision), got 3"
        );
        assert_eq!(
            run(&d, "", p.clone(), json!([{"to": 5}])).unwrap_err(),
            "edge target node 5 is not active"
        );
        assert_eq!(
            run(&d, "", p.clone(), json!([{"to": 99}])).unwrap_err(),
            "edge target node 99 does not exist"
        );
        assert_eq!(
            run(&d, "", p.clone(), json!([{"to": 8}])).unwrap_err(),
            "form \"decision\" allows no out edge to a node of form \"fact\""
        );
        assert_eq!(
            run(
                &d,
                "",
                p.clone(),
                json!([{"to": 1, "label": "elevenchars"}])
            )
            .unwrap_err(),
            "edge label must be 1 to 10 characters"
        );
    }

    #[test]
    fn a_target_written_as_knowledge_counts_as_a_fact() {
        let claim = builtin_form("claim").unwrap();
        let edges = vec![EdgeSpec::to(8)];
        let p = BTreeMap::new();
        let ok = validate_node(
            claim,
            FormNodeInput {
                title: "c",
                desc: "d",
                edges: &edges,
                properties: &p,
            },
            lookup,
        )
        .unwrap();
        assert_eq!(ok.edges[0].label, "cites");
    }

    #[test]
    fn two_exact_slots_to_one_target_form_need_a_label() {
        let d = FormDef::parse(&json!({"schema":1,"name":"m","edges":[
            {"name":"x","label":{"mode":"exact","value":"one"},"direction":"out","targets":["topic"],"max":2},
            {"name":"y","label":{"mode":"exact","value":"two"},"direction":"out","targets":["topic"],"max":2}]}))
        .unwrap();
        let p = BTreeMap::new();
        let edges = vec![EdgeSpec::to(6)];
        let err = validate_node(
            &d,
            FormNodeInput {
                title: "t",
                desc: "d",
                edges: &edges,
                properties: &p,
            },
            lookup,
        )
        .unwrap_err();
        assert!(err.0.contains("give the edge a label"), "{err}");
        let edges = vec![EdgeSpec {
            to: 6,
            label: Some("two".into()),
            dir: EdgeDir::Out,
        }];
        assert!(validate_node(
            &d,
            FormNodeInput {
                title: "t",
                desc: "d",
                edges: &edges,
                properties: &p
            },
            lookup
        )
        .is_ok());
    }
}
