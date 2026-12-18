//! Buffer observations through the public compiler and execution entry points.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, ErrorKind, ExecutionError, Policy, Pristine, Realm, Value, compile,
};
use jillclimb_host::{Local, run};

/// Reused code keeps each realm's storage independent. View aliases survive
/// across top-level evaluations without retaining the original source.
#[test]
fn shared_program_independent_buffers() {
    let policy = Policy::default();
    let options = CompileOptions::default();
    let source = String::from(include_str!(
        "view_cases/shared_program_independent_buffers.js"
    ));
    let program = run(compile(&Local, &source, options, &policy)).unwrap();
    drop(source);
    let pristine = run(Pristine::new(&Local, &policy)).unwrap();
    let a = Realm::from_template(&Local, &policy, &pristine);
    let b = Realm::from_template(&Local, &policy, &pristine);
    for realm in [&a, &b] {
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(0.0));
    }
    let write = run(compile(
        &Local,
        include_str!("view_cases/shared_program_independent_buffers_2.js"),
        options,
        &policy,
    ))
    .unwrap();
    let read = run(compile(
        &Local,
        include_str!("view_cases/shared_program_independent_buffers_3.js"),
        options,
        &policy,
    ))
    .unwrap();
    assert_eq!(run(a.execute(&write)).unwrap(), Value::Number(3.0));
    assert_eq!(run(a.execute(&read)).unwrap(), Value::Number(67_305_985.0));
    assert_eq!(run(b.execute(&read)).unwrap(), Value::Number(0.0));
}

/// `BigInt` views reduce writes modulo 2^64 and intern read results in the
/// active realm. Ordinary and shared views use the same primitive conversion.
#[test]
fn script_values() {
    let policy = Policy::default();
    for source in [
        include_str!("view_cases/script_values.js"),
        include_str!("view_cases/script_values_2.js"),
        include_str!("view_cases/script_values_3.js"),
        include_str!("view_cases/script_values_4.js"),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy))
            .unwrap_or_else(|e| panic!("{source} {e:?}"));
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source} {e:?}")),
            Value::Boolean(true),
            "{source}"
        );
    }
}

/// Bounds and type errors are guest exceptions. A rejected write leaves a
/// previously shared byte range intact.
#[test]
fn rejected_writes() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    for (source, kind) in [
        (
            include_str!("view_cases/rejected_writes.js"),
            ErrorKind::Range,
        ),
        (
            include_str!("view_cases/rejected_writes_2.js"),
            ErrorKind::Type,
        ),
        (
            include_str!("view_cases/rejected_writes_3.js"),
            ErrorKind::Range,
        ),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let Err(ExecutionError::Exception(value)) = run(realm.execute(&program)) else {
            panic!("{source}")
        };
        assert_eq!(realm.error_kind(value).unwrap(), Some(kind));
    }
    let program = run(compile(
        &Local,
        include_str!("view_cases/rejected_writes_4.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(0.0));
}

/// Real interpreter entry, buffer allocation, integer conversion and view
/// construction fit on a small native stack with either policy.
#[test]
fn bounded_stack() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            for policy in [Policy::default(), Policy::permissive()] {
                let source = include_str!("view_cases/bounded_stack.js");
                let program =
                    run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
                let realm = Realm::new(&Local, &policy);
                assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}
