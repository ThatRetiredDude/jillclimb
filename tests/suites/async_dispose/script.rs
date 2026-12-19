//! Observable job ordering and suspension of asynchronous cleanup.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::Ordering::SeqCst;
use std::task::{Context, Waker};
use std::thread;

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Goal, Limit, Policy, Realm, Resource, SnapshotError,
    Value, ValueHandle, compile,
};
use jillclimb_host::{Local, Wakes, poll, run};
use jillclimb_snapshot_examples::{Encoding, Output};

fn eval(realm: &Realm<'_, Local>, source: &str) -> Value {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    run(realm.execute(&code)).unwrap()
}

/// Disposed receivers return independent fulfilled promises. An invalid
/// brand rejects asynchronously without throwing into the caller.
#[test]
fn brand_and_repeat() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(&realm, include_str!("script_cases/brand_and_repeat.js")),
        Value::Boolean(true)
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert!(run(realm.run_next_job()).unwrap());
    assert!(!run(realm.run_next_job()).unwrap());
    assert_eq!(
        eval(&realm, include_str!("script_cases/read_n.js")),
        Value::Number(2.0)
    );
}

/// A direct throw continues synchronously, while a sync fallback throw
/// becomes an awaited rejection. Each later error suppresses its predecessor.
#[test]
fn rejected_cleanup() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(&realm, include_str!("script_cases/rejected_cleanup.js")),
        Value::Boolean(true)
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(
        eval(&realm, include_str!("script_cases/rejected_cleanup_2.js")),
        Value::Boolean(true)
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert!(!run(realm.run_next_job()).unwrap());
    assert_eq!(
        eval(&realm, include_str!("script_cases/rejected_cleanup_3.js")),
        Value::Boolean(true)
    );
}

/// Multiple nullish resources impose one await. A synchronous throw
/// alone does not satisfy it. Repeated disposal has no such delay.
#[test]
fn placeholders() {
    let realm = Realm::new(&Local, &Policy::default());
    eval(&realm, include_str!("script_cases/placeholders.js"));
    for value in [0.0, 1.0, 12.0] {
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(
            eval(&realm, include_str!("script_cases/read_n.js")),
            Value::Number(value)
        );
    }
    assert!(!run(realm.run_next_job()).unwrap());
}

/// A throwing Promise constructor getter completes Await abruptly.
/// Cleanup continues before returning to the caller.
#[test]
fn resolution_throw() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(&realm, include_str!("script_cases/resolution_throw.js")),
        Value::Boolean(true)
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(
        eval(&realm, include_str!("script_cases/resolution_throw_2.js")),
        Value::Boolean(true)
    );
    assert!(!run(realm.run_next_job()).unwrap());
}

/// A queue limit of zero aborts outside guest exception handling.
/// Nested asynchronous cleanups use a bounded native stack when permitted.
#[test]
fn job_quota_and_native_stack() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("script_cases/job_quota_and_native_stack.js");
            let mut policy = Policy::permissive();
            let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            policy.set(Resource::Jobs, Limit::Finite(0));
            assert!(matches!(
                run(Realm::new(&Local, &policy).execute(&code)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Jobs)))
            ));
            policy.set(Resource::Jobs, Limit::Finite(1));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&code)).unwrap(), Value::Number(0.0));
            for _ in 0..102 {
                assert!(run(realm.run_next_job()).unwrap());
            }
            assert!(!run(realm.run_next_job()).unwrap());
            assert_eq!(
                eval(&realm, include_str!("script_cases/read_n.js")),
                Value::Number(1.0)
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Waiting to export a suspended cleanup leaves both the writer and the
/// job queue alone. The last cleanup job wakes the waiter, and the next
/// reaction runs exactly once in both the original and restored realm.
#[test]
fn pending_cleanup() {
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let realm = Realm::new(&Local, &policy);
            eval(&realm, include_str!("script_cases/pending_cleanup.js"));
            assert_eq!(
                eval(&realm, include_str!("script_cases/pending_cleanup_2.js")),
                Value::Boolean(true)
            );
            assert!(!run(realm.run_next_job()).unwrap());
            let refuse_export = || {
                let mut image = Output::new(encoding);
                assert!(matches!(
                    realm.snapshot(&mut image),
                    Err(SnapshotError::Fault(Fault::Unsupported))
                ));
                assert!(image.bytes().is_empty());
            };
            refuse_export();
            let mut image = Output::new(encoding);
            assert!(poll(realm.wait_snapshot(&mut image)).is_pending());
            assert!(image.bytes().is_empty());
            let checkpoint = {
                let wakes = Arc::new(Wakes::default());
                let waker = Waker::from(Arc::clone(&wakes));
                let mut cx = Context::from_waker(&waker);
                let mut wait = pin!(realm.wait_snapshot(&mut image));
                assert!(wait.as_mut().poll(&mut cx).is_pending());
                assert_eq!(wakes.0.load(SeqCst), 0);
                eval(&realm, include_str!("script_cases/pending_cleanup_3.js"));
                refuse_export();
                assert!(wait.as_mut().poll(&mut cx).is_pending());
                assert!(run(realm.run_next_job()).unwrap());
                assert_eq!(
                    eval(&realm, include_str!("script_cases/pending_cleanup_4.js")),
                    Value::Boolean(true)
                );
                refuse_export();
                assert!(wait.as_mut().poll(&mut cx).is_pending());
                let before = wakes.0.load(SeqCst);
                assert!(run(realm.run_next_job()).unwrap());
                assert!(wakes.0.load(SeqCst) > before);
                run(wait).unwrap()
            };
            let restored = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut image.input(),
            ))
            .unwrap();
            for active in [&realm, &restored] {
                assert!(run(active.run_next_job()).unwrap());
                assert!(!run(active.run_next_job()).unwrap());
                assert_eq!(
                    eval(active, include_str!("script_cases/pending_cleanup_5.js")),
                    Value::Boolean(true)
                );
            }
        }
    }
}

