//! Async generator operations through the embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};

fn execute(realm: &Realm<'_, Local>, source: &str) -> Value {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|err| panic!("{source} {err:?}"));
    run(realm.execute(&code)).unwrap_or_else(|err| panic!("{source} {err:?}"))
}

fn jobs(realm: &Realm<'_, Local>, count: usize) {
    for i in 0..count {
        assert!(
            run(realm.run_next_job()).unwrap(),
            "missing job {i}/{count}"
        );
    }
    assert!(
        !run(realm.run_next_job()).unwrap(),
        "extra job after {count}"
    );
}

/// The generator owns a suspended frame. Its first request and its
/// return expression produce separate promise jobs and result objects.
#[test]
fn suspended_generator() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            execute(&realm, include_str!("cases/suspended_generator.js")),
            Value::Boolean(true)
        );
        assert_eq!(
            execute(&realm, include_str!("cases/suspended_generator_2.js")),
            Value::Number(1.0)
        );
        jobs(&realm, 2);
        assert_eq!(
            execute(&realm, include_str!("cases/suspended_generator_3.js")),
            Value::Number(2.0)
        );
        jobs(&realm, 2);
        assert_eq!(
            execute(&realm, include_str!("cases/read_n.js")),
            Value::Number(42.0)
        );
        execute(&realm, include_str!("cases/suspended_generator_4.js"));
        jobs(&realm, 1);
        assert_eq!(
            execute(&realm, include_str!("cases/read_n.js")),
            Value::Boolean(true)
        );
    }
}

/// Requests submitted to a still-running body wait in order. The next
/// request enters the body before the preceding consumer reaction runs.
#[test]
fn requests_while_awaiting() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        execute(&realm, include_str!("cases/requests_while_awaiting.js")),
        Value::Number(1.0)
    );
    jobs(&realm, 0);
    execute(&realm, include_str!("cases/requests_while_awaiting_2.js"));
    jobs(&realm, 7);
    assert_eq!(
        execute(&realm, include_str!("cases/read_log.js")),
        Value::Number(5734.0)
    );
}

/// A return before first entry skips the entire body. Later requests
/// wait behind its operand, including another asynchronous return.
#[test]
fn unstarted_return_and_drain() {
    let realm = Realm::new(&Local, &Policy::default());
    execute(&realm, include_str!("cases/unstarted_return_and_drain.js"));
    jobs(&realm, 0);
    execute(
        &realm,
        include_str!("cases/unstarted_return_and_drain_2.js"),
    );
    jobs(&realm, 6);
    assert_eq!(
        execute(&realm, include_str!("cases/read_n.js")),
        Value::Number(1234.0)
    );
    execute(
        &realm,
        include_str!("cases/unstarted_return_and_drain_3.js"),
    );
    jobs(&realm, 2);
    assert_eq!(
        execute(&realm, include_str!("cases/read_n.js")),
        Value::Number(12345.0)
    );
}

/// A rejected return argument throws at the original yield. A later
/// successful return enters finally and survives the yield in that body.
#[test]
fn returned_rejection() {
    let realm = Realm::new(&Local, &Policy::default());
    execute(&realm, include_str!("cases/returned_rejection.js"));
    jobs(&realm, 1);
    execute(&realm, include_str!("cases/returned_rejection_2.js"));
    jobs(&realm, 7);
    assert_eq!(
        execute(&realm, include_str!("cases/read_n.js")),
        Value::Number(234.0)
    );
}

/// Parameters throw synchronously. Wrong-brand calls and an unstarted
/// throw reject promises without invoking the body or throwing to callers.
#[test]
fn rejection_boundaries() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        execute(&realm, include_str!("cases/rejection_boundaries.js")),
        Value::Number(1.0)
    );
    jobs(&realm, 5);
    assert_eq!(
        execute(&realm, include_str!("cases/read_n.js")),
        Value::Number(6.0)
    );
}

/// Resolving a result performs an observable then lookup. A getter
/// may enqueue the next request while the previous one completes.
#[test]
fn reentrant_result_getter() {
    let realm = Realm::new(&Local, &Policy::default());
    execute(&realm, include_str!("cases/reentrant_result_getter.js"));
    jobs(&realm, 4);
    assert_eq!(
        execute(&realm, include_str!("cases/read_n.js")),
        Value::Number(123.0)
    );
}

