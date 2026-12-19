//! Observe async iterator operations through the public VM and job queue.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Goal, Limit, ObjectHandle, Policy, Realm, Resource,
    Value, ValueHandle, compile,
};
use jillclimb_bytecode::{Builder, Constant, Instruction, Layout, Register, Text};
use jillclimb_host::{Local, run};
use jillclimb_policy::Budget;
use jillclimb_snapshot_examples::{Encoding, Output};

fn eval(realm: &Realm<'_, Local>, source: &str) -> Value {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|error| panic!("compile {source}: {error}"));
    run(realm.execute(&code)).unwrap_or_else(|error| panic!("execute {source}: {error}"))
}

fn object(realm: &Realm<'_, Local>, source: &str) -> ObjectHandle {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    let ValueHandle::Object(id) = run(realm.execute_value(&code)).unwrap() else {
        panic!("expected an object");
    };
    id
}

/// Disposing one iterator need not search unrelated parked async functions.
#[test]
fn disposal_cost_with_parked_functions() {
    const INITIAL_PARKED: usize = 16;
    const EXTRA_PARKED: usize = 256;
    const SAMPLES: usize = 4;
    let cost = |parked| {
        let realm = Realm::new(&Local, &Policy::permissive());
        let source = format!(
            include_str!("cases/disposal_cost_with_parked_functions.js.in"),
            parked = parked
        );
        let close = object(&realm, &source);
        // Use the cheapest call to exclude the cost of resizing a shared arena.
        (0..SAMPLES)
            .map(|_| {
                let before = realm.used(Resource::Fuel).unwrap();
                let ValueHandle::Object(promise) =
                    run(realm.call(close, ValueHandle::Undefined, &[])).unwrap()
                else {
                    panic!("missing result")
                };
                assert_eq!(realm.promise_result(promise).unwrap(), None);
                assert!(run(realm.run_next_job()).unwrap());
                assert!(!run(realm.run_next_job()).unwrap());
                assert_eq!(
                    realm.promise_result(promise).unwrap(),
                    Some(ValueHandle::Undefined)
                );
                realm.used(Resource::Fuel).unwrap() - before
            })
            .min()
            .unwrap()
    };
    let small = cost(INITIAL_PARKED);
    let large = cost(INITIAL_PARKED + EXTRA_PARKED);
    // One scan of the extra owners would cost at least one unit per owner.
    assert!(
        large < small + EXTRA_PARKED,
        "fuel with {EXTRA_PARKED} extra parked functions grew from {small} to {large}"
    );
}

/// The inner disposal can start before or during the outer `return()`.
/// Its result is also the source of the outer reaction.
#[test]
fn restore_between_nested_disposals() {
    let policy = Policy::default();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        for inner_first in [false, true] {
            for fail in [false, true] {
                let mut realm = Realm::new(&Local, &policy);
                let setup = format!(
                    include_str!("cases/restore_between_nested_disposals.js.in"),
                    inner_first = inner_first
                );
                let outer = realm.retain_object(object(&realm, &setup)).unwrap();
                let inner = object(
                    &realm,
                    include_str!("cases/restore_between_nested_disposals_2.js"),
                );
                assert_ne!(inner, realm.object_handle(&outer).unwrap());
                let inner = realm.retain_object(inner).unwrap();
                let restore = |realm: &Realm<'_, Local>| {
                    let mut image = Output::new(encoding);
                    let saved = realm.snapshot(&mut image).unwrap();
                    let copy =
                        run(Realm::restore(&Local, &policy, &saved, &mut image.input())).unwrap();
                    (copy, saved)
                };
                let (copy, saved) = restore(&realm);
                let promises = [inner, outer].map(|h| saved.object(h.key()).unwrap());
                realm = copy;
                let [inner, outer] = promises.map(|h| realm.restored_object(h).unwrap());
                assert!(!run(realm.run_next_job()).unwrap());
                let reason = object(
                    &realm,
                    include_str!("cases/restore_between_nested_disposals_3.js"),
                );
                let reason = realm.retain_object(reason).unwrap();
                eval(
                    &realm,
                    if fail {
                        include_str!("cases/restore_between_nested_disposals_4.js")
                    } else {
                        include_str!("cases/restore_between_nested_disposals_5.js")
                    },
                );
                let (copy, saved) = restore(&realm);
                let mut tickets = [inner, outer, reason].map(|h| saved.object(h.key()).unwrap());
                realm = copy;
                for index in 0..2 {
                    let handles = tickets.map(|h| realm.restored_object(h).unwrap());
                    let next = realm.object_handle(&handles[index]).unwrap();
                    assert_eq!(realm.promise_result(next).unwrap(), None);
                    assert!(run(realm.run_next_job()).unwrap());
                    let next = realm.object_handle(&handles[index]).unwrap();
                    let reason = ValueHandle::Object(realm.object_handle(&handles[2]).unwrap());
                    let result = realm.promise_result(next);
                    if fail {
                        assert!(matches!(result, Err(ExecutionError::Exception(e)) if e == reason));
                    } else {
                        assert_eq!(result.unwrap(), Some(ValueHandle::Undefined));
                    }
                    if index == 0 {
                        let (copy, saved) = restore(&realm);
                        tickets = handles.map(|h| saved.object(h.key()).unwrap());
                        realm = copy;
                    }
                }
                assert!(!run(realm.run_next_job()).unwrap());
            }
        }
    }
}

