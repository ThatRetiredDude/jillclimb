#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, ExecutionError, Limit, Policy, Realm, Resource, Value, compile};
use jillclimb_host::{Local, run};

/// A program owns its inputs. Running it in a second realm neither consumes
/// the program nor shares the first realm's fuel budget.
#[test]
fn compile_once_run_twice() {
    let policy = Policy::default();
    let source = String::from(include_str!("example_cases/compile_once_run_twice.js"));
    let program = run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
    drop(source);
    let first = Realm::new(&Local, &policy);
    let mut restricted = Policy::permissive();
    restricted.set(Resource::Fuel, Limit::Finite(0));
    let second = Realm::new(&Local, &restricted);
    assert_eq!(run(first.execute(&program)).unwrap(), Value::Number(7.0));
    let mut task = std::pin::pin!(second.execute(&program));
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(task.as_mut().poll(&mut cx).is_pending());
    assert_eq!(run(first.execute(&program)).unwrap(), Value::Number(7.0));
}

/// Literal decoding retains lone UTF-16 surrogates. Inspecting a returned
/// string keeps reentrant guest execution out of the realm.
#[test]
fn string_read_excludes_execution() {
    let policy = Policy::default();
    let source = include_str!("example_cases/string_read_excludes_execution.js");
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

/// JSON input is strictly decoded data. Errors in either encoding or grammar
/// produce intrinsic exceptions without poisoning subsequent requests.
#[test]
fn decode_json_data() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    for bytes in [b"\"\xff\"".as_slice(), b"1 + 2", b"["] {
        let Err(ExecutionError::Exception(value)) = run(realm.parse_json(bytes)) else {
            panic!("expected a JSON exception");
        };
        assert_eq!(
            realm.error_kind(value).unwrap(),
            Some(jillclimb::ErrorKind::Syntax)
        );
    }
    assert_eq!(run(realm.parse_json(b"1.25")).unwrap(), Value::Number(1.25));
    let Value::String(id) = run(realm.parse_json(br#""\udfff""#)).unwrap() else {
        panic!("expected JSON string");
    };
    realm
        .with_string(id, |units| assert_eq!(units, [0xdfff]))
        .unwrap();
}

/// Globals survive evaluation. Lexical bindings remain local to each realm
/// and loop iterations evaluate against the current scope.
#[test]
fn lexical_loop_and_globals() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let initialize = run(compile(
        &Local,
        include_str!("example_cases/lexical_loop_and_globals.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let read = run(compile(
        &Local,
        include_str!("example_cases/read_sum.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(run(realm.execute(&initialize)).unwrap(), Value::Number(6.0));
    assert_eq!(run(realm.execute(&read)).unwrap(), Value::Number(6.0));
    let fresh = Realm::new(&Local, &policy);
    let Err(ExecutionError::Exception(error)) = run(fresh.execute(&read)) else {
        panic!("missing reference failure")
    };
    assert_eq!(
        fresh.error_kind(error).unwrap(),
        Some(jillclimb::ErrorKind::Reference)
    );
}
