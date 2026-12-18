//! Public execution regressions for function declaration instantiation.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, ErrorKind, ExecutionError, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

fn value(source: &str) -> Value {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy))
        .unwrap_or_else(|error| panic!("compiling {source} failed with {error}"));
    let realm = Realm::new(&Local, &policy);
    run(realm.execute(&program))
        .unwrap_or_else(|error| panic!("executing {source} failed with {error}"))
}

/// Defaults capture parameter cells. Overlapping body variables initially
/// copy their values and subsequent writes change only the body cells.
#[test]
fn parameter_closures() {
    for directive in ["", include_str!("execute_cases/parameter_closures.js")] {
        let source = format!(
            include_str!("execute_cases/parameter_closures.js.in"),
            directive = directive
        );
        assert_eq!(value(&source), Value::Number(12.0));
    }
    assert_eq!(
        value(include_str!("execute_cases/parameter_closures_2.js")),
        Value::Number(93.0)
    );
    assert_eq!(
        value(include_str!("execute_cases/parameter_closures_3.js")),
        Value::Number(4.0)
    );
}

/// A repeated name takes the last value even if the final argument is
/// absent. Pattern parameters and rest values can also share a body variable.
#[test]
fn shared_parameters() {
    assert_eq!(
        value(include_str!("execute_cases/shared_parameters.js")),
        Value::Undefined
    );
    assert_eq!(
        value(include_str!("execute_cases/shared_parameters_2.js")),
        Value::Number(5.0)
    );
}

/// The last hoisted definition wins. Parameter captures retain their value
/// and a block function cannot overwrite a formal through Annex B.
#[test]
fn replaced_functions() {
    let source = include_str!("execute_cases/replaced_functions.js");
    assert_eq!(value(source), Value::Number(9.0));
}

/// Hoisted functions capture body lexicals. A caught exception restores
/// the body's environment, including its parameters and variables.
#[test]
fn captured_body_lexicals() {
    let source = include_str!("execute_cases/captured_body_lexicals.js");
    assert_eq!(value(source), Value::Number(10.0));
}

/// An initializer cannot read a later parameter before its binding is
/// initialized, even when a global of the same name exists.
#[test]
fn parameter_temporal_dead_zone() {
    let source = include_str!("execute_cases/parameter_temporal_dead_zone.js");
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    let Err(ExecutionError::Exception(error)) = run(realm.execute(&program)) else {
        panic!("missing parameter reference error");
    };
    assert_eq!(realm.error_kind(error).unwrap(), Some(ErrorKind::Reference));
}

/// A parameter with no body declaration stays visible through its
/// original cell, including to closures constructed by later defaults.
#[test]
fn writes_reach_parameter_captures() {
    for prefix in ["", include_str!("execute_cases/parameter_closures.js")] {
        let source = format!(
            include_str!("execute_cases/writes_reach_parameter_captures.js.in"),
            prefix = prefix
        );
        assert_eq!(value(&source), Value::Number(2.0));
    }
}

/// A grouped class default has its inferred name before static initialization
/// and captures the mutable parameter. Only the explicit function name binds.
#[test]
fn inferred_names_and_inner_bindings() {
    let source = include_str!("execute_cases/inferred_names_and_inner_bindings.raw.js");
    assert_eq!(value(source), Value::Boolean(true));
}

/// A computed property uses one converted key for both naming and storage.
/// Static fields can observe the inferred name and then replace it.
#[test]
fn computed_class_name() {
    let source = include_str!("execute_cases/computed_class_name.js");
    assert_eq!(value(source), Value::Boolean(true));
}

/// Grouping an assignment target prevents name inference. Looking up the
/// descriptor cannot supply a name to a function nested in a compound RHS.
#[test]
fn anonymous_assignment_values() {
    let source = include_str!("execute_cases/anonymous_assignment_values.raw.js");
    assert_eq!(value(source), Value::Boolean(true));
}
