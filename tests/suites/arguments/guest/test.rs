//! Arguments through the public compiler and asynchronous evaluator.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Policy, Pristine, Realm, Value, compile};
use jillclimb_host::{Local, run};

/// Simple sloppy formals share writes with their own surviving indices.
/// Strict, default, and rest parameters never acquire that alias.
#[test]
fn parameter_environments() {
    let policy = Policy::default();
    let template = run(Pristine::new(&Local, &policy)).unwrap();
    for (source, expected) in [
        (include_str!("cases/parameter_environments.js"), 21),
        (include_str!("cases/parameter_environments_2.js"), 1),
        (include_str!("cases/parameter_environments_3.raw.js"), 8),
        (include_str!("cases/parameter_environments_4.js"), 2),
        (include_str!("cases/parameter_environments_5.js"), 10),
        (include_str!("cases/parameter_environments_6.js"), 2),
        (include_str!("cases/parameter_environments_7.js"), 3),
        (include_str!("cases/parameter_environments_8.js"), 9),
        (include_str!("cases/parameter_environments_9.js"), 7),
        (include_str!("cases/parameter_environments_10.js"), 3),
        (include_str!("cases/parameter_environments_11.js"), 2),
        (include_str!("cases/parameter_environments_12.js"), 1),
        (include_str!("cases/parameter_environments_13.js"), 8),
        (include_str!("cases/parameter_environments_14.js"), 6),
        (include_str!("cases/parameter_environments_15.js"), 2),
        (include_str!("cases/parameter_environments_16.js"), 6),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let realm = Realm::from_template(&Local, &policy, &template);
        assert_eq!(
            run(realm.execute(&program))
                .unwrap_or_else(|error| panic!("{source} failed with {error}")),
            Value::Number(f64::from(expected)),
            "{source}"
        );
    }
}

/// A saved arguments object aliases a closure after its frame has returned.
/// A second realm running the same program keeps an independent copy.
#[test]
fn captured_parameter_across_evaluations() {
    let policy = Policy::default();
    let source = include_str!("cases/captured_parameter_across_evaluations.js");
    let start = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let left = Realm::new(&Local, &policy);
    let right = Realm::new(&Local, &policy);
    for realm in [&left, &right] {
        assert_eq!(run(realm.execute(&start)).unwrap(), Value::Boolean(true));
    }
    drop(start);
    let write = run(compile(
        &Local,
        include_str!("cases/captured_parameter_across_evaluations_2.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    run(left.execute(&write)).unwrap();
    let read = run(compile(
        &Local,
        include_str!("cases/captured_parameter_across_evaluations_3.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(run(left.execute(&read)).unwrap(), Value::Number(5.0));
    assert_eq!(run(right.execute(&read)).unwrap(), Value::Number(1.0));
}
