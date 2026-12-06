//! Module execution through the public compiler and realm.
#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{
    Capability, CompileOptions, ErrorKind, ExecutionError, Fault, Goal, Limit, Policy, Program,
    Realm, Resource, Value, compile,
};

fn program(source: &str, goal: Goal) -> Program<Vec<u8>> {
    let options = CompileOptions {
        goal,
        strict: false,
    };
    run(compile(&Local, source, options, &Policy::default())).unwrap()
}

fn script(realm: &Realm<'_, Local>, source: &str) -> Value {
    run(realm.execute(&program(source, Goal::Script))).unwrap()
}

/// A module binds undefined this and hoists its functions and vars into a
/// fresh environment. Captured locals outlive the caller's compiled buffer.
#[test]
fn standalone() {
    let realm = Realm::new(&Local, &Policy::default());
    script(&realm, "let value=99; let saved;");
    let source = "
        if (this !== undefined || (() => this)() !== undefined) throw 1;
        saved = step;
        if (value !== undefined) throw 2;
        { var value = 40; } var value;
        export function step() { return ++value; }
        export { value as current };
        123;
    ";
    assert_eq!(
        run(realm.execute(&program(source, Goal::Module))).unwrap(),
        Value::Undefined
    );
    assert_eq!(script(&realm, "saved()"), Value::Number(41.0));
    assert_eq!(script(&realm, "saved()"), Value::Number(42.0));
    assert_eq!(script(&realm, "value"), Value::Number(99.0));
}

/// The temporal dead zone, const and strict stores apply during evaluation.
/// A guest exception does not retire the realm.
#[test]
fn lexical_errors() {
    let realm = Realm::new(&Local, &Policy::default());
    for (source, expected) in [
        ("typeof value; export let value=1;", ErrorKind::Reference),
        ("export const value=1; value=2;", ErrorKind::Type),
        ("absent=1; export default 0;", ErrorKind::Reference),
    ] {
        let Err(ExecutionError::Exception(value)) =
            run(realm.execute(&program(source, Goal::Module)))
        else {
            panic!("expected guest error for {source}");
        };
        assert_eq!(realm.error_kind(value).unwrap(), Some(expected));
    }
    assert_eq!(script(&realm, "4+5"), Value::Number(9.0));
}

/// Compiled requests grant no authority. Missing loaders are reported
/// before evaluation or module retention under either policy preset.
#[test]
fn deny_requests() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Modules, Limit::Finite(1));
        let realm = Realm::new(&Local, &policy);
        for source in ["throw 1; import 'x';", "export * from './dep';"] {
            let result = run(realm.execute(&program(source, Goal::Module)));
            assert!(matches!(
                result,
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::ModuleLoader
                )))
            ));
        }
        assert_eq!(
            run(realm.execute(&program("export default 42;", Goal::Module))).unwrap(),
            Value::Undefined
        );
    }
}

/// Reusing one immutable program creates fresh bindings, with retention
/// bounded cumulatively in each independent realm.
#[test]
fn module_limits() {
    let value = program("export const answer = 42;", Goal::Module);
    for max in 0..=2 {
        let mut policy = Policy::permissive();
        policy.set(Resource::Modules, Limit::Finite(max));
        let realm = Realm::new(&Local, &policy);
        for _ in 0..max {
            assert_eq!(run(realm.execute(&value)).unwrap(), Value::Undefined);
        }
        assert!(matches!(
            run(realm.execute(&value)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Modules)))
        ));
    }
}

/// Local instantiation and calls work on the project's small native stack.
#[test]
fn bounded_stack() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(standalone)
        .unwrap()
        .join()
        .unwrap();
}
