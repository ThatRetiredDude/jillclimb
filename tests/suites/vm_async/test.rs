//! Promise job order and async guest calls through the public API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, ValueHandle,
    compile,
};
use jillclimb_host::{Local, run};

fn execute(realm: &Realm<'_, Local>, source: &str) -> Value {
    execute_value(realm, source).raw()
}

fn execute_value(realm: &Realm<'_, Local>, source: &str) -> ValueHandle {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    run(realm.execute_value(&program)).unwrap_or_else(|err| panic!("{source} {err:?}"))
}

/// The caller receives a promise at the first await. Resuming a ready
/// operand and calling then are distinct, embedder-scheduled jobs.
#[test]
fn returned_promise() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        execute(&realm, include_str!("cases/returned_promise.js")),
        Value::Number(1.0)
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(
        execute(&realm, include_str!("cases/read_n.js")),
        Value::Number(2.0)
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(
        execute(&realm, include_str!("cases/read_n.js")),
        Value::Number(42.0)
    );
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Initialization and immediate body throws reject the returned promise
/// without throwing into the script that invoked the async function.
#[test]
fn rejected_calls() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        execute(&realm, include_str!("cases/rejected_calls.js")),
        Value::Number(0.0)
    );
    for expected in [1.0, 12.0] {
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(
            execute(&realm, include_str!("cases/read_result.js")),
            Value::Number(expected)
        );
    }
    assert!(!run(realm.run_next_job()).unwrap());
}

/// An awaited rejection reaches the enclosing catch. The pending return
/// then survives a second suspension in finally.
#[test]
fn awaited_finalizer() {
    let realm = Realm::new(&Local, &Policy::default());
    execute(&realm, include_str!("cases/awaited_finalizer.js"));
    for expected in [1.0, 12.0, 123.0] {
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(
            execute(&realm, include_str!("cases/read_n.js")),
            Value::Number(expected)
        );
    }
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Await uses intrinsic Promise operations, ignoring public resolve and
/// then properties on the matching intrinsic promise.
#[test]
fn intrinsic_reactions() {
    let realm = Realm::new(&Local, &Policy::default());
    execute(&realm, include_str!("cases/intrinsic_reactions.js"));
    for expected in [19.0, 42.0] {
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(
            execute(&realm, include_str!("cases/read_v.js")),
            Value::Number(expected)
        );
    }
    assert!(!run(realm.run_next_job()).unwrap());
}

/// A thenable is read before suspension, called by its adoption job,
/// and the resumed guest sees the first settlement only.
#[test]
fn thenable_assimilation() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        execute(&realm, include_str!("cases/thenable_assimilation.js")),
        Value::Number(1.0)
    );
    for expected in [2.0, 42.0] {
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(
            execute(&realm, include_str!("cases/read_v.js")),
            Value::Number(expected)
        );
    }
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Separate retained activations and Promise jobs preserve the async
/// arrow's enclosing method receiver and captured parameter.
#[test]
fn async_lexical_receiver() {
    let realm = Realm::new(&Local, &Policy::default());
    execute(&realm, include_str!("cases/async_lexical_receiver.js"));
    for _ in 0..3 {
        assert!(run(realm.run_next_job()).unwrap());
    }
    assert!(!run(realm.run_next_job()).unwrap());
    assert_eq!(
        execute(&realm, include_str!("cases/read_v.js")),
        Value::Number(42.0)
    );
}

/// A ready operand requires a queued job even if the returned promise
/// is ignored. The guest cannot catch exhaustion in either preset.
#[test]
fn job_quota() {
    let source = include_str!("cases/job_quota.js");
    for mut policy in [Policy::default(), Policy::permissive()] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        policy.set(Resource::Jobs, Limit::Finite(0));
        let realm = Realm::new(&Local, &policy);
        assert!(matches!(
            run(realm.execute(&program)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Jobs)))
        ));
        policy.set(Resource::Jobs, Limit::Finite(1));
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(&program)).unwrap();
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(
            execute(&realm, include_str!("cases/read_n.js")),
            Value::Number(7.0)
        );
    }
}

/// Each async function parks on its own promise. Nested activation and
/// later FIFO job delivery consume no recursive native stack frames.
#[test]
fn deep_async_calls() {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let realm = Realm::new(&Local, &Policy::permissive());
            execute(&realm, include_str!("cases/deep_async_calls.js"));
            for _ in 0..257 {
                assert!(run(realm.run_next_job()).unwrap());
            }
            assert!(!run(realm.run_next_job()).unwrap());
            assert_eq!(
                execute(&realm, include_str!("cases/read_n.js")),
                Value::Number(256.0)
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A throwing constructor getter on a branded promise fails during
/// `PromiseResolve`. The guest catches it before yielding to the caller.
#[test]
fn abrupt_promise_resolve() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        execute(&realm, include_str!("cases/abrupt_promise_resolve.js")),
        Value::Number(40.0)
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert!(!run(realm.run_next_job()).unwrap());
    assert_eq!(
        execute(&realm, include_str!("cases/read_seen.js")),
        Value::Number(42.0)
    );
}

/// Independent callers await one initially dormant promise. Settlement
/// must resume both retained frames in registration order.
#[test]
fn dormant_reactions() {
    let realm = Realm::new(&Local, &Policy::default());
    let Some(f) = execute_value(&realm, include_str!("cases/dormant_reactions.js")).object() else {
        panic!("missing async function")
    };
    for n in [3.0, 1.0] {
        assert!(matches!(
            run(realm.call(f, ValueHandle::Undefined, &[ValueHandle::Number(n)]))
                .unwrap()
                .raw(),
            Value::Object(_)
        ));
    }
    assert!(!run(realm.run_next_job()).unwrap());
    execute(&realm, include_str!("cases/dormant_reactions_2.js"));
    for n in [4.0, 42.0] {
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(
            execute(&realm, include_str!("cases/read_seen.js")),
            Value::Number(n)
        );
    }
    assert!(!run(realm.run_next_job()).unwrap());
}
