#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

/// A program owns its inputs. Running it in a second realm neither consumes
/// the program nor shares the first realm's fuel budget.
#[test]
fn compile_once_run_twice() {
    let policy = Policy::default();
    let source = String::from("1 + 2 * 3;");
    let program = run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
    drop(source);
    let first = Realm::new(&Local, &policy);
    let mut restricted = Policy::permissive();
    restricted.set(Resource::Fuel, Limit::Finite(0));
    let second = Realm::new(&Local, &restricted);
    assert_eq!(run(first.execute(&program)).unwrap(), Value::Number(7.0));
    assert!(matches!(
        run(second.execute(&program)),
        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
    ));
    assert_eq!(run(first.execute(&program)).unwrap(), Value::Number(7.0));
}

/// Literal decoding retains lone UTF-16 surrogates. Inspecting a returned
/// string keeps reentrant guest execution out of the realm.
#[test]
fn string_read_excludes_execution() {
    let policy = Policy::default();
    let source = r"'\ud800\u{1f600}'";
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let template = run(jillclimb::Pristine::new(&Local, &policy)).unwrap();
    let realm = Realm::from_template(&Local, &policy, &template);
    let Value::String(id) = run(realm.execute(&program)).unwrap() else {
        panic!("expected string");
    };
    realm
        .with_string(id, |units| {
            assert_eq!(units, [0xd800, 0xd83d, 0xde00]);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Busy)
            ));
        })
        .unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::String(id));
}