/// Cleanup captures the first thenable settlement. A later resolve and throw
/// cannot erase its rejection or the earlier synchronous exception.
#[test]
fn thenable_after_throw() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            eval(&realm, include_str!("script_cases/thenable_after_throw.js")),
            Value::Boolean(true)
        );
        for _ in 0..4 {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(
            eval(
                &realm,
                include_str!("script_cases/thenable_after_throw_2.js")
            ),
            Value::Boolean(true)
        );
    }
}

/// A live module retains the stack method selected by await using.
/// Its body error survives both stack failures and suspension.
#[test]
fn module_closes_captured_stack() {
    let source = include_str!("script_cases/module_closes_captured_stack.js");
    let options = CompileOptions {
        goal: Goal::Module,
        ..CompileOptions::default()
    };
    let program = run(pin!(compile(&Local, source, options, &Policy::default()))).unwrap();
    let next_job = |realm: &Realm<'_, Local>| run(pin!(realm.run_next_job())).unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        for codec in [Encoding::Fixed, Encoding::Varint] {
            // Save before calling the captured method or after the stack
            // settles, when the module's rejection handler is queued.
            for prefix in [0, 2] {
                let realm = Realm::new(&Local, &policy);
                let ValueHandle::Object(result) = run(pin!(realm.execute_value(&program))).unwrap()
                else {
                    panic!("expected a module promise");
                };
                let result = realm.retain_object(result).unwrap();
                assert_eq!(
                    eval(
                        &realm,
                        include_str!("script_cases/module_closes_captured_stack_2.js")
                    ),
                    Value::Boolean(true)
                );
                for _ in 0..prefix {
                    assert!(next_job(&realm));
                }
                let mut image = Output::new(codec);
                let checkpoint = run(realm.wait_snapshot(&mut image)).unwrap();
                let restored = run(pin!(Realm::restore(
                    &Local,
                    &Policy::permissive(),
                    &checkpoint,
                    &mut image.input()
                )))
                .unwrap();
                let copy = restored
                    .restored_object(checkpoint.object(result.key()).unwrap())
                    .unwrap();
                for (current, result) in [(&realm, &result), (&restored, &copy)] {
                    let outcome = || {
                        current
                            .promise_result(current.object_handle(result).unwrap())
                            .unwrap()
                    };
                    for check in [
                        include_str!("script_cases/module_closes_captured_stack_3.js"),
                        include_str!("script_cases/module_closes_captured_stack_4.js"),
                        include_str!("script_cases/module_closes_captured_stack_5.js"),
                    ]
                    .into_iter()
                    .skip(prefix)
                    {
                        assert!(next_job(current));
                        assert_eq!(eval(current, check), Value::Boolean(true), "{check}");
                        assert_eq!(outcome(), None);
                    }
                    assert!(next_job(current));
                    assert_eq!(outcome(), Some(ValueHandle::Undefined));
                    assert!(!next_job(current));
                    assert!(!current.has_unhandled_rejection().unwrap());
                }
                let mut original = Output::new(codec);
                let mut recovered = Output::new(codec);
                let left = realm.snapshot(&mut original).unwrap();
                let right = restored.snapshot(&mut recovered).unwrap();
                assert!(
                    original.bytes() == recovered.bytes(),
                    "disposal snapshots differ"
                );
                assert_eq!(left.budget().policy(), right.budget().policy());
                for &resource in Resource::ALL {
                    assert_eq!(left.budget().used(resource), right.budget().used(resource));
                }
            }
        }
    }
}
