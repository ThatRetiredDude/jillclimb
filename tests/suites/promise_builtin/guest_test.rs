//! Promise behavior observed through the public interpreter API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, ValueHandle,
    compile,
};
use jillclimb_host::{Local, run};

use jillclimb_snapshot_examples::{Encoding, Output};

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

/// The species getter returns its receiver unchanged. A primitive species
/// must stop chaining before a reaction is registered.
#[test]
fn primitive_species_stops_chaining() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(
            &realm,
            include_str!("guest_cases/primitive_species_stops_chaining.js"),
        ),
        Value::Boolean(true),
    );
    assert!(!run(realm.run_next_job()).unwrap());
}

/// A revoked thenable rejects on lookup without queuing an adoption job.
/// A later call to either resolver cannot replace that rejection.
#[test]
fn revoked_thenable_consumes_the_resolving_pair() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(
            &realm,
            include_str!("guest_cases/revoked_thenable_consumes_the_resolving_pair.js"),
        ),
        Value::Number(0.0),
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(
        eval(&realm, include_str!("guest_cases/read_seen.js")),
        Value::Number(1.0)
    );
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Try passes arbitrarily many arguments in order, calls synchronously,
/// and preserves the identity of a returned promise of the same constructor.
#[test]
fn try_identity_and_order() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        include_str!("guest_cases/try_identity_and_order.js"),
    );
    assert_eq!(result, Value::Boolean(true));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// The embedder may call a retained resolver after compilation and
