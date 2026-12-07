//! Math methods invoked through owned bytecode and real guest calls.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Capability, CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value,
    compile,
};

/// The same program invokes guest numeric hooks in order in each realm.
/// A restricted frame quota can interrupt but cannot change the program.
#[test]
fn numeric_hooks() {
    let trusted = Policy::permissive();
    let source = String::from(
        r#"
        let order = 0;
        const left = {valueOf: function () { order = 1; return '2'; }};
        const right = {};
        right[Symbol.toPrimitive] = function (hint) {
            if (hint === 'number') order = order * 10 + 2;
            return Math.floor(3.9);
        };
        Math.pow(left,right) === 8 && order === 12
    "#,
    );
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
    let source = r#"
        const error = {};
        let count = 0;
        const a = {valueOf: function () { count++; throw error; }};
        const b = {valueOf: function () { count++; return 42; }};
        let caught = false;
        try { Math.max(NaN, a, b); } catch (e) { caught = e === error; }
        caught && count === 1
    "#;
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// The permissive preset grants no ambient entropy. Guest exception
/// handlers cannot intercept a missing host capability.
#[test]
fn entropy_requires_host() {
    let policy = Policy::permissive();
    let source = "try { Math.random() } catch (e) { 0 }";
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert!(matches!(
        run(realm.execute(&program)),
        Err(ExecutionError::Fault(Fault::MissingCapability(
            Capability::Random
        )))
    ));
}
