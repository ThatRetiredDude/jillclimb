//! Replay competing shared writes at a suspended guest `BigInt` allocation.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::io;
use std::pin::{Pin, pin};
use std::sync::atomic::AtomicU64;
use std::task::{Context, Waker};
use std::thread;

use jillclimb::{
    Capability, CompileOptions, ExecutionError, Fault, Policy, Program, Realm, SharedId,
    SharedMemory, Value, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_shared_probe::{Action, Probe, Purpose};

static BLOCKS: jillclimb::SharedBlocks = jillclimb::SharedBlocks::new();

const SETUP: &str = include_str!("cases/setup.js");

#[derive(Clone, Copy)]
enum Interrupt {
    Drop,
    Cancel,
    CancelLookup,
    Revoke,
    Retarget,
}

fn script(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap()
}

fn bind<'a, 'b>(probe: &'a Probe<'b>, policy: &Policy, key: u64) -> Realm<'a, Probe<'b>> {
    let realm = Realm::new(probe, policy);
    let Some(object) = run(realm.execute_object(&script(SETUP))).unwrap() else {
        panic!("missing buffer");
    };
    jillclimb_host::run(realm.bind_shared(object, SharedId::new(key))).unwrap();
    realm
}

fn check(realm: &Realm<'_, Probe<'_>>, source: &str) {
    assert_eq!(
        run(realm.execute(&script(source))).unwrap(),
        Value::Boolean(true),
        "{source}"
    );
}

fn stores(test: impl FnOnce(&Probe<'_>, &Probe<'_>) + Send) {
    thread::scope(|scope| {
        thread::Builder::new()
            .stack_size(128 * 1024)
            .spawn_scoped(scope, move || {
                let mut a = [AtomicU64::new(0)];
                let mut b = [AtomicU64::new(0)];
                let first = SharedMemory::new(&BLOCKS, &mut a, 8, None).unwrap();
                let second = SharedMemory::new(&BLOCKS, &mut b, 8, None).unwrap();
                test(&Probe::new(&first, &second), &Probe::new(&first, &second));
            })
            .unwrap();
    });
}

/// Poll on a separate stack, then return the suspended future to the
/// calling thread for resumption or drop. This requires a movable future.
fn suspend<F>(pending: Pin<&mut F>)
where
    F: Future + Send,
{
    thread::scope(|scope| {
        thread::Builder::new()
            .stack_size(128 * 1024)
            .spawn_scoped(scope, move || {
                let mut context = Context::from_waker(Waker::noop());
                assert!(pending.poll(&mut context).is_pending());
            })
            .unwrap();
    });
}

/// A write on another thread while the old value is being interned forces
/// a genuine update to retry, without repeating index or operand effects.
#[test]
fn competing_write_during_reservation() {
    for policy in [Policy::default(), Policy::permissive()] {
        for (operation, expected) in [
            (
                include_str!("cases/competing_write_during_reservation.js"),
                include_str!("cases/competing_write_during_reservation_2.js"),
            ),
            (
                include_str!("cases/competing_write_during_reservation_3.js"),
                include_str!("cases/competing_write_during_reservation_4.js"),
            ),
            (
                include_str!("cases/competing_write_during_reservation_5.js"),
                include_str!("cases/competing_write_during_reservation_6.js"),
            ),
            // A load and a failed guest comparison linearize at the read.
            (
                include_str!("cases/competing_write_during_reservation_7.js"),
                include_str!("cases/competing_write_during_reservation_8.js"),
            ),
            (
                include_str!("cases/competing_write_during_reservation_9.js"),
                include_str!("cases/competing_write_during_reservation_10.js"),
            ),
            (
                include_str!("cases/competing_write_during_reservation_11.js"),
                include_str!("cases/competing_write_during_reservation_12.js"),
            ),
        ] {
            stores(|probe, other| {
                let realm = bind(probe, &policy, 0);
                check(
                    &realm,
                    include_str!("cases/competing_write_during_reservation_13.js"),
                );
                let program = script(&format!(
                    include_str!("cases/competing_write_during_reservation.js.in"),
                    operation = operation
                ));
                probe.arm(Purpose::BigInt, Action::Pause);
                let mut pending = pin!(realm.execute(&program));
                suspend(pending.as_mut());
                assert!(matches!(
                    run(realm.execute(&program)),
                    Err(ExecutionError::Busy)
                ));
                thread::scope(|scope| {
                    scope.spawn(|| {
                        let rival = bind(other, &policy, 1);
                        check(
                            &rival,
                            include_str!("cases/competing_write_during_reservation_14.js"),
                        );
                    });
                });
                assert!(matches!(run(pending), Ok(Value::BigInt(_))), "{operation}");
                check(&realm, expected);
            });
        }
    }
}

/// Host refusal and invalid `BigInt` storage bypass guest catch handlers.
/// No agent observes a write whose result storage failed admission.
#[test]
fn storage_failure_precedes_commit() {
    for policy in [Policy::default(), Policy::permissive()] {
        for operation in [
            include_str!("cases/storage_failure_precedes_commit.js"),
            include_str!("cases/storage_failure_precedes_commit_2.js"),
            include_str!("cases/storage_failure_precedes_commit_3.js"),
        ] {
            let program = script(&format!(
                include_str!("cases/storage_failure_precedes_commit.js.in"),
                operation = operation
            ));
            for action in [Action::Refuse, Action::Short, Action::Long] {
                stores(|probe, other| {
                    let realm = bind(probe, &policy, 0);
                    let observer = bind(other, &policy, 1);
                    check(
                        &observer,
                        include_str!("cases/storage_failure_precedes_commit_4.js"),
                    );
                    probe.arm(Purpose::BigInt, action);
                    match (action, run(realm.execute(&program))) {
                        (Action::Refuse, Err(ExecutionError::Fault(Fault::Host(error)))) => {
                            assert_eq!(error.kind(), io::ErrorKind::OutOfMemory);
                        }
                        (
                            Action::Short | Action::Long,
                            Err(ExecutionError::Fault(Fault::Capacity)),
                        ) => {}
                        outcome => panic!("{operation}: {outcome:?}"),
                    }
                    check(
                        &observer,
                        include_str!("cases/storage_failure_precedes_commit_5.js"),
                    );
                });
            }
        }
    }
}

/// Recheck cancellation and the original grant after every suspension.
/// An earlier committed write survives, while the suspended write affects
/// neither the original block nor a newly substituted one.
#[test]
fn interruption_is_local_to_the_current_write() {
    for policy in [Policy::default(), Policy::permissive()] {
        let program = script(include_str!(
            "cases/interruption_is_local_to_the_current_write.js"
        ));
        for signal in [
            Interrupt::Drop,
            Interrupt::Cancel,
            Interrupt::CancelLookup,
            Interrupt::Revoke,
            Interrupt::Retarget,
        ] {
            stores(|probe, other| {
                let realm = bind(probe, &policy, 0);
                let original = bind(other, &policy, 1);
                let substitute = bind(other, &policy, 2);
                probe.arm(Purpose::BigInt, Action::Pause);
                {
                    let mut pending = pin!(realm.execute(&program));
                    suspend(pending.as_mut());
                    check(
                        &original,
                        include_str!("cases/interruption_is_local_to_the_current_write_2.js"),
                    );
                    match signal {
                        Interrupt::Drop => {}
                        Interrupt::Cancel | Interrupt::CancelLookup => {
                            if matches!(signal, Interrupt::Cancel) {
                                probe.cancel();
                            } else {
                                probe.cancel_lookup();
                            }
                            assert!(matches!(
                                run(pending),
                                Err(ExecutionError::Fault(Fault::Cancelled))
                            ));
                        }
                        Interrupt::Revoke | Interrupt::Retarget => {
                            if matches!(signal, Interrupt::Revoke) {
                                probe.revoke();
                            } else {
                                probe.retarget();
                            }
                            assert!(matches!(
                                run(pending),
                                Err(ExecutionError::Fault(Fault::MissingCapability(
                                    Capability::SharedMemory
                                )))
                            ));
                        }
                    }
                }
                check(
                    &original,
                    include_str!("cases/storage_failure_precedes_commit_5.js"),
                );
                check(
                    &substitute,
                    include_str!("cases/interruption_is_local_to_the_current_write_3.js"),
                );
            });
        }
    }
}

/// Two overlapping 32-bit writes invalidate successive 64-bit candidates.
/// Only the winning integer may acquire an ID, and refusal on retry
/// must leave both of the other agent's writes intact.
#[test]
fn repeated_conflicts_discard_provisional_integers() {
    enum Last {
        Fresh,
        Retained,
        Refused,
    }

    let update = script(include_str!(
        "cases/repeated_conflicts_discard_provisional_integers.js"
    ));
    for policy in [Policy::default(), Policy::permissive()] {
        for last in [Last::Fresh, Last::Retained, Last::Refused] {
            stores(|probe, other| {
                let realm = bind(probe, &policy, 0);
                let rival = bind(other, &policy, 1);
                let Value::BigInt(first) = run(realm.execute(&script(include_str!(
                    "cases/repeated_conflicts_discard_provisional_integers_2.js"
                ))))
                .unwrap() else {
                    panic!("missing retained integer")
                };
                check(
                    &rival,
                    include_str!("cases/repeated_conflicts_discard_provisional_integers_3.js"),
                );
                let mut pending = pin!(realm.execute(&update));
                probe.arm(Purpose::BigInt, Action::Pause);
                suspend(pending.as_mut());
                check(
                    &rival,
                    include_str!("cases/repeated_conflicts_discard_provisional_integers_4.js"),
                );
                probe.arm(Purpose::BigInt, Action::Pause);
                suspend(pending.as_mut());
                check(
                    &rival,
                    include_str!("cases/repeated_conflicts_discard_provisional_integers_5.js"),
                );
                if matches!(last, Last::Retained) {
                    check(
                        &rival,
                        include_str!("cases/repeated_conflicts_discard_provisional_integers_6.js"),
                    );
                } else {
                    check(
                        &rival,
                        include_str!("cases/repeated_conflicts_discard_provisional_integers_7.js"),
                    );
                }
                if !matches!(last, Last::Fresh) {
                    probe.arm(Purpose::BigInt, Action::Refuse);
                }
                let result = run(pending);
                match last {
                    Last::Fresh => {
                        let Value::BigInt(id) = result.unwrap() else {
                            panic!("missing fresh integer")
                        };
                        assert_eq!(id.index(), first.index() + 1);
                        check(
                            &realm,
                            include_str!(
                                "cases/repeated_conflicts_discard_provisional_integers_8.js"
                            ),
                        );
                        check(
                            &rival,
                            include_str!(
                                "cases/repeated_conflicts_discard_provisional_integers_9.js"
                            ),
                        );
                    }
                    Last::Retained => {
                        assert_eq!(result.unwrap(), Value::BigInt(first));
                        check(
                            &realm,
                            include_str!(
                                "cases/repeated_conflicts_discard_provisional_integers_10.js"
                            ),
                        );
                        check(
                            &rival,
                            include_str!(
                                "cases/repeated_conflicts_discard_provisional_integers_11.js"
                            ),
                        );
                    }
                    Last::Refused => {
                        let Err(ExecutionError::Fault(Fault::Host(error))) = result else {
                            panic!("retry escaped refusal")
                        };
                        assert_eq!(error.kind(), io::ErrorKind::OutOfMemory);
                        check(
                            &rival,
                            include_str!(
                                "cases/repeated_conflicts_discard_provisional_integers_12.js"
                            ),
                        );
                    }
                }
            });
        }
    }
}
