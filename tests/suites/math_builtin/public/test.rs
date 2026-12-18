//! Math methods invoked through owned bytecode and real guest calls.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    Capability, CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value,
    compile,
};
use jillclimb_host::{Local, run};

/// The same program invokes guest numeric hooks in order in each realm.
/// A restricted frame quota can interrupt but cannot change the program.
#[test]
fn numeric_hooks() {
    let trusted = Policy::permissive();
    let source = String::from(include_str!("cases/numeric_hooks.js"));
    let program = run(compile(
        &Local,
        &source,
        CompileOptions::default(),
        &trusted,
    ))
    .unwrap();
    drop(source);
    let mut restricted = trusted.clone();
    restricted.set(Resource::Frames, Limit::Finite(2));
    let realm = Realm::new(&Local, &restricted);
    assert!(matches!(
        run(realm.execute(&program)),
        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
    ));
    for policy in [Policy::default(), trusted] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// A late conversion still runs after NaN. Its throw reaches the
/// original guest caller by identity and suppresses later arguments.
#[test]
fn late_throw() {
    let policy = Policy::default();
    let source = include_str!("cases/late_throw.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// The permissive preset grants no ambient entropy. Guest exception
/// handlers cannot intercept a missing host capability.
#[test]
fn entropy_requires_host() {
    let policy = Policy::permissive();
    let source = include_str!("cases/entropy_requires_host.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert!(matches!(
        run(realm.execute(&program)),
        Err(ExecutionError::Fault(Fault::MissingCapability(
            Capability::Random
        )))
    ));
}
