//! Restore live `RegExp` string iterators and realm-local legacy match history.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::Poll;

use jillclimb::{
    CompileOptions, ExtensionHost, FuelPump, Host, Limit, Policy, PumpError, Realm, Request,
    Resource, Value, ValueHandle, compile,
};
use jillclimb_host::{Local, RealmFuel, poll, run};
use jillclimb_snapshot_examples::{Encoding, Output};

#[derive(Default)]
struct Metered {
    pump: FuelPump<RealmFuel>,
    checks: AtomicUsize,
}

impl Host for Metered {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.checks.fetch_add(1, Ordering::Relaxed);
        false
    }

    fn refill(
        &self,
        request: Request,
    ) -> impl Future<Output = Result<NonZeroUsize, PumpError>> + Send {
        self.pump.refill(request)
    }
}

impl ExtensionHost for Metered {}

jillclimb_host::implement_storage!(Metered);

/// A failed clone must not let the next allocation reuse the exception's
/// identity. The caught diagnostic stays live across calls and checkpoints.
#[test]
fn failed_match_all_clone() {
    restore_before_each_call(String::from(include_str!(
        "snapshot_cases/failed_match_all_clone.js"
    )));
}

/// A custom matcher, getter and closure share aliases across restore.
/// The saved iterator retains its modes even after the flags change.
#[test]
fn custom_matcher() {
    let source = String::from(include_str!("snapshot_cases/custom_matcher.js"));
    let program = run(compile(
        &Local,
        &source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    drop(source);
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let original = Realm::new(&Local, &policy);
            let Some(step) = run(original.execute_owned_object(&program)).unwrap() else {
                panic!()
            };
            let mut saved = Output::new(encoding);
            let checkpoint = original.snapshot(&mut saved).unwrap();
            let spent = checkpoint.budget().used(Resource::Fuel);
            let mut limited = policy.clone();
            limited.set(Resource::Fuel, Limit::Finite(spent));
            let denied = run(Realm::restore(
                &Local,
                &limited,
                &checkpoint,
                &mut saved.input(),
            ))
            .unwrap();
            let stopped = denied
                .restored_object(checkpoint.object(step.key()).unwrap())
                .unwrap();
            assert!(
                poll(denied.call(
                    denied.object_handle(&stopped).unwrap(),
                    ValueHandle::Undefined,
                    &[]
                ))
                .is_pending()
            );
            let resumed = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut saved.input(),
            ))
            .unwrap();
            let restored = resumed
                .restored_object(checkpoint.object(step.key()).unwrap())
                .unwrap();
            for (realm, step) in [(&original, &step), (&resumed, &restored)] {
                for expected in [2220.0, 3221.0, 3221.0] {
                    assert_eq!(
                        run(realm.call(
                            realm.object_handle(step).unwrap(),
                            ValueHandle::Undefined,
                            &[]
                        ))
                        .unwrap()
                        .raw(),
                        Value::Number(expected)
                    );
                }
            }
            let mut before = Output::new(encoding);
            let left = original.snapshot(&mut before).unwrap();
            let mut after = Output::new(encoding);
            let right = resumed.snapshot(&mut after).unwrap();
            assert_eq!(before.bytes(), after.bytes());
            for &resource in Resource::ALL {
                assert_eq!(left.budget().used(resource), right.budget().used(resource));
            }
        }
    }
}

/// Both codecs preserve the original subject, a replaced input, invalidated
/// statics, a retained getter and the legacy bit on a derived instance.
#[test]
fn legacy_match_history() {
    let source = String::from(include_str!("snapshot_cases/legacy_match_history.js"));
    restore_before_each_call(source);
}

/// A failed native exec leaves history untouched. A successful exec followed
/// by failed empty-match advancement saves history. Neither finishes the iterator.
#[test]
fn failed_writes_to_species_matchers() {
    restore_before_each_call(String::from(include_str!(
        "snapshot_cases/failed_writes_to_species_matchers.js"
    )));
}

fn restore_before_each_call(source: String) {
    let program = run(compile(
        &Local,
        &source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    drop(source);
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let original = Realm::new(&Local, &policy);
            let Some(step) = run(original.execute_owned_object(&program)).unwrap() else {
                panic!("expected step closure")
            };
            for _ in 0..3 {
                let mut saved = Output::new(encoding);
                let checkpoint = original.snapshot(&mut saved).unwrap();
                let resumed = run(Realm::restore(
                    &Local,
                    &policy,
                    &checkpoint,
                    &mut saved.input(),
                ))
                .unwrap();
                let restored = resumed
                    .restored_object(checkpoint.object(step.key()).unwrap())
                    .unwrap();
                for (realm, step) in [(&original, &step), (&resumed, &restored)] {
                    assert_eq!(
                        run(realm.call(
                            realm.object_handle(step).unwrap(),
                            ValueHandle::Undefined,
                            &[]
                        ))
                        .unwrap()
                        .raw(),
                        Value::Boolean(true)
                    );
                }
                let mut before = Output::new(encoding);
                let left = original.snapshot(&mut before).unwrap();
                let mut after = Output::new(encoding);
                let right = resumed.snapshot(&mut after).unwrap();
                assert_eq!(before.bytes(), after.bytes());
                for &resource in Resource::ALL {
                    assert_eq!(left.budget().used(resource), right.budget().used(resource));
                }
            }
        }
    }
}