// ECMAScript does not expose the adapter object directly. This trusted,
// verified module reads i.next once and exposes its adapter as w. Guest
// scripts can then exercise all three methods and advance one job at a time.
fn wrap(realm: &Realm<'_, Local>, setup: &str) {
    eval(realm, setup);
    let mut budget = Budget::new(&Policy::default());
    let options = CompileOptions {
        goal: Goal::Module,
        ..CompileOptions::default()
    };
    let layout = Layout {
        registers: 2,
        constants: 3,
        instructions: 6,
    };
    let (mut code, mut reservation) = run(Builder::with_text(
        &Local,
        &mut budget,
        "",
        options.into(),
        layout,
        6,
    ))
    .unwrap();
    for unit in "iwnext".encode_utf16() {
        code.unit(unit).unwrap();
    }
    let source = code
        .constant(Constant::String(Text { start: 0, len: 1 }))
        .unwrap();
    let wrapper = code
        .constant(Constant::String(Text { start: 1, len: 1 }))
        .unwrap();
    let key = code
        .constant(Constant::String(Text { start: 2, len: 4 }))
        .unwrap();
    let object = Register(0);
    let next = Register(1);
    for op in [
        Instruction::LoadName {
            dst: object,
            name: source,
            strict: false,
        },
        Instruction::LoadConstant {
            dst: next,
            constant: key,
        },
        Instruction::GetProperty {
            dst: next,
            object,
            key: next,
        },
        Instruction::AsyncFromSync {
            dst: object,
            iterator: object,
            next,
        },
        Instruction::StoreName {
            name: wrapper,
            src: object,
            strict: true,
        },
        Instruction::Return { src: object },
    ] {
        code.emit(op).unwrap();
    }
    let module = run(code.finish(&Local, &mut reservation))
        .unwrap()
        .into_top_level()
        .unwrap();
    run(realm.execute(&module)).unwrap();
}

/// A completed synchronous result still reads value and waits for it.
/// The original Promise resolver and the captured next survive mutation.
#[test]
fn completed_value() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        wrap(&realm, include_str!("cases/completed_value.js"));
        assert_eq!(
            eval(&realm, include_str!("cases/completed_value_2.js")),
            Value::Number(123.0)
        );
        assert!(!run(realm.run_next_job()).unwrap());
        eval(&realm, include_str!("cases/completed_value_3.js"));
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(
            eval(&realm, include_str!("cases/read_ok.js")),
            Value::Boolean(false)
        );
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(
            eval(&realm, include_str!("cases/read_ok.js")),
            Value::Boolean(true)
        );
        assert!(!run(realm.run_next_job()).unwrap());
    }
}

/// A rejection closes a live iterator with its current return method.
/// Both snapshot encodings retain the job, captures and original reason.
#[test]
fn rejected_yield_after_restore() {
    let policy = Policy::default();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        wrap(
            &realm,
            include_str!("cases/rejected_yield_after_restore.js"),
        );
        eval(
            &realm,
            include_str!("cases/rejected_yield_after_restore_2.js"),
        );
        let mut image = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut image).unwrap();
        let copy = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut image.input(),
        ))
        .unwrap();
        for r in [&realm, &copy] {
            assert_eq!(
                eval(r, include_str!("cases/read_log.js")),
                Value::Number(0.0)
            );
            assert!(run(r.run_next_job()).unwrap());
            assert_eq!(
                eval(r, include_str!("cases/read_log.js")),
                Value::Number(1.0)
            );
            assert!(run(r.run_next_job()).unwrap());
            assert_eq!(
                eval(r, include_str!("cases/read_log.js")),
                Value::Number(12.0)
            );
            assert!(!run(r.run_next_job()).unwrap());
        }
    }
}