/// An async delegate awaits method results, preserving the nested value.
/// A rejected injected return calls throw at the pending yield site.
#[test]
fn async_delegate() {
    let realm = Realm::new(&Local, &Policy::default());
    execute(&realm, include_str!("cases/async_delegate.js"));
    jobs(&realm, 8);
    assert_eq!(
        execute(&realm, include_str!("cases/async_delegate_2.js")),
        Value::Boolean(true)
    );
}

/// A synchronous failure resolving a completed generator's return
/// rejects that request before releasing any later request.
#[test]
fn abrupt_drain() {
    let realm = Realm::new(&Local, &Policy::default());
    execute(&realm, include_str!("cases/abrupt_drain.js"));
    jobs(&realm, 2);
    assert_eq!(
        execute(&realm, include_str!("cases/read_n.js")),
        Value::Number(42.0)
    );
}

/// The live request and its ready await job share one quota. Exhaustion
/// bypasses guest handlers. Removing both permits another request.
#[test]
fn job_quota() {
    let source = include_str!("cases/job_quota.js");
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for mut policy in [Policy::default(), Policy::permissive()] {
        for n in [0, 1] {
            policy.set(Resource::Jobs, Limit::Finite(n));
            let realm = Realm::new(&Local, &policy);
            assert!(matches!(
                run(realm.execute(&code)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Jobs)))
            ));
        }
        policy.set(Resource::Jobs, Limit::Finite(2));
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(&code)).unwrap();
        jobs(&realm, 1);
        execute(&realm, include_str!("cases/job_quota_2.js"));
        jobs(&realm, 2);
        assert_eq!(
            execute(&realm, include_str!("cases/read_seen.js")),
            Value::Number(2.0)
        );
    }
}

/// A deep chain of async delegates parks one activation per generator.
/// Successive jobs propagate a result without recursive native calls.
#[test]
fn nested_delegates() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let realm = Realm::new(&Local, &Policy::permissive());
            execute(&realm, include_str!("cases/nested_delegates.js"));
            jobs(&realm, 258);
            assert_eq!(
                execute(&realm, include_str!("cases/read_n.js")),
                Value::Number(42.0)
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// The sync iterator adapter, async generator and native array factory
/// each resume from their own jobs while retaining callback arguments.
#[test]
fn array_factory_with_delegation() {
    let realm = Realm::new(&Local, &Policy::default());
    execute(
        &realm,
        include_str!("cases/array_factory_with_delegation.js"),
    );
    drain(&realm);
    assert_eq!(
        execute(&realm, include_str!("cases/read_value.js")),
        Value::Number(45.0)
    );
}

/// Early exit waits for the generator's finalizer before advancing the
/// consumer. A dynamic constructor reads the same global trace.
#[test]
fn for_await_close() {
    let realm = Realm::new(&Local, &Policy::default());
    execute(&realm, include_str!("cases/for_await_close.js"));
    drain(&realm);
    assert_eq!(
        execute(&realm, include_str!("cases/read_trace.js")),
        Value::Number(123.0)
    );
}

fn drain(realm: &Realm<'_, Local>) {
    for _ in 0..64 {
        if !run(realm.run_next_job()).unwrap() {
            return;
        }
    }
    panic!("jobs failed to drain")
}

/// A rejected return at an async yield* is a throw resumption. An array
/// iterator has no throw method, so the sync adapter rejects with `TypeError`.
#[test]
fn rejected_return_to_sync_delegate() {
    let realm = Realm::new(&Local, &Policy::default());
    execute(
        &realm,
        include_str!("cases/rejected_return_to_sync_delegate.js"),
    );
    drain(&realm);
    assert_eq!(
        execute(&realm, include_str!("cases/read_seen.js")),
        Value::Boolean(true)
    );
}

/// With an async generator delegate the injected throw reaches its body
/// and preserves the rejection reason by identity.
#[test]
fn rejected_return_to_async_delegate() {
    let realm = Realm::new(&Local, &Policy::default());
    execute(
        &realm,
        include_str!("cases/rejected_return_to_async_delegate.js"),
    );
    drain(&realm);
    assert_eq!(
        execute(&realm, include_str!("cases/read_seen.js")),
        Value::Boolean(true)
    );
}
