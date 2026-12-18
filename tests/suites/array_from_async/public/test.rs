//! Array.fromAsync effects and job delivery through the public VM.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, SnapshotError, Value,
    compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

fn execute(realm: &Realm<'_, Local>, source: &str) -> Value {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|err| panic!("{source} failed compilation with {err:?}"));
    run(realm.execute(&program))
        .unwrap_or_else(|err| panic!("{source} failed execution with {err:?}"))
}

fn drain(realm: &Realm<'_, Local>, max: usize) {
    for _ in 0..max {
        if !run(realm.run_next_job()).unwrap() {
            return;
        }
    }
    assert!(!run(realm.run_next_job()).unwrap());
}

fn check(source: &str) {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(execute(&realm, source), Value::Boolean(true), "{source}");
        drain(&realm, 64);
        assert_eq!(
            execute(&realm, include_str!("cases/read_ok.js")),
            Value::Boolean(true),
            "{source}"
        );
    }
}

/// Recreate one branch between every pair of jobs. The live branch keeps
/// the same captured factory, argument window and pending error throughout.
fn check_parked(jobs: usize, source: &str) {
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let live = Realm::new(&Local, &policy);
            assert_eq!(execute(&live, source), Value::Boolean(true));
            let mut data = Output::new(encoding);
            let mut saved = live.snapshot(&mut data).unwrap();
            for resource in [Resource::Frames, Resource::Jobs] {
                let limit = saved.budget().used(resource).checked_sub(1).unwrap();
                let mut restricted = Policy::permissive();
                restricted.set(resource, Limit::Finite(limit));
                assert!(matches!(
                    run(Realm::restore(&Local, &restricted, &saved, &mut data.input())),
                    Err(SnapshotError::Fault(Fault::Exhausted(r))) if r == resource
                ));
            }
            for step in 0..=jobs {
                let copy = run(Realm::restore(
                    &Local,
                    &Policy::permissive(),
                    &saved,
                    &mut data.input(),
                ))
                .unwrap();
                for realm in [&live, &copy] {
                    assert_eq!(run(realm.run_next_job()).unwrap(), step < jobs, "{source}");
                }
                if step == jobs {
                    assert_eq!(saved.budget().used(Resource::Frames), 0);
                    assert_eq!(saved.budget().used(Resource::Jobs), 0);
                    for realm in [&live, &copy] {
                        assert_eq!(
                            execute(realm, include_str!("cases/read_ok.js")),
                            Value::Boolean(true),
                            "{source}"
                        );
                    }
                    break;
                }
                data = Output::new(encoding);
                saved = copy.snapshot(&mut data).unwrap();
                let mut expected = Output::new(encoding);
                let checkpoint = live.snapshot(&mut expected).unwrap();
                assert!(data.bytes() == expected.bytes(), "job {step}, {source}");
                assert_eq!(saved.budget().policy(), checkpoint.budget().policy());
                for &resource in Resource::ALL {
                    assert_eq!(
                        saved.budget().used(resource),
                        checkpoint.budget().used(resource),
                        "job {step}, {resource:?}"
                    );
                }
            }
        }
    }
}

/// A genuine async iterator is acquired before construction. Only the
/// result of next is awaited. Its unmapped value retains its identity.
#[test]
fn async_iterator_order() {
    check(include_str!("cases/async_iterator_order.js"));
}

/// A nullish async method falls back to the synchronous iterator. The
/// wrapper awaits each value before invoking the optional mapper.
#[test]
fn sync_fallback() {
    check(include_str!("cases/sync_fallback.js"));
    check_parked(9, include_str!("cases/sync_fallback_2.js"));
}

/// Array-like length is captured once. Items and mapped values each
/// yield a job, and later reads observe mutations by earlier mappers.
#[test]
fn array_like_jobs() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = include_str!("cases/array_like_jobs.js");
    assert_eq!(execute(&realm, source), Value::Number(123.0));
    for trace in [1234.0, 1234.0, 12345.0, 12345.0] {
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(
            execute(&realm, include_str!("cases/read_trace.js")),
            Value::Number(trace)
        );
        assert_eq!(
            execute(&realm, include_str!("cases/read_ok.js")),
            Value::Boolean(false)
        );
    }
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(
        execute(&realm, include_str!("cases/read_ok.js")),
        Value::Boolean(true)
    );
    assert!(!run(realm.run_next_job()).unwrap());
}

/// A custom constructor can return the input itself. Restoring after
/// the mapper changes length must preserve the recorded length and cycle.
#[test]
fn indexed_source_as_destination() {
    check_parked(3, include_str!("cases/indexed_source_as_destination.js"));
}

/// The iterator is also the destination. Refusing a write closes it
/// once and a rejected return preserves the original `TypeError`.
#[test]
fn frozen_iterator_as_destination() {
    check_parked(4, include_str!("cases/frozen_iterator_as_destination.js"));
}

/// An invalid mapper rejects before method lookup. Invalid async
/// methods reject without consulting the synchronous protocol.
#[test]
fn immediate_rejections() {
    check(include_str!("cases/immediate_rejections.js"));
    check(include_str!("cases/immediate_rejections_2.js"));
}

/// A mapper rejection closes the iterator using the current return
/// method. A rejected close is awaited and preserves the first error.
#[test]
fn late_async_close() {
    check_parked(5, include_str!("cases/late_async_close.js"));
}