/// Nested consumers close aliased inputs separately. Only the async return
/// result is awaited. Both codecs preserve the first error across that await.
#[test]
fn nested_close_survives_restore() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        eval(
            &realm,
            include_str!("cases/nested_close_survives_restore.js"),
        );
        assert!(run(realm.run_next_job()).unwrap());
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(
            eval(
                &realm,
                include_str!("cases/nested_close_survives_restore_2.js")
            ),
            Value::Boolean(true)
        );
        let finish = |r: &Realm<'_, Local>| {
            eval(r, include_str!("cases/nested_close_survives_restore_3.js"));
            assert!(run(r.run_next_job()).unwrap());
            assert!(run(r.run_next_job()).unwrap());
            assert!(!run(r.run_next_job()).unwrap());
            assert_eq!(
                eval(r, include_str!("cases/nested_close_survives_restore_4.js")),
                Value::Boolean(true)
            );
        };
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut output = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut output).unwrap();
            let restored = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut output.input(),
            ))
            .unwrap();
            finish(&restored);
        }
        finish(&realm);
    }
}

/// Only rejected values of unfinished next and throw results request
/// a close. A returned result never requests a second return.
#[test]
fn close_on_rejection() {
    for (action, done, expected) in [
        ("next", false, 1.0),
        ("next", true, 0.0),
        ("throw", false, 1.0),
        ("throw", true, 0.0),
        ("return", false, 1.0),
        ("return", true, 1.0),
    ] {
        let realm = Realm::new(&Local, &Policy::default());
        wrap(&realm, include_str!("cases/close_on_rejection.js"));
        eval(
            &realm,
            &format!(
                include_str!("cases/close_on_rejection.js.in"),
                done = done,
                action = action
            ),
        );
        assert!(run(realm.run_next_job()).unwrap());
        assert!(run(realm.run_next_job()).unwrap());
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(
            eval(&realm, include_str!("cases/read_observed.js")),
            Value::Number(31.0)
        );
        assert_eq!(
            eval(&realm, include_str!("cases/read_n.js")),
            Value::Number(expected)
        );
    }
}

