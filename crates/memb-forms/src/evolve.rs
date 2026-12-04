//! A new version of a form may only loosen or extend it (design section 10), so every node valid
//! under version N stays valid under N + 1 and nothing is ever re-validated or rewritten.

use crate::def::{DescMode, Extra, FieldDef, FormDef, LabelRule, SlotDef};
use memb_core::{EdgeDir, ValidationError};

fn refuse(what: String) -> ValidationError {
    ValidationError(format!(
        "form update refused: {what}; a change that is not additive needs a new form name"
    ))
}

fn fmt_opt(v: Option<f64>) -> String {
    v.map_or_else(|| "none".into(), |x| x.to_string())
}

fn dir_name(d: EdgeDir) -> &'static str {
    match d {
        EdgeDir::Out => "out",
        EdgeDir::In => "in",
        EdgeDir::Both => "both",
    }
}

/// Lists the changes from `old` to `new`, or refuses the first one that is not additive. `new`
/// must already pass [`FormDef::check`]. An empty list means nothing changed.
pub fn additive_changes(old: &FormDef, new: &FormDef) -> Result<Vec<String>, ValidationError> {
    if old.name != new.name {
        return Err(refuse("the form name cannot change".into()));
    }
    let mut out = Vec::new();
    if old.instruction != new.instruction {
        out.push("instruction changed".to_string());
    }
    if new.title.max_bytes < old.title.max_bytes {
        return Err(refuse("title max_bytes cannot be lowered".into()));
    }
    if new.title.max_bytes > old.title.max_bytes {
        out.push(format!(
            "title max_bytes: {} -> {}",
            old.title.max_bytes, new.title.max_bytes
        ));
    }
    match (old.desc.mode, new.desc.mode) {
        (DescMode::Optional, DescMode::Required) => {
            return Err(refuse("desc cannot become required".into()))
        }
        (DescMode::Required, DescMode::Optional) => out.push("desc: required -> optional".into()),
        _ => {}
    }
    if new.desc.max_bytes < old.desc.max_bytes {
        return Err(refuse("desc max_bytes cannot be lowered".into()));
    }
    if new.desc.max_bytes > old.desc.max_bytes {
        out.push(format!(
            "desc max_bytes: {} -> {}",
            old.desc.max_bytes, new.desc.max_bytes
        ));
    }
    if old.extra_properties == Extra::Allow && new.extra_properties == Extra::Deny {
        return Err(refuse(
            "extra_properties cannot change from allow to deny".into(),
        ));
    }
    if old.extra_properties == Extra::Deny && new.extra_properties == Extra::Allow {
        out.push("extra_properties: deny -> allow".into());
    }

    for f in &old.fields {
        let Some(g) = new.field(&f.name) else {
            return Err(refuse(format!(
                "field \"{}\" cannot be removed or renamed",
                f.name
            )));
        };
        field_changes(f, g, &mut out)?;
    }
    for g in &new.fields {
        if old.field(&g.name).is_none() {
            if g.required {
                return Err(refuse(format!(
                    "new field \"{}\" cannot be required",
                    g.name
                )));
            }
            out.push(format!("field {} added", g.name));
        }
    }

    for s in &old.edges {
        let Some(t) = new.slot(&s.name) else {
            return Err(refuse(format!(
                "edge slot \"{}\" cannot be removed or renamed",
                s.name
            )));
        };
        slot_changes(s, t, &mut out)?;
    }
    for t in &new.edges {
        if old.slot(&t.name).is_none() {
            if t.min > 0 {
                return Err(refuse(format!(
                    "new edge slot \"{}\" must have min 0",
                    t.name
                )));
            }
            out.push(format!("slot {} added", t.name));
        }
    }

    if old.hygiene != new.hygiene {
        out.push("hygiene changed".into());
    }
    match (old.supersedable, new.supersedable) {
        (true, false) => return Err(refuse("supersedable cannot be turned off".into())),
        (false, true) => out.push("supersedable: false -> true".into()),
        _ => {}
    }
    if old.retract != new.retract {
        return Err(refuse("retract cannot change".into()));
    }
    Ok(out)
}

