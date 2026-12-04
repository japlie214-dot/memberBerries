//! Form names: the three built-in forms and custom forms (T062 P3). The bound on the table of
//! interned names is tested in `form_names_bound.rs`, a program of its own.
use memb_core::{is_form_name, CustomForm, Form};

#[test]
fn built_in_names_resolve_and_knowledge_is_fact() {
    assert_eq!(Form::from_name("topic").unwrap(), Form::Topic);
    assert_eq!(Form::from_name("fact").unwrap(), Form::Fact);
    assert_eq!(Form::from_name("knowledge").unwrap(), Form::Fact);
    assert_eq!(Form::from_name("claim").unwrap(), Form::Claim);
    for f in [Form::Topic, Form::Fact, Form::Claim] {
        assert!(f.is_builtin());
        assert_eq!(Form::from_name(f.name()).unwrap(), f);
    }
}

#[test]
fn a_custom_name_follows_the_form_name_rule_and_never_shadows_a_built_in() {
    for good in ["decision", "a", "my-form_2", &"a".repeat(32)] {
        assert!(is_form_name(good), "{good}");
        let f = Form::from_name(good).unwrap();
        assert!(!f.is_builtin());
        assert_eq!(f.name(), good);
    }
    for bad in [
        "",
        "Decision",
        "2d",
        "-d",
        "_d",
        "a b",
        "a/b",
        "a.b",
        "d\u{e9}",
        &"a".repeat(33),
    ] {
        assert!(!is_form_name(bad), "{bad:?}");
        assert!(Form::from_name(bad).is_err(), "{bad:?}");
    }
    // The reserved names are the built-ins, never a custom form.
    assert!(
        CustomForm::new("topic").is_err()
            && CustomForm::new("fact").is_err()
            && CustomForm::new("claim").is_err()
            && CustomForm::new("knowledge").is_err()
    );
}

#[test]
fn custom_forms_are_copy_equal_by_name_and_serialize_as_their_name() {
    let a = Form::from_name("decision").unwrap();
    let b = Form::from_name("decision").unwrap();
    let c = Form::from_name("other").unwrap();
    assert_eq!(a, b);
    assert_ne!(a, c);
    assert_ne!(a, Form::Fact);
    let copy = a; // Form stays Copy
    assert_eq!(copy, a);
    assert_eq!(serde_json::to_string(&a).unwrap(), "\"decision\"");
    assert_eq!(serde_json::from_str::<Form>("\"decision\"").unwrap(), a);
    assert_eq!(
        serde_json::from_str::<Form>("\"knowledge\"").unwrap(),
        Form::Fact
    );
    assert_eq!(serde_json::to_string(&Form::Fact).unwrap(), "\"fact\"");
    let err = serde_json::from_str::<Form>("\"Not A Name\"")
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("unknown form") && !err.contains("Not A Name"),
        "{err}"
    );
    assert!(serde_json::from_str::<Form>("7").is_err());
}
