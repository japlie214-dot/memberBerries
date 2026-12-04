//! The table of interned custom form names is bounded (T062 P3). This file is a test program of
//! its own, so filling the table cannot disturb any other test.
use memb_core::{Form, MAX_INTERNED_FORMS};

#[test]
fn the_table_of_names_is_bounded_and_a_name_in_it_still_resolves() {
    let first = Form::from_name("bound0").unwrap();
    let mut accepted = 1usize;
    let mut refused = 0usize;
    for i in 1..MAX_INTERNED_FORMS + 20 {
        match Form::from_name(&format!("bound{i}")) {
            Ok(_) => accepted += 1,
            Err(e) => {
                refused += 1;
                assert_eq!(e.to_string(), "too many distinct form names");
            }
        }
    }
    assert_eq!(accepted, MAX_INTERNED_FORMS);
    assert_eq!(refused, 20);
    assert_eq!(
        Form::from_name("bound0").unwrap(),
        first,
        "a name already in the table resolves when it is full"
    );
    assert!(Form::from_name("brand-new").is_err());
}