fn field_changes(f: &FieldDef, g: &FieldDef, out: &mut Vec<String>) -> Result<(), ValidationError> {
    let n = &f.name;
    if f.ty != g.ty {
        return Err(refuse(format!("field \"{n}\" cannot change type")));
    }
    if !f.required && g.required {
        return Err(refuse(format!("field \"{n}\" cannot become required")));
    }
    if f.required && !g.required {
        out.push(format!("field {n}: required -> optional"));
    }
    if g.byte_limit() < f.byte_limit() {
        return Err(refuse(format!("field \"{n}\" max_bytes cannot be lowered")));
    }
    if g.byte_limit() > f.byte_limit() {
        out.push(format!(
            "field {n}: max_bytes {} -> {}",
            f.byte_limit(),
            g.byte_limit()
        ));
    }
    // A bound may be removed or moved outward, never added or moved inward.
    let min_ok = match (f.min, g.min) {
        (_, None) => true,
        (None, Some(_)) => false,
        (Some(a), Some(b)) => b <= a,
    };
    let max_ok = match (f.max, g.max) {
        (_, None) => true,
        (None, Some(_)) => false,
        (Some(a), Some(b)) => b >= a,
    };
    if !min_ok {
        return Err(refuse(format!("field \"{n}\" min cannot be raised")));
    }
    if !max_ok {
        return Err(refuse(format!("field \"{n}\" max cannot be lowered")));
    }
    if f.min != g.min {
        out.push(format!(
            "field {n}: min {} -> {}",
            fmt_opt(f.min),
            fmt_opt(g.min)
        ));
    }
    if f.max != g.max {
        out.push(format!(
            "field {n}: max {} -> {}",
            fmt_opt(f.max),
            fmt_opt(g.max)
        ));
    }
    let old_values = f.values.as_deref().unwrap_or(&[]);
    let new_values = g.values.as_deref().unwrap_or(&[]);
    if old_values.iter().any(|v| !new_values.contains(v)) {
        return Err(refuse(format!("field \"{n}\" cannot drop an enum value")));
    }
    let added = new_values
        .iter()
        .filter(|v| !old_values.contains(v))
        .count();
    if added > 0 {
        out.push(format!("field {n}: {added} enum value(s) added"));
    }
    if f.items != g.items {
        return Err(refuse(format!("field \"{n}\" cannot change its item type")));
    }
    if g.item_limit() < f.item_limit() {
        return Err(refuse(format!("field \"{n}\" max_items cannot be lowered")));
    }
    if g.item_limit() > f.item_limit() {
        out.push(format!(
            "field {n}: max_items {} -> {}",
            f.item_limit(),
            g.item_limit()
        ));
    }
    if f.default != g.default {
        out.push(format!("field {n}: default changed"));
    }
    if f.description != g.description {
        out.push(format!("field {n}: description changed"));
    }
    Ok(())
}