/// evaluation. A throwing reaction propagates identity to a later job.
#[test]
fn retained_resolver_and_throwing_reaction() {
    let realm = Realm::new(&Local, &Policy::default());
    let Some(resolve) = eval_value(
        &realm,
        include_str!("guest_cases/retained_resolver_and_throwing_reaction.js"),
    )
    .object() else {
        panic!("missing resolver")
    };
    assert!(!run(realm.run_next_job()).unwrap());
    let item = eval_value(&realm, include_str!("guest_cases/read_item.js"));
    assert_eq!(
        run(realm.call(resolve, ValueHandle::Null, &[item]))
            .unwrap()
            .raw(),
        Value::Undefined
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(
        eval(&realm, include_str!("guest_cases/read_ok.js")),
        Value::Boolean(false)
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(
        eval(&realm, include_str!("guest_cases/read_ok.js")),
        Value::Boolean(true)
    );
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Settling two dormant reactions requires two available job slots at
/// once. Guest code cannot catch exhaustion or resume a retired realm.
#[test]
fn settlement_enforces_the_ready_quota() {
    let program = run(compile(
        &Local,
        include_str!("guest_cases/settlement_enforces_the_ready_quota.js"),
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for mut policy in [Policy::default(), Policy::permissive()] {
        for n in [0, 1, 2] {
            policy.set(Resource::Jobs, Limit::Finite(n));
            let realm = Realm::new(&Local, &policy);
            let result = run(realm.execute(&program));
            if n < 2 {
                assert!(matches!(
                    result,
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Jobs)))
                ));
                assert!(matches!(
                    run(realm.run_next_job()),
                    Err(ExecutionError::Fault(Fault::InvalidState))
                ));
            } else {
                result.unwrap();
                assert!(run(realm.run_next_job()).unwrap());
                assert!(run(realm.run_next_job()).unwrap());
                assert!(!run(realm.run_next_job()).unwrap());
            }
        }
    }
}

/// A suspended chain that constructs and iterates a new Promise consumes
/// its original budget. Guest catch cannot turn exhaustion into completion.
#[test]
fn restored_combinator_job_respects_the_exact_remaining_fuel() {
    use std::pin::pin;

    let setup = run(compile(
        &Local,
        include_str!("guest_cases/restored_combinator_job_respects_the_exact_remaining_fuel.js"),
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        for codec in [Encoding::Fixed, Encoding::Varint] {
            let realm = Realm::new(&Local, &policy);
            assert_eq!(
                run(pin!(realm.execute(&setup))).unwrap(),
                Value::Number(0.0)
            );
            let mut before = Output::new(codec);
            let cut = realm.snapshot(&mut before).unwrap();
            let start = cut.budget().used(Resource::Fuel);
            assert!(run(pin!(realm.run_next_job())).unwrap());
            let mut after = Output::new(codec);
            let boundary = realm
                .snapshot(&mut after)
                .unwrap()
                .budget()
                .used(Resource::Fuel);
            assert!(boundary > start + 1);
            for _ in 0..2 {
                assert!(run(pin!(realm.run_next_job())).unwrap());
            }
            assert!(!run(pin!(realm.run_next_job())).unwrap());
            assert_eq!(
                eval(&realm, include_str!("guest_cases/read_seen.js")),
                Value::Number(9.0)
            );
            for ceiling in [
                start,
                start + (boundary - start) / 2,
                boundary - 1,
                boundary,
                boundary + 1,
            ] {
                let mut stricter = policy.clone();
                stricter.set(Resource::Fuel, Limit::Finite(ceiling));
                let restored = run(pin!(Realm::restore(
                    &Local,
                    &stricter,
                    &cut,
                    &mut before.input()
                )))
                .unwrap();
                if ceiling >= boundary {
                    assert!(run(pin!(restored.run_next_job())).unwrap());
                    let mut actual = Output::new(codec);
                    let state = restored.snapshot(&mut actual).unwrap();
                    assert_eq!(actual.bytes(), after.bytes());
                    assert_eq!(state.budget().used(Resource::Fuel), boundary);
                }
                assert!(jillclimb_host::poll(pin!(restored.run_next_job())).is_pending());
            }
        }
    }
}

/// Repeated adoption makes progress one job at a time with a constant
/// guest-frame quota and a 128 KiB native stack.
#[test]
fn thenable_chain_fits_a_small_stack() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut policy = Policy::default();
            policy.set(Resource::Frames, Limit::Finite(8));
            policy.set(Resource::Jobs, Limit::Finite(1));
            let realm = Realm::new(&Local, &policy);
            eval(
                &realm,
                include_str!("guest_cases/thenable_chain_fits_a_small_stack.js"),
            );
            for _ in 0..257 {
                assert!(run(realm.run_next_job()).unwrap());
            }
            assert!(!run(realm.run_next_job()).unwrap());
            assert_eq!(
                eval(&realm, include_str!("guest_cases/read_finalvalue.js")),
                Value::Number(17.0)
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Generic Promise methods construct with a fresh executor and then
/// call the captured function, ignoring its own return value.
#[test]
fn custom_promise_constructor() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        include_str!("guest_cases/custom_promise_constructor.js"),
    );
    assert_eq!(result, Value::Boolean(true));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// An invalid pair is recorded without throwing. A second initialization
/// throws immediately, and the constructor's own throw takes precedence.
#[test]
fn capability_executor_reentry_and_throw_order() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        include_str!("guest_cases/capability_executor_reentry_and_throw_order.js"),
    );
    assert_eq!(result, Value::Number(29.0));
    let result = eval(
        &realm,
        include_str!("guest_cases/capability_executor_reentry_and_throw_order_2.js"),
    );
    assert_eq!(result, Value::Number(312.0));
}

/// Then selects the guest species constructor and defers settlement of
/// its result capability until the reaction job runs.
#[test]
fn then_calls_custom_species() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        include_str!("guest_cases/then_calls_custom_species.js"),
    );
    assert_eq!(result, Value::Boolean(true));
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(
        eval(&realm, include_str!("guest_cases/read_seen.js")),
        Value::Number(-18.0)
    );
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Successful cleanup preserves the original result and object identity.
/// Throwing cleanup or a rejected cleanup promise overrides that result.
#[test]
fn finally_preserves_or_overrides_the_original() {
    for (method, callback, expected) in [
        (
            "resolve",
            include_str!("guest_cases/finally_preserves_or_overrides_the_original.js"),
            11,
        ),
        (
            "reject",
            include_str!("guest_cases/finally_preserves_or_overrides_the_original_2.js"),
            12,
        ),
        (
            "resolve",
            include_str!("guest_cases/finally_preserves_or_overrides_the_original_3.js"),
            13,
        ),
        (
            "reject",
            include_str!("guest_cases/finally_preserves_or_overrides_the_original_4.js"),
            13,
        ),
    ] {
        let realm = Realm::new(&Local, &Policy::default());
        let src = format!(
            include_str!("guest_cases/finally_preserves_or_overrides_the_original.js.in"),
            method = method,
            callback = callback
        );
        assert_eq!(eval(&realm, &src), Value::Number(0.0));
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(
            eval(&realm, include_str!("guest_cases/read_seen.js")),
            Value::Number(10.0)
        );
        for _ in 0..8 {
            if !run(realm.run_next_job()).unwrap() {
                break;
            }
        }
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(
            eval(&realm, include_str!("guest_cases/read_seen.js")),
            Value::Number(f64::from(expected))
        );
    }
}

/// Generic finally looks up then dynamically. A callable receives no
/// arguments and the completion thunk has an empty name and arity zero.
#[test]
fn finally_on_a_guest_receiver() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        include_str!("guest_cases/finally_on_a_guest_receiver.js"),
    );
    assert_eq!(result, Value::Boolean(true));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Finally captures a constructor from verified code and invokes the
/// internal `PromiseResolve` even when that constructor has no resolve method.
#[test]
fn finally_uses_the_guest_species() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        include_str!("guest_cases/finally_uses_the_guest_species.js"),
    );
    assert_eq!(result, Value::Boolean(true));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// An arrow species causes a `TypeError` before accessing then, including