/// Both intrinsic exec and string replacement park inside a backtracking search.
/// Minimum grants reproduce the uninterrupted result, side effects and fuel cost.
#[test]
fn backtracking_resumes_with_exact_fuel() {
    for expr in [
        include_str!("snapshot_cases/backtracking_resumes_with_exact_fuel.raw.js"),
        include_str!("snapshot_cases/backtracking_resumes_with_exact_fuel_2.raw.js"),
    ] {
        let host = Metered::default();
        let mut policy = Policy::permissive();
        let setup = run(compile(
            &host,
            include_str!("snapshot_cases/backtracking_resumes_with_exact_fuel_3.js"),
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        let code = run(compile(
            &host,
            &format!(
                include_str!("snapshot_cases/backtracking_resumes_with_exact_fuel.js.in"),
                expr = expr
            ),
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        let realm = Realm::new(&host, &policy);
        run(realm.execute(&setup)).unwrap();
        let mut out = Output::new(Encoding::Fixed);
        let saved = realm.snapshot(&mut out).unwrap();
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
        let mut expected = Output::new(Encoding::Fixed);
        let complete = realm.snapshot(&mut expected).unwrap();
        policy.set(
            Resource::Fuel,
            Limit::Finite(saved.budget().used(Resource::Fuel)),
        );
        let restored = run(Realm::restore(&host, &policy, &saved, &mut out.input())).unwrap();
        let mut task = pin!(restored.execute(&code));
        let mut consecutive = 0;
        let mut longest = 0;
        loop {
            if let Poll::Ready(result) = poll(task.as_mut()) {
                assert_eq!(result.unwrap(), Value::Boolean(true));
                break;
            }
            let ticket = host.pump.request().unwrap();
            let request = ticket.request();
            assert_eq!(request.resource(), Resource::Fuel);
            if request.minimum().get() == 1 {
                consecutive += 1;
                longest = longest.max(consecutive);
            } else {
                consecutive = 0;
            }
            ticket.grant(request.minimum()).unwrap();
        }
        // Charging the entire search on return would not produce these pauses.
        assert!(longest > 100, "{expr}");
        let mut actual = Output::new(Encoding::Fixed);
        let resumed = restored.snapshot(&mut actual).unwrap();
        assert_eq!(actual.bytes(), expected.bytes());
        assert_eq!(
            resumed.budget().used(Resource::Fuel),
            complete.budget().used(Resource::Fuel)
        );
    }
}

/// Both construction and intrinsic exec must park during named-capture
/// validation. Resuming must neither repeat guest effects nor add fuel.
#[test]
fn nested_named_alternatives_resume() {
    let captures = 128;
    let pattern = format!(
        "{}(?<x>a){}",
        "(?<x>a)|(?:".repeat(captures - 1),
        ")".repeat(captures - 1)
    );
    let host = Metered::default();
    let mut policy = Policy::default();
    let reference = Realm::new(&host, &policy);
    policy.set(Resource::Fuel, Limit::Finite(0));
    let limited = Realm::new(&host, &policy);
    let mut runs = [(0, 0); 2];
    for ((peak, pauses), source) in runs.iter_mut().zip([
        format!(
            include_str!("snapshot_cases/nested_named_alternatives_resume.js.in"),
            pattern = pattern
        ),
        String::from(include_str!(
            "snapshot_cases/nested_named_alternatives_resume.js"
        )),
    ]) {
        let code = run(compile(&host, &source, CompileOptions::default(), &policy)).unwrap();
        assert_eq!(run(reference.execute(&code)).unwrap(), Value::Boolean(true));
        let mut task = pin!(limited.execute(&code));
        loop {
            // Cancellation checks measure work already done in this poll,
            // not the size of a prepayment requested for the next one.
            host.checks.store(0, Ordering::Relaxed);
            let result = poll(task.as_mut());
            *peak = (*peak).max(host.checks.load(Ordering::Relaxed));
            if let Poll::Ready(result) = result {
                assert_eq!(result.unwrap(), Value::Boolean(true));
                break;
            }
            let ticket = host.pump.request().unwrap();
            let request = ticket.request();
            assert_eq!(request.resource(), Resource::Fuel);
            *pauses += 1;
            ticket.grant(request.minimum()).unwrap();
        }
        assert_eq!(
            limited.used(Resource::Fuel).unwrap(),
            reference.used(Resource::Fuel).unwrap()
        );
    }
    // Allow linear scans and realm setup, but not all pairs of captures
    // and their enclosing branches in one poll. Require enough pauses to
    // rule out just initializing the matcher's one frame per capture.
    assert!(
        runs.into_iter()
            .all(|(peak, pauses)| peak < 32 * pattern.len() && pauses >= 2 * captures),
        "{runs:?}"
    );
}
