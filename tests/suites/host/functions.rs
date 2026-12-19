//! Evaluate retained functions and jobs through the embedding interface.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::time::Duration;

use jillclimb::{
    CompileError, CompileOptions, ExecutionError, Fault, JsonModule, JsonModuleError, Limit,
    Policy, Realm, Resource, TextModule, Value, ValueHandle, compile,
};
use jillclimb_host::{Deadline, JsonScratch, Local, conformance_policy, run};

fn eval(realm: &Realm<'_, Local>, source: &str) -> Value {
    eval_value(realm, source).raw()
}

fn eval_value(realm: &Realm<'_, Local>, source: &str) -> ValueHandle {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|error| panic!("cannot compile {source}: {error}"));
    run(realm.execute_value(&program))
        .unwrap_or_else(|error| panic!("cannot execute {source}: {error}"))
}

/// Captures and code outlive both the host's program and its source. Later
/// scripts can call the same function and see its updated private bindings.
#[test]
fn retained_closures() {
    let realm = Realm::new(&Local, &Policy::default());
    let Some(inc) =
        eval_value(&realm, include_str!("functions_cases/retained_closures.js")).object()
    else {
        panic!("expected function")
    };
    assert_eq!(
        run(realm.call(inc, ValueHandle::Undefined, &[ValueHandle::Number(3.0)]))
            .unwrap()
            .raw(),
        Value::Number(5.0)
    );
    assert_eq!(
        eval(
            &realm,
            include_str!("functions_cases/retained_closures_2.js")
        ),
        Value::Number(9.0)
    );
    assert_eq!(
        eval(
            &realm,
            include_str!("functions_cases/retained_closures_3.js")
        ),
        Value::Number(58.0)
    );
}

/// Constructor calls, rest parameters, and method receivers use the new
/// frame's bindings. A primitive return preserves the constructed receiver.
#[test]
fn receivers_and_constructors() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(
            &realm,
            include_str!("functions_cases/receivers_and_constructors.js")
        ),
        Value::Number(8.0)
    );
}

/// An exception can cross functions in different programs. Handlers retain
/// the position of the pending call and execute finally blocks in order.
#[test]
fn cross_program_unwind() {
    let realm = Realm::new(&Local, &Policy::default());
    eval(
        &realm,
        include_str!("functions_cases/cross_program_unwind.js"),
    );
    assert_eq!(
        eval(
            &realm,
            include_str!("functions_cases/cross_program_unwind_2.js")
        ),
        Value::Number(16.0)
    );
}

/// Exceeding a frame quota bypasses all guest catches. A suspended caller's
/// lexical state cannot leak out of a realm retired by a terminal fault.
#[test]
fn guest_frame_limit() {
    let mut policy = Policy::permissive();
    policy.set(Resource::Frames, Limit::Finite(4));
    let realm = Realm::new(&Local, &policy);
    let program = run(compile(
        &Local,
        include_str!("functions_cases/guest_frame_limit.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert!(matches!(
        run(realm.execute(&program)),
        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
    ));
    assert!(matches!(
        run(realm.execute(&program)),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
}

/// Promise executors run synchronously. Jobs wait for explicit host
/// scheduling, share closures across evaluations, and run in FIFO order.
#[test]
fn promise_jobs() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(&realm, include_str!("functions_cases/promise_jobs.js")),
        Value::Number(1.0)
    );
    for n in [12.0, 123.0, 1234.0] {
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(
            eval(&realm, include_str!("functions_cases/promise_jobs_2.js")),
            Value::Number(n)
        );
    }
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Rejected promises and thenable adoption preserve guest exception
/// identity and ignore subsequent attempts to settle the same promise.
#[test]
fn promise_rejection() {
    let realm = Realm::new(&Local, &Policy::default());
    eval(&realm, include_str!("functions_cases/promise_rejection.js"));
    assert!(run(realm.run_next_job()).unwrap());
    assert!(run(realm.run_next_job()).unwrap());
    assert!(!run(realm.run_next_job()).unwrap());
    assert_eq!(
        eval(
            &realm,
            include_str!("functions_cases/promise_rejection_2.js")
        ),
        Value::Boolean(true)
    );
}

/// Native forwarding can enter another native function and resume a guest
/// without losing the receiver or reading beyond the argument window.
#[test]
fn forwarded_call() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(&realm, include_str!("functions_cases/forwarded_call.js")),
        Value::Number(34.0)
    );
}

/// A guest throw through a native array callback keeps its identity.
/// Mutations and early exits occur in index order, including nested calls.
#[test]
fn native_callbacks() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(&realm, include_str!("functions_cases/native_callbacks.js")),
        Value::Number(123.0)
    );
}

/// A copied deadline cannot renew time or disguise cancelled dependency
/// compilation as a syntax error. Scored requests have no default deadline.
#[test]
fn compiler_deadlines() {
    let policy = conformance_policy();
    let original = Deadline::new(Duration::ZERO);
    let child = original;
    assert!(original.expired());
    assert_eq!(child.remaining(), Some(Duration::ZERO));
    let options = CompileOptions::default();
    assert!(matches!(
        run(compile(
            &child,
            include_str!("functions_cases/compiler_deadlines.raw.js"),
            options,
            &policy
        )),
        Err(CompileError::Fault(Fault::Cancelled))
    ));
    assert!(matches!(
        run(TextModule::new("value").compile(&child, &policy)),
        Err(Fault::Cancelled)
    ));
    assert!(matches!(
        run(JsonModule::new("{").compile(&child, &JsonScratch, &policy)),
        Err(JsonModuleError::Fault(Fault::Cancelled))
    ));

    let fresh = Deadline::default();
    assert_eq!(fresh.remaining(), None);
    assert!(matches!(
        run(compile(
            &fresh,
            include_str!("functions_cases/compiler_deadlines.raw.js"),
            options,
            &policy
        )),
        Err(CompileError::Syntax { .. })
    ));
    let code = run(compile(
        &fresh,
        include_str!("functions_cases/compiler_deadlines_2.js"),
        options,
        &policy,
    ))
    .unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&code)).unwrap(), Value::Number(42.0));
}