/// when the cleanup argument is non-callable.
#[test]
fn arrow_species_is_not_a_constructor() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        include_str!("guest_cases/arrow_species_is_not_a_constructor.js"),
    );
    assert_eq!(result, Value::Number(1.0));
}

/// Only the first input to settle wins. An empty race remains pending
/// even while a separate race completes with a rejection.
#[test]
fn race_waits_for_the_first_settlement() {
    let realm = Realm::new(&Local, &Policy::default());
    let initial = eval(
        &realm,
        include_str!("guest_cases/race_waits_for_the_first_settlement.js"),
    );
    assert_eq!(initial, Value::Number(0.0));
    for _ in 0..3 {
        assert!(run(realm.run_next_job()).unwrap());
    }
    assert!(!run(realm.run_next_job()).unwrap());
    assert_eq!(
        eval(&realm, include_str!("guest_cases/read_seen.js")),
        Value::Number(-3.0)
    );
}

/// Race caches the constructor's resolve method. A consumer throw
/// closes the iterator, preserving the original reason over a close throw.
#[test]
fn race_closes_only_on_a_consumer_error() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        include_str!("guest_cases/race_closes_only_on_a_consumer_error.js"),
    );
    assert_eq!(result, Value::Boolean(true));
    assert_eq!(
        eval(
            &realm,
            include_str!("guest_cases/race_closes_only_on_a_consumer_error_2.js")
        ),
        Value::Number(2.0)
    );
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Failure to invoke a thenable closes the iterator. A close failure
/// preserves the original reason, but a throwing reject escapes the call.
#[test]
fn combinator_close_and_reject_precedence() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        include_str!("guest_cases/combinator_close_and_reject_precedence.js"),
    );
    assert_eq!(result, Value::Boolean(true));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Revocation by the capability constructor makes the next resolve
/// lookup fail before touching the iterable. No work may escape as a job.
#[test]
fn revoked_combinator_rejects_before_open() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        include_str!("guest_cases/revoked_combinator_rejects_before_open.js"),
    );
    assert_eq!(result, Value::Boolean(true));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Ordered combinators preserve the input order and object identities,
/// even when the second deferred input settles first.
#[test]
fn ordered_combinators_capture_each_outcome() {
    let realm = Realm::new(&Local, &Policy::default());
    eval(
        &realm,
        include_str!("guest_cases/ordered_combinators_capture_each_outcome.js"),
    );
    for _ in 0..12 {
        assert!(run(realm.run_next_job()).unwrap());
    }
    assert!(!run(realm.run_next_job()).unwrap());
    assert_eq!(
        eval(
            &realm,
            include_str!("guest_cases/ordered_combinators_capture_each_outcome_2.js")
        ),
        Value::Boolean(true)
    );
}

/// Synchronous invocations cannot complete the aggregate until the
/// iterator finishes. Paired settlement callbacks share their one-shot bit.
#[test]
fn synchronous_then_cannot_finalize_early() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        include_str!("guest_cases/synchronous_then_cannot_finalize_early.js"),
    );
    assert_eq!(result, Value::Boolean(true));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Empty arrays complete without jobs. A throwing result callback
/// is routed through the result capability's rejection function.
#[test]
fn empty_combinators_and_throwing_capabilities() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        include_str!("guest_cases/empty_combinators_and_throwing_capabilities.js"),
    );
    assert_eq!(result, Value::Number(12123.0));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Calling the final element outside iteration forwards the capability's
/// completion. Re-entering a consumed callback cannot deliver twice.
#[test]
fn escaped_element_forwards_result_once() {
    let realm = Realm::new(&Local, &Policy::default());
    let result = eval(
        &realm,
        include_str!("guest_cases/escaped_element_forwards_result_once.js"),
    );
    assert_eq!(result, Value::Boolean(true));
    assert_eq!(
        eval(
            &realm,
            include_str!("guest_cases/escaped_element_forwards_result_once_2.js")
        ),
        Value::Boolean(true)
    );
}

