//! Nested calls between buffer built-ins and guest code.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

/// An option getter and an atomic operand can call each other through
/// guest code. Resumption reads current bytes in the original realm.
#[test]
fn nested_getters_and_operands() {
    let source = include_str!("cases/nested_getters_and_operands.js");
    for policy in [Policy::default(), Policy::permissive()] {
        let script = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&script)).unwrap(), Value::Boolean(true));
    }
}