/// Absent return preserves the argument without awaiting it. Absent
/// throw closes with a normal completion, then rejects with `TypeError`.
#[test]
fn missing_methods() {
    let realm = Realm::new(&Local, &Policy::default());
    wrap(&realm, include_str!("cases/missing_methods.js"));
    eval(&realm, include_str!("cases/missing_methods_2.js"));
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(
        eval(&realm, include_str!("cases/read_ok.js")),
        Value::Boolean(true)
    );
    eval(&realm, include_str!("cases/missing_methods_3.js"));
    assert_eq!(
        eval(&realm, include_str!("cases/read_n.js")),
        Value::Number(1.0)
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(
        eval(&realm, include_str!("cases/read_n.js")),
        Value::Number(3.0)
    );
    eval(&realm, include_str!("cases/missing_methods_4.js"));
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(
        eval(&realm, include_str!("cases/read_n.js")),
        Value::Number(13.0)
    );
    eval(&realm, include_str!("cases/missing_methods_5.js"));
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(
        eval(&realm, include_str!("cases/read_ok.js")),
        Value::Boolean(true)
    );
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Failure to obtain a result, done or value rejects without closing.
/// The observer receives the very same thrown object.
#[test]
fn getter_errors() {
    for source in [
        include_str!("cases/getter_errors.js"),
        include_str!("cases/getter_errors_2.js"),
        include_str!("cases/getter_errors_3.js"),
    ] {
        let realm = Realm::new(&Local, &Policy::default());
        wrap(
            &realm,
            &format!(include_str!("cases/getter_errors.js.in"), source = source),
        );
        eval(&realm, include_str!("cases/getter_errors_4.js"));
        assert!(run(realm.run_next_job()).unwrap());
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(
            eval(&realm, include_str!("cases/read_hits.js")),
            Value::Number(2.0)
        );
    }
}

/// A synchronous failure of `PromiseResolve` closes before the caller
/// observes its promise. A throwing return getter cannot replace the reason.
#[test]
fn abrupt_promise_resolution() {
    let realm = Realm::new(&Local, &Policy::default());
    wrap(&realm, include_str!("cases/abrupt_promise_resolution.js"));
    eval(&realm, include_str!("cases/abrupt_promise_resolution_2.js"));
    assert_eq!(
        eval(&realm, include_str!("cases/read_log.js")),
        Value::Number(12.0)
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(
        eval(&realm, include_str!("cases/read_log.js")),
        Value::Number(123.0)
    );
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Omitted arguments remain omitted. The wrapper passes at most the
/// first supplied argument, including an explicitly supplied undefined.
#[test]
fn supplied_arguments() {
    let realm = Realm::new(&Local, &Policy::default());
    wrap(&realm, include_str!("cases/supplied_arguments.js"));
    assert_eq!(
        eval(&realm, include_str!("cases/supplied_arguments_2.js")),
        Value::Number(1_010_105.0)
    );
    for _ in 0..6 {
        assert!(run(realm.run_next_job()).unwrap());
    }
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Guest retries during next use the explicit frame stack. Depth does
/// not grow the native stack and each result queues a separate reaction.
#[test]
fn nested_callbacks() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let realm = Realm::new(&Local, &Policy::permissive());
            wrap(&realm, include_str!("cases/nested_callbacks.js"));
            assert_eq!(
                eval(&realm, include_str!("cases/nested_callbacks_2.js")),
                Value::Number(96.0)
            );
            for _ in 0..96 {
                assert!(run(realm.run_next_job()).unwrap());
            }
            assert!(!run(realm.run_next_job()).unwrap());
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Async disposal calls return without arguments. It waits for the
/// result and fulfills the caller's promise with undefined.
#[test]
fn async_disposal() {
    let realm = Realm::new(&Local, &Policy::default());
    wrap(&realm, include_str!("cases/async_disposal.js"));
    eval(&realm, include_str!("cases/async_disposal_2.js"));
    assert_eq!(
        eval(&realm, include_str!("cases/read_log.js")),
        Value::Number(1.0)
    );
    assert!(!run(realm.run_next_job()).unwrap());
    eval(&realm, include_str!("cases/async_disposal_3.js"));
    assert!(run(realm.run_next_job()).unwrap());
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(
        eval(&realm, include_str!("cases/read_log.js")),
        Value::Number(3.0)
    );
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Borrowed disposal returns a promise even when `GetMethod` fails.
/// Absent methods fulfill with undefined. Reactions observe invocation order.
#[test]
fn dispose_lookup_outcomes() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let pending = eval(&realm, include_str!("cases/dispose_lookup_outcomes.js"));
        assert_eq!(pending, Value::Boolean(true));
        for _ in 0..4 {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(
            eval(&realm, include_str!("cases/dispose_lookup_outcomes_2.js")),
            Value::Boolean(true)
        );
    }
}

/// A verified program can expose the normally hidden adapter. Borrowed
/// methods reject unrelated receivers, and a non-callable throw never closes.
#[test]
fn adapter_brand_and_invalid_methods() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        wrap(
            &realm,
            include_str!("cases/adapter_brand_and_invalid_methods.js"),
        );
        let pending = eval(
            &realm,
            include_str!("cases/adapter_brand_and_invalid_methods_2.js"),
        );
        assert_eq!(pending, Value::Boolean(true));
        for _ in 0..3 {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(
            eval(
                &realm,
                include_str!("cases/adapter_brand_and_invalid_methods_3.js")
            ),
            Value::Boolean(true)
        );
    }
}

/// Intercepted return and throw are looked up at invocation. Result
/// fields retain receiver identity and read value even on completion.
#[test]
fn intercepted_results() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        wrap(&realm, include_str!("cases/intercepted_results.js"));
        assert_eq!(
            eval(&realm, include_str!("cases/intercepted_results_2.js")),
            Value::Boolean(true)
        );
        for _ in 0..5 {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(
            eval(&realm, include_str!("cases/read_ok.js")),
            Value::Number(3.0)
        );
    }
}

/// With a revoked source, invoking the adapter's cached next still
/// succeeds. Later intercepted reads reject the adapter or disposer.
#[test]
fn revoked_adapter() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        wrap(&realm, include_str!("cases/revoked_adapter.js"));
        eval(&realm, include_str!("cases/revoked_adapter_2.js"));
        for _ in 0..4 {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(
            eval(&realm, include_str!("cases/read_count.js")),
            Value::Number(3.0)
        );
    }
}

/// Internal reactions consume the same ready-job budget as public
/// reactions. Exhaustion bypasses guest exception handlers.
#[test]
fn ready_job_limit() {
    let code = run(compile(
        &Local,
        include_str!("cases/ready_job_limit.js"),
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for mut policy in [Policy::default(), Policy::permissive()] {
        for limit in [0, 1] {
            policy.set(Resource::Jobs, Limit::Finite(limit));
            let realm = Realm::new(&Local, &policy);
            wrap(&realm, include_str!("cases/ready_job_limit_2.js"));
            let result = run(realm.execute(&code));
            if limit == 0 {
                assert!(matches!(
                    result,
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Jobs)))
                ));
            } else {
                assert!(matches!(result, Ok(Value::Object(_))));
                assert!(run(realm.run_next_job()).unwrap());
                assert!(!run(realm.run_next_job()).unwrap());
            }
        }
    }
}

/// A yielded thenable is assimilated at a separate job boundary. Its
/// rejection closes only a live next or throw, using the current return.
#[test]
fn thenable_adoption_preserves_close_and_error_order() {
    for op in ["next", "return", "throw"] {
        for done in [false, true] {
            for policy in [Policy::default(), Policy::permissive()] {
                let realm = Realm::new(&Local, &policy);
                wrap(
                    &realm,
                    &format!(
                        include_str!(
                            "cases/thenable_adoption_preserves_close_and_error_order.js.in"
                        ),
                        include_str!("cases/thenable_adoption_preserves_close_and_error_order.js"),
                        done = done
                    ),
                );
                let input = format!(
                    include_str!("cases/thenable_adoption_preserves_close_and_error_order_2.js.in"),
                    include_str!("cases/thenable_adoption_preserves_close_and_error_order_2.js"),
                    op = op
                );
                assert_eq!(eval(&realm, &input), Value::Number(123.0));
                let closed = op != "return" && !done;
                let at_close = if closed { 123_456.0 } else { 1234.0 };
                for value in [1234.0, at_close, 10.0 * at_close + 8.0] {
                    assert!(run(realm.run_next_job()).unwrap());
                    assert_eq!(
                        eval(&realm, include_str!("cases/read_trace.js")),
                        Value::Number(value)
                    );
                }
                assert!(!run(realm.run_next_job()).unwrap());
            }
        }
    }
}

/// Internal reactions ignore a guest promise's then override. A getter
/// on the original promise must remain untouched even after disposal.
#[test]
fn disposal_and_yield_ignore_guest_then() {
    let realm = Realm::new(&Local, &Policy::default());
    wrap(
        &realm,
        include_str!("cases/disposal_and_yield_ignore_guest_then.js"),
    );
    eval(
        &realm,
        include_str!("cases/disposal_and_yield_ignore_guest_then_2.js"),
    );
    for trace in [0.0, 0.0, 1.0, 12.0] {
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(
            eval(&realm, include_str!("cases/read_trace.js")),
            Value::Number(trace)
        );
    }
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Missing throw closes synchronously. Neither the completion nor the
/// then property of the returned object participates in the rejection.
#[test]
fn missing_throw_does_not_unwrap_close_result() {
    let realm = Realm::new(&Local, &Policy::default());
    wrap(
        &realm,
        include_str!("cases/missing_throw_does_not_unwrap_close_result.js"),
    );
    eval(
        &realm,
        include_str!("cases/missing_throw_does_not_unwrap_close_result_2.js"),
    );
    assert_eq!(
        eval(&realm, include_str!("cases/read_log.js")),
        Value::Number(123.0)
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(
        eval(&realm, include_str!("cases/read_log.js")),
        Value::Number(1235.0)
    );
    assert!(!run(realm.run_next_job()).unwrap());
}

/// A throwing thenable getter rejects the wrapper asynchronously. A
/// replacement close method is observed, and its error cannot take priority.
#[test]
fn throwing_thenable_getter_defers_close_until_rejection_job() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        wrap(
            &realm,
            include_str!("cases/throwing_thenable_getter_defers_close_until_rejection_job.js"),
        );
        eval(
            &realm,
            include_str!("cases/throwing_thenable_getter_defers_close_until_rejection_job_2.js"),
        );
        assert_eq!(
            eval(&realm, include_str!("cases/read_log.js")),
            Value::Number(1.0)
        );
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(
            eval(&realm, include_str!("cases/read_log.js")),
            Value::Number(12.0)
        );
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(
            eval(&realm, include_str!("cases/read_log.js")),
            Value::Number(123.0)
        );
        assert!(!run(realm.run_next_job()).unwrap());
    }
}