/// Forks can settle the same pending return differently. Each must retain
/// the mapper's rejection by identity without calling return again.
#[test]
fn fork_pending_close() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    execute(&realm, include_str!("cases/fork_pending_close.js"));
    drain(&realm, 2);
    assert_eq!(
        execute(&realm, include_str!("cases/fork_pending_close_2.js")),
        Value::Boolean(true)
    );
    let mut data = Output::new(Encoding::Fixed);
    let saved = realm.snapshot(&mut data).unwrap();
    for settle in [
        include_str!("cases/fork_pending_close_3.js"),
        include_str!("cases/fork_pending_close_4.js"),
        include_str!("cases/fork_pending_close_5.js"),
    ] {
        let fork = run(Realm::restore(&Local, &policy, &saved, &mut data.input())).unwrap();
        execute(&fork, settle);
        drain(&fork, 2);
        assert_eq!(
            execute(&fork, include_str!("cases/fork_pending_close_6.js")),
            Value::Boolean(true),
            "{settle}"
        );
    }
}

/// Synchronous `PromiseResolve` failure before the first suspension
/// rejects the original promise and does not close a failed next step.
#[test]
fn abrupt_await() {
    check(include_str!("cases/abrupt_await.js"));
}

/// A ready value still requires a job, and the caller cannot catch
/// quota exhaustion even when every other limit is disabled.
#[test]
fn job_limit() {
    let program = run(compile(
        &Local,
        include_str!("cases/job_limit.js"),
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for mut policy in [Policy::default(), Policy::permissive()] {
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
        assert!(!run(realm.run_next_job()).unwrap());
    }
}

/// An indexed getter re-enters the factory before its caller can park.
/// Later jobs resume all the independent frames on a small native stack.
#[test]
fn nested_getters() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let realm = Realm::new(&Local, &Policy::permissive());
            execute(&realm, include_str!("cases/nested_getters.js"));
            drain(&realm, 258);
            assert_eq!(
                execute(&realm, include_str!("cases/read_answer.js")),
                Value::Number(128.0)
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A rejected element of a synchronous iterator runs its close method.
/// Rejection of a genuine async next result does not trigger close.
#[test]
fn rejected_steps() {
    check(include_str!("cases/rejected_steps.js"));
    check(include_str!("cases/rejected_steps_2.js"));
}

/// Failed property creation closes the iterator. Failure to set the
/// final length after a done result cannot call return.
#[test]
fn destination_errors() {
    check_parked(3, include_str!("cases/destination_errors.js"));
    check(include_str!("cases/destination_errors_2.js"));
}

/// Await uses intrinsic promises even when a guest replaces Promise.resolve.
/// Thenables produced by the source, mapper and custom result resolve in order.
#[test]
fn intrinsic_thenables() {
    check_parked(6, include_str!("cases/intrinsic_thenables.js"));
}

/// Acquiring a non-callable next method still precedes construction.
/// Failure occurs on the first call without closing the iterator.
#[test]
fn noncallable_next() {
    for protocol in ["asyncIterator", "iterator"] {
        check(&format!(
            include_str!("cases/noncallable_next.js.in"),
            protocol = protocol
        ));
    }
}

/// A nested factory returns a promise to its parent mapper. Each
/// continuation retains the source, destination and original argument.
#[test]
fn nested_mapper() {
    check_parked(9, include_str!("cases/nested_mapper.js"));
}

/// Intercepted source reads precede the mapper. The destination's
/// intercepted writes complete before promise resolution reads then.
#[test]
fn intercepted_async_factory() {
    check(include_str!("cases/intercepted_async_factory.js"));
}

/// Rejection by a destination trap closes the iterator and waits
/// for the close result while preserving the original guest throw.
#[test]
fn rejected_trap_awaits_close() {
    check(include_str!("cases/rejected_trap_awaits_close.js"));
}

/// Restoring an idle factory must preserve the captured next method and
/// the mapper's pending result without consulting the iterator again.
#[test]
fn restore_dormant_mapper() {
    check_parked(5, include_str!("cases/restore_dormant_mapper.js"));
}

/// `Array.fromAsync` boxes an array-like source once. Both inherited
/// accessors must observe the same object, including its negative zero.
#[test]
fn boxed_source_identity() {
    check_parked(2, include_str!("cases/boxed_source_identity.js"));
}

/// A retained primitive wrapper can become both an element and a cyclic
/// source. Mapper writes must still be visible on the next job after restore.
#[test]
fn retained_primitive_cycle() {
    for literal in ["false", "Symbol('x')", "18446744073709551617n"] {
        let body = include_str!("cases/retained_primitive_cycle.js");
        check_parked(
            5,
            &format!(
                include_str!("cases/retained_primitive_cycle.js.in"),
                literal = literal,
                body = body
            ),
        );
    }
}

/// Without an iterator the source contributes individual UTF-16 units.
/// Neither a job nor a restore may reacquire a replacement iterator.
#[test]
fn parked_string_indices() {
    check_parked(4, include_str!("cases/parked_string_indices.js"));
}

/// A throw from the captured `next` method rejects without closing.
/// Restore must preserve revocation even though the first step succeeded.
#[test]
fn revoked_next_does_not_close() {
    check_parked(2, include_str!("cases/revoked_next_does_not_close.js"));
}