/// The final `any` rejection and either final `allSettled` callback
/// return the result of calling the capability, including its object identity.
#[test]
fn escaped_settlement_returns_the_capability_result() {
    let realm = Realm::new(&Local, &Policy::default());
    let seen = eval(
        &realm,
        include_str!("guest_cases/escaped_settlement_returns_the_capability_result.js"),
    );
    assert_eq!(seen, Value::Boolean(true));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Both encodings preserve partially filled collections, queued cleanup
/// thunks, shared values and the exact work spent by the remaining jobs.
#[test]
fn restore_partial_aggregates_and_cleanup() {
    let policy = Policy::default();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        for jobs in [1, 3] {
            let original = Realm::new(&Local, &policy);
            eval(
                &original,
                include_str!("guest_cases/restore_partial_aggregates_and_cleanup.js"),
            );
            for _ in 0..jobs {
                assert!(run(original.run_next_job()).unwrap());
            }
            let mut out = Output::new(encoding);
            let checkpoint = original.snapshot(&mut out).unwrap();
            let mut stricter = Policy::permissive();
            stricter.set(Resource::Jobs, Limit::Finite(0));
            assert!(matches!(
                run(Realm::restore(
                    &Local,
                    &stricter,
                    &checkpoint,
                    &mut out.input()
                )),
                Err(jillclimb::SnapshotError::Fault(Fault::Exhausted(
                    Resource::Jobs
                )))
            ));
            let restored = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut out.input(),
            ))
            .unwrap();
            for realm in [&original, &restored] {
                for _ in jobs..7 {
                    assert!(run(realm.run_next_job()).unwrap());
                }
                assert!(!run(realm.run_next_job()).unwrap());
                assert_eq!(
                    eval(
                        realm,
                        include_str!("guest_cases/restore_partial_aggregates_and_cleanup_2.js")
                    ),
                    Value::Boolean(true)
                );
            }
            let mut before = Output::new(encoding);
            let mut after = Output::new(encoding);
            let a = original.snapshot(&mut before).unwrap();
            let b = restored.snapshot(&mut after).unwrap();
            assert_eq!(before.bytes(), after.bytes());
            for &resource in Resource::ALL {
                assert_eq!(a.budget().used(resource), b.budget().used(resource));
            }
        }
    }
}

/// A rejected callback for an already fulfilled element must not
/// account for a different, still-pending element after a checkpoint.
#[test]
fn opposite_callback_never_completes_a_pending_element() {
    let policy = Policy::default();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        eval(
            &original,
            include_str!("guest_cases/opposite_callback_never_completes_a_pending_element.js"),
        );
        let mut output = Output::new(encoding);
        let checkpoint = original.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for realm in [&original, &restored] {
            assert_eq!(
                eval(
                    realm,
                    include_str!(
                        "guest_cases/opposite_callback_never_completes_a_pending_element_2.js"
                    )
                ),
                Value::Number(0.0)
            );
            assert_eq!(
                eval(
                    realm,
                    include_str!(
                        "guest_cases/opposite_callback_never_completes_a_pending_element_3.js"
                    )
                ),
                Value::Boolean(true)
            );
            assert!(!run(realm.run_next_job()).unwrap());
        }
    }
}

/// A borrowed catch and a combinator's Invoke both send the primitive
/// receiver to the inherited getter and to the resulting then function.
#[test]
fn primitive_then_keeps_its_receiver() {
    let realm = Realm::new(&Local, &Policy::default());
    let seen = eval(
        &realm,
        include_str!("guest_cases/primitive_then_keeps_its_receiver.js"),
    );
    assert_eq!(seen, Value::Boolean(true));
    assert!(!run(realm.run_next_job()).unwrap());
}

/// The prototype getter can revoke the new target. Only a non-object
/// result requires `GetFunctionRealm`, and an invalid executor reads nothing.
#[test]
fn derived_constructor_checks_realm_only_for_fallback() {
    let realm = Realm::new(&Local, &Policy::default());
    let seen = eval(
        &realm,
        include_str!("guest_cases/derived_constructor_checks_realm_only_for_fallback.js"),
    );
    assert_eq!(seen, Value::Boolean(true));
}

/// An inherited then trap cannot re-settle the claimed resolver. The
/// reactions it attaches join the original FIFO even on abrupt completion.
#[test]
fn inherited_proxy_getter_can_attach_but_cannot_resettle() {
    let realm = Realm::new(&Local, &Policy::default());
    let seen = eval(
        &realm,
        include_str!("guest_cases/inherited_proxy_getter_can_attach_but_cannot_resettle.js"),
    );
    assert_eq!(seen, Value::Number(0.0));
    for expected in [1.0, 12.0, 123.0] {
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(
            eval(&realm, include_str!("guest_cases/read_trace.js")),
            Value::Number(expected)
        );
    }
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Species selection, custom capability construction and `GetPromiseResolve`
/// visit the constructor proxy in the specified order with its own receiver.
#[test]
fn proxy_species_and_aggregate_constructor() {
    let realm = Realm::new(&Local, &Policy::default());
    let seen = eval(
        &realm,
        include_str!("guest_cases/proxy_species_and_aggregate_constructor.js"),
    );
    assert_eq!(seen, Value::Boolean(true));
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(
        eval(&realm, include_str!("guest_cases/read_values.js")),
        Value::Number(6.0)
    );
    assert!(!run(realm.run_next_job()).unwrap());
}
