//! The built-in forms `topic`, `fact`, `claim` and `lesson` (design section 4.4). They are compiled in as
//! the same JSON a custom form uses, are never written to any store, and no tool, CLI or config
//! can change, rename, retire, disable or delete them.

use crate::def::FormDef;
use std::sync::OnceLock;

/// Names no custom form may take: the four built-ins and the old alias `knowledge`.
pub const RESERVED_FORM_NAMES: [&str; 5] = ["topic", "fact", "claim", "lesson", "knowledge"];

const TOPIC: &str = r#"{
  "schema": 1,
  "name": "topic",
  "instruction": "A subject that facts are about. One clear name and a short description; it declares no edges.",
  "title": { "max_bytes": 160 },
  "desc": { "mode": "required", "max_bytes": 4096 },
  "fields": [],
  "extra_properties": "allow",
  "edges": [],
  "hygiene": { "warn_desc_bytes": 1500, "dump_heuristics": true },
  "supersedable": false,
  "retract": "builtin"
}"#;

const FACT: &str = r#"{
  "schema": 1,
  "name": "fact",
  "instruction": "One durable fact or decision. Say it plainly and point it at the topics it is about.",
  "title": { "max_bytes": 160 },
  "desc": { "mode": "required", "max_bytes": 4096 },
  "fields": [],
  "extra_properties": "allow",
  "edges": [
    { "name": "topics", "label": { "mode": "free", "default": "about" }, "direction": "out",
      "targets": ["topic"], "min": 1, "max": 8, "multi_label": false,
      "description": "The topics this fact is about" }
  ],
  "hygiene": { "warn_desc_bytes": 1500, "dump_heuristics": true },
  "supersedable": false,
  "retract": "builtin"
}"#;

const CLAIM: &str = r#"{
  "schema": 1,
  "name": "claim",
  "instruction": "A conclusion that rests on facts. State it and point it at the facts it cites.",
  "title": { "max_bytes": 160 },
  "desc": { "mode": "required", "max_bytes": 4096 },
  "fields": [],
  "extra_properties": "allow",
  "edges": [
    { "name": "facts", "label": { "mode": "free", "default": "cites" }, "direction": "out",
      "targets": ["fact"], "min": 1, "max": 8, "multi_label": false,
      "description": "The facts this claim cites" }
  ],
  "hygiene": { "warn_desc_bytes": 1500, "dump_heuristics": true },
  "supersedable": true,
  "retract": "builtin"
}"#;

const LESSON: &str = r#"{
  "schema": 1,
  "name": "lesson",
  "instruction": "What to do in a situation, learned from what the person had to correct. Title: the lesson in a few words. Desc: what to do, so that it still holds with other tools, models and names. `when`: the situation, recognisable before the mistake. `aim`: what the person really wants with it. `unless`: when it does not apply. `projects`: the projects it is limited to; leave it out when it counts everywhere.",
  "title": { "max_bytes": 160 },
  "desc": { "mode": "required", "max_bytes": 500 },
  "fields": [
    { "name": "when", "type": "text", "required": true, "max_bytes": 240, "description": "The situation, recognisable before the mistake" },
    { "name": "aim", "type": "text", "required": true, "max_bytes": 240, "description": "What the person really wants with it" },
    { "name": "unless", "type": "text", "required": false, "max_bytes": 240, "description": "When it does not apply" },
    { "name": "details", "type": "text", "required": false, "max_bytes": 4096, "description": "Steps, examples, what was tried, pitfalls. A chat reads them only when it opens the lesson, so the rule itself belongs in desc" },
    { "name": "triggers", "type": "list", "items": "string", "max_items": 12, "description": "Phrases of 4 characters to 60 bytes the person writes when the lesson is needed or was just broken; no two lessons share one" },
    { "name": "start", "type": "boolean", "required": false, "description": "True for the few lessons a session starts with; the curator keeps the choice" }
  ],
  "extra_properties": "allow",
  "edges": [
    { "name": "topics", "label": { "mode": "free", "default": "about" }, "direction": "out",
      "targets": ["topic"], "min": 1, "max": 8, "multi_label": false,
      "description": "The topics this lesson is about" }
  ],
  "hygiene": { "warn_desc_bytes": 1500, "dump_heuristics": true },
  "supersedable": false,
  "retract": "builtin"
}"#;

