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
