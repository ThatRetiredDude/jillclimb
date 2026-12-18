//! Observable effects when collecting arguments for a function call.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

fn check(source: &str) {
    let policy = Policy::default();
    for strict in [false, true] {
        let options = CompileOptions {
            strict,
            ..CompileOptions::default()
        };
        let code = run(compile(&Local, source, options, &policy)).unwrap();
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    }
}

/// Spreading arguments obtains the iterator method exactly once.
#[test]
fn spread_reads_method_once() {
    check(include_str!(
        "argument_order_cases/spread_reads_method_once.js"
    ));
}

/// Both forms of apply reject a non-callable before observing the argument
/// list. With a callable target the length getter's exception must propagate.
#[test]
fn apply_checks_target_before_length() {
    check(include_str!(
        "argument_order_cases/apply_checks_target_before_length.js"
    ));
}

/// Calling a primitive reports a fresh intrinsic error after evaluating
/// the arguments, without disclosing the callee or reading it again.
#[test]
fn primitive_callee_after_arguments() {
    check(include_str!(
        "argument_order_cases/primitive_callee_after_arguments.js"
    ));
}