fn slot_changes(s: &SlotDef, t: &SlotDef, out: &mut Vec<String>) -> Result<(), ValidationError> {
    let n = &s.name;
    match (&s.label, &t.label) {
        (LabelRule::Exact { value: a }, LabelRule::Exact { value: b }) if a != b => {
            return Err(refuse(format!(
                "edge slot \"{n}\" cannot change its exact label"
            )))
        }
        (LabelRule::Free { .. }, LabelRule::Exact { .. }) => {
            return Err(refuse(format!(
                "edge slot \"{n}\" label cannot change from free to exact"
            )))
        }
        (LabelRule::Exact { .. }, LabelRule::Free { .. }) => {
            out.push(format!("slot {n}: label exact -> free"))
        }
        (LabelRule::Free { default: a }, LabelRule::Free { default: b }) if a != b => {
            out.push(format!("slot {n}: default label changed"))
        }
        _ => {}
    }
    if s.direction != t.direction {
        if t.direction != EdgeDir::Both {
            return Err(refuse(format!(
                "edge slot \"{n}\" direction can only widen to both"
            )));
        }
        out.push(format!(
            "slot {n}: direction {} -> both",
            dir_name(s.direction)
        ));
    }
    if s.targets.iter().any(|x| !t.targets.contains(x)) {
        return Err(refuse(format!(
            "edge slot \"{n}\" cannot drop a target form"
        )));
    }
    for x in t.targets.iter().filter(|x| !s.targets.contains(x)) {
        out.push(format!("slot {n}: target {x} added"));
    }
    if t.min > s.min {
        return Err(refuse(format!("edge slot \"{n}\" min cannot be raised")));
    }
    if t.min < s.min {
        out.push(format!("slot {n}: min {} -> {}", s.min, t.min));
    }
    if t.max < s.max {
        return Err(refuse(format!("edge slot \"{n}\" max cannot be lowered")));
    }
    if t.max > s.max {
        out.push(format!("slot {n}: max {} -> {}", s.max, t.max));
    }
    match (s.multi_label, t.multi_label) {
        (true, false) => {
            return Err(refuse(format!(
                "edge slot \"{n}\" multi_label cannot be turned off"
            )))
        }
        (false, true) => out.push(format!("slot {n}: multi_label on")),
        _ => {}
    }
    if s.description != t.description {
        out.push(format!("slot {n}: description changed"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    type Case = (&'static str, Box<dyn FnOnce(&mut Value)>, &'static str);

    fn base() -> Value {
        json!({
          "schema": 1, "name": "decision", "instruction": "Say why.",
          "title": { "max_bytes": 120 },
          "desc": { "mode": "required", "max_bytes": 2000 },
          "fields": [
            { "name": "rationale", "type": "text", "required": true, "max_bytes": 1000 },
            { "name": "status", "type": "enum", "values": ["proposed", "accepted"] },
            { "name": "score", "type": "integer", "min": 0, "max": 10 },
            { "name": "tags", "type": "list", "items": "string", "max_items": 4 }
          ],
          "extra_properties": "deny",
          "edges": [
            { "name": "basis", "label": { "mode": "free", "default": "follows" }, "direction": "out", "targets": ["decision"], "min": 1, "max": 4 },
            { "name": "blockers", "label": { "mode": "exact", "value": "blocks" }, "direction": "in", "targets": ["decision"], "max": 4 }
          ]
        })
    }

    fn diff(edit: impl FnOnce(&mut Value)) -> Result<Vec<String>, String> {
        let old = FormDef::parse(&base()).unwrap();
        let mut v = base();
        edit(&mut v);
        let new = FormDef::parse(&v).map_err(|e| format!("check: {}", e.0))?;
        additive_changes(&old, &new).map_err(|e| e.0)
    }

    #[test]
    fn nothing_changed_is_an_empty_list() {
        assert_eq!(diff(|_| {}).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn every_allowed_change() {
        let allowed: Vec<Case> = vec![
            (
                "optional field",
                Box::new(|v| {
                    v["fields"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!({"name":"extra2","type":"string"}))
                }),
                "field extra2 added",
            ),
            (
                "enum value",
                Box::new(|v| {
                    v["fields"][1]["values"] = json!(["proposed", "accepted", "rejected"])
                }),
                "field status: 1 enum value(s) added",
            ),
            (
                "raise max_bytes",
                Box::new(|v| v["fields"][0]["max_bytes"] = json!(2000)),
                "field rationale: max_bytes 1000 -> 2000",
            ),
            (
                "raise title",
                Box::new(|v| v["title"]["max_bytes"] = json!(160)),
                "title max_bytes: 120 -> 160",
            ),
            (
                "raise desc",
                Box::new(|v| v["desc"]["max_bytes"] = json!(4096)),
                "desc max_bytes: 2000 -> 4096",
            ),
            (
                "desc optional",
                Box::new(|v| v["desc"]["mode"] = json!("optional")),
                "desc: required -> optional",
            ),
            (
                "lower number min",
                Box::new(|v| v["fields"][2]["min"] = json!(-5)),
                "field score: min 0 -> -5",
            ),
            (
                "drop number max",
                Box::new(|v| {
                    v["fields"][2].as_object_mut().unwrap().remove("max");
                }),
                "field score: max 10 -> none",
            ),
            (
                "raise max_items",
                Box::new(|v| v["fields"][3]["max_items"] = json!(8)),
                "field tags: max_items 4 -> 8",
            ),
            (
                "field optional",
                Box::new(|v| v["fields"][0]["required"] = json!(false)),
                "field rationale: required -> optional",
            ),
            (
                "add default",
                Box::new(|v| v["fields"][1]["default"] = json!("proposed")),
                "field status: default changed",
            ),
            (
                "optional slot",
                Box::new(|v| {
                    v["edges"].as_array_mut().unwrap().push(json!({"name":"topics","label":{"mode":"free","default":"about"},"direction":"out","targets":["topic"],"max":2}))
                }),
                "slot topics added",
            ),
            (
                "lower slot min",
                Box::new(|v| v["edges"][0]["min"] = json!(0)),
                "slot basis: min 1 -> 0",
            ),
            (
                "raise slot max",
                Box::new(|v| v["edges"][0]["max"] = json!(8)),
                "slot basis: max 4 -> 8",
            ),
            (
                "add target",
                Box::new(|v| v["edges"][0]["targets"] = json!(["decision", "topic"])),
                "slot basis: target topic added",
            ),
            (
                "exact to free",
                Box::new(|v| v["edges"][1]["label"] = json!({"mode":"free","default":"blocks"})),
                "slot blockers: label exact -> free",
            ),
            (
                "multi_label on",
                Box::new(|v| v["edges"][0]["multi_label"] = json!(true)),
                "slot basis: multi_label on",
            ),
            (
                "instruction",
                Box::new(|v| v["instruction"] = json!("Say why, briefly.")),
                "instruction changed",
            ),
            (
                "extra allow",
                Box::new(|v| v["extra_properties"] = json!("allow")),
                "extra_properties: deny -> allow",
            ),
            (
                "supersedable on",
                Box::new(|v| v["supersedable"] = json!(true)),
                "supersedable: false -> true",
            ),
        ];
        for (name, edit, expect) in allowed {
            let changes = diff(edit).unwrap_or_else(|e| panic!("{name}: refused: {e}"));
            assert!(changes.iter().any(|c| c == expect), "{name}: {changes:?}");
        }
        // Widening a direction to both, on a form where that creates no overlap.
        let one = |dir: &str| {
            FormDef::parse(&json!({"schema":1,"name":"m","edges":[
                {"name":"x","label":{"mode":"exact","value":"one"},"direction":dir,"targets":["topic"],"max":2}]}))
            .unwrap()
        };
        assert_eq!(
            additive_changes(&one("in"), &one("both")).unwrap(),
            vec!["slot x: direction in -> both".to_string()]
        );
        assert!(additive_changes(&one("both"), &one("in"))
            .unwrap_err()
            .0
            .contains("only widen"));
        assert!(additive_changes(&one("in"), &one("out"))
            .unwrap_err()
            .0
            .contains("only widen"));
    }

    #[test]
    fn every_refused_change() {
        let refused: Vec<Case> = vec![
            (
                "remove field",
                Box::new(|v| {
                    v["fields"].as_array_mut().unwrap().remove(3);
                }),
                "field \"tags\" cannot be removed",
            ),
            (
                "rename field",
                Box::new(|v| v["fields"][3]["name"] = json!("labels")),
                "field \"tags\" cannot be removed or renamed",
            ),
            (
                "change type",
                Box::new(|v| v["fields"][0]["type"] = json!("string")),
                "cannot change type",
            ),
            (
                "add required",
                Box::new(|v| {
                    v["fields"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!({"name":"x","type":"string","required":true}))
                }),
                "new field \"x\" cannot be required",
            ),
            (
                "make required",
                Box::new(|v| v["fields"][1]["required"] = json!(true)),
                "cannot become required",
            ),
            (
                "drop enum value",
                Box::new(|v| v["fields"][1]["values"] = json!(["proposed"])),
                "cannot drop an enum value",
            ),
            (
                "lower max_bytes",
                Box::new(|v| v["fields"][0]["max_bytes"] = json!(10)),
                "max_bytes cannot be lowered",
            ),
            (
                "raise number min",
                Box::new(|v| v["fields"][2]["min"] = json!(1)),
                "min cannot be raised",
            ),
            (
                "lower number max",
                Box::new(|v| v["fields"][2]["max"] = json!(9)),
                "max cannot be lowered",
            ),
            (
                "item type",
                Box::new(|v| v["fields"][3]["items"] = json!("integer")),
                "item type",
            ),
            (
                "lower max_items",
                Box::new(|v| v["fields"][3]["max_items"] = json!(2)),
                "max_items cannot be lowered",
            ),
            (
                "lower title",
                Box::new(|v| v["title"]["max_bytes"] = json!(100)),
                "title max_bytes cannot be lowered",
            ),
            (
                "lower desc",
                Box::new(|v| v["desc"]["max_bytes"] = json!(100)),
                "desc max_bytes cannot be lowered",
            ),
            (
                "remove slot",
                Box::new(|v| {
                    v["edges"].as_array_mut().unwrap().remove(1);
                }),
                "edge slot \"blockers\" cannot be removed",
            ),
            (
                "required slot",
                Box::new(|v| {
                    v["edges"].as_array_mut().unwrap().push(json!({"name":"topics","label":{"mode":"free","default":"about"},"direction":"out","targets":["topic"],"min":1,"max":2}))
                }),
                "must have min 0",
            ),
            (
                "raise slot min",
                Box::new(|v| v["edges"][0]["min"] = json!(2)),
                "min cannot be raised",
            ),
            (
                "lower slot max",
                Box::new(|v| v["edges"][0]["max"] = json!(3)),
                "max cannot be lowered",
            ),
            (
                "drop target",
                Box::new(|v| v["edges"][0]["targets"] = json!(["topic"])),
                "cannot drop a target form",
            ),
            (
                "free to exact",
                Box::new(|v| v["edges"][0]["label"] = json!({"mode":"exact","value":"follows"})),
                "from free to exact",
            ),
            (
                "change exact",
                Box::new(|v| v["edges"][1]["label"] = json!({"mode":"exact","value":"stops"})),
                "cannot change its exact label",
            ),
            (
                "rename form",
                Box::new(|v| v["name"] = json!("decision2")),
                "the form name cannot change",
            ),
        ];
        for (name, edit, expect) in refused {
            let err = diff(edit).expect_err(name);
            assert!(err.contains(expect), "{name}: {err}");
            if !err.starts_with("check:") {
                assert!(
                    err.starts_with("form update refused: ")
                        && err.ends_with("needs a new form name"),
                    "{name}: {err}"
                );
            }
        }
        // The reverse direction of allowed changes is refused.
        let old = FormDef::parse(&base()).unwrap();
        let mut v = base();
        v["extra_properties"] = json!("allow");
        v["supersedable"] = json!(true);
        v["edges"][1]["direction"] = json!("both");
        v["edges"][1]["targets"] = json!(["topic"]);
        let wide = FormDef::parse(&v).unwrap();
        let mut back = wide.clone();
        back.extra_properties = old.extra_properties;
        assert!(additive_changes(&wide, &back)
            .unwrap_err()
            .0
            .contains("allow to deny"));
        let mut back = wide.clone();
        back.supersedable = false;
        assert!(additive_changes(&wide, &back)
            .unwrap_err()
            .0
            .contains("supersedable"));
        let mut back = wide.clone();
        back.edges[1].direction = EdgeDir::In;
        assert!(additive_changes(&wide, &back)
            .unwrap_err()
            .0
            .contains("only widen"));
        // Adding a bound where there was none is narrowing.
        let mut unbounded = old.clone();
        unbounded.fields[2].min = None;
        assert!(additive_changes(&unbounded, &old)
            .unwrap_err()
            .0
            .contains("min cannot be raised"));
        let mut multi = old.clone();
        multi.edges[0].multi_label = true;
        assert!(additive_changes(&multi, &old)
            .unwrap_err()
            .0
            .contains("multi_label"));
        let mut retract = old.clone();
        retract.retract = crate::def::RetractRule::Builtin;
        assert!(additive_changes(&old, &retract)
            .unwrap_err()
            .0
            .contains("retract"));
    }
}