fn parse_builtin(text: &str) -> FormDef {
    let def: FormDef = serde_json::from_str(text).expect("built-in form JSON parses");
    def.check_shape()
        .expect("built-in form passes the shape rules");
    def
}

/// The four built-in forms, in the order topic, fact, claim, lesson.
pub fn builtin_forms() -> &'static [FormDef; 4] {
    static FORMS: OnceLock<[FormDef; 4]> = OnceLock::new();
    FORMS.get_or_init(|| {
        [
            parse_builtin(TOPIC),
            parse_builtin(FACT),
            parse_builtin(CLAIM),
            parse_builtin(LESSON),
        ]
    })
}

/// A built-in form by name. `knowledge` resolves to `fact`, as it does everywhere else.
pub fn builtin_form(name: &str) -> Option<&'static FormDef> {
    let name = if name == "knowledge" { "fact" } else { name };
    builtin_forms().iter().find(|f| f.name == name)
}

pub fn is_builtin(name: &str) -> bool {
    builtin_form(name).is_some()
}

pub fn is_reserved_form_name(name: &str) -> bool {
    RESERVED_FORM_NAMES.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::def::{DescMode, Extra, LabelRule, RetractRule};
    use memb_core::{EdgeDir, Form, MAX_DESC_BYTES, MAX_PARENTS, MAX_TITLE_BYTES, WARN_DESC_BYTES};

    #[test]
    fn the_builtins_match_the_compiled_rules_of_today() {
        for (def, form) in
            builtin_forms()
                .iter()
                .zip([Form::Topic, Form::Fact, Form::Claim, Form::Lesson])
        {
            assert_eq!(serde_json::to_value(form).unwrap(), def.name.as_str());
            assert_eq!(def.title.max_bytes, MAX_TITLE_BYTES);
            assert_eq!(
                (def.desc.mode, def.desc.max_bytes),
                (
                    DescMode::Required,
                    if form == Form::Lesson {
                        memb_core::MAX_LESSON_DESC_BYTES
                    } else {
                        MAX_DESC_BYTES
                    }
                )
            );
            assert_eq!(def.fields.is_empty(), form != Form::Lesson);
            assert_eq!(def.extra_properties, Extra::Allow);
            assert_eq!(def.hygiene.warn_desc_bytes, WARN_DESC_BYTES);
            assert!(def.hygiene.dump_heuristics);
            assert_eq!(def.retract, RetractRule::Builtin);
            // Only claims can be superseded today.
            assert_eq!(def.supersedable, form == Form::Claim);
            match form.default_edge_label() {
                None => assert!(def.edges.is_empty()),
                Some(label) => {
                    assert_eq!(def.edges.len(), 1);
                    let s = &def.edges[0];
                    assert_eq!(
                        s.label,
                        LabelRule::Free {
                            default: label.into()
                        }
                    );
                    assert_eq!(s.direction, EdgeDir::Out);
                    let target = if form == Form::Claim { "fact" } else { "topic" };
                    assert_eq!(s.targets, vec![target.to_string()]);
                    assert_eq!(
                        (s.min, s.max as usize, s.multi_label),
                        (1, MAX_PARENTS, false)
                    );
                }
            }
        }
        assert_eq!(builtin_form("knowledge").unwrap().name, "fact");
        assert!(builtin_form("memo").is_none());
    }

    #[test]
    fn the_builtins_cannot_come_through_the_custom_door() {
        for def in builtin_forms() {
            assert_eq!(
                def.check().unwrap_err().0,
                "built-in forms cannot be changed"
            );
        }
    }
}
