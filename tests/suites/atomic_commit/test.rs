//! Replay competing shared writes at a suspended guest `BigInt` allocation.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::io;
use std::pin::{Pin, pin};
use std::sync::atomic::AtomicU64;
use std::task::{Context, Waker};
use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Capability, CompileOptions, ExecutionError, Fault, Policy, Program, Realm, SharedId,
    SharedMemory, Value, compile,
};
use jillclimb_shared_probe::{Action, Probe, Purpose};

const SETUP: &str = "var b = new SharedArrayBuffer(8), s = new BigInt64Array(b), \
    u = new BigUint64Array(b), n = new Uint32Array(b), trace = 0; b";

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
                let first = SharedMemory::new(&mut a, 8, None).unwrap();
                let second = SharedMemory::new(&mut b, 8, None).unwrap();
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
                "Atomics.add(s,idx,v)",
                "trace===12 && result===-1n && s[0]===0n",
            ),
            (
                "Atomics.compareExchange(s,idx,v,false)",
                "trace===12 && result===-1n && s[0]===-1n",
            ),
            (
                "Atomics.exchange(u,idx,v)",
                "trace===12 && result===18446744073709551615n && u[0]===1n",
            ),
            // A load and a failed guest comparison linearize at the read.
            (
                "Atomics.load(s,idx)",
                "trace===1 && result===1n && s[0]===-1n",
            ),
            (
                "Atomics.compareExchange(s,idx,false,v)",
                "trace===12 && result===1n && s[0]===-1n",
            ),
            (
                "Atomics.store(s,idx,'18446744073709551618')",
                "trace===1 && result===18446744073709551618n && s[0]===2n",
            ),
        ] {
            stores(|probe, other| {
                let realm = bind(probe, &policy, 0);
                check(&realm, "n[0]=1; n[0]===1");
                let program = script(&format!(
                    "var idx = {{valueOf() {{trace=trace*10+1; return 0;}}}}, \
                     v = {{valueOf() {{trace=trace*10+2; return true;}}}}; \
                     var result={operation}; result"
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
                        check(&rival, "n[0]===1 && Atomics.store(s,0,'-1')===-1n");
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
            "Atomics.add(s,0,true)",
            "Atomics.store(s,0,true)",
            "Atomics.store(u,0,'18446744073709551618')",
        ] {
            let program = script(&format!("try {{ {operation} }} catch (_) {{ 1 }}"));
            for action in [Action::Refuse, Action::Short, Action::Long] {
                stores(|probe, other| {
                    let realm = bind(probe, &policy, 0);
                    let observer = bind(other, &policy, 1);
                    check(&observer, "n[0]=7; n[0]===7");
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
                    check(&observer, "Atomics.load(s,0)===7n");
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
        let program = script("Atomics.store(n,0,7); try { Atomics.add(s,0,true) } catch (_) { 1 }");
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
                    check(&original, "n[0]===7");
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
                check(&original, "Atomics.load(s,0)===7n");
                check(&substitute, "Atomics.load(s,0)===0n");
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

    let update = script(
        "var v = {valueOf() { trace++; return true; }}; \
         try { var prior = Atomics.xor(u, 0, v); prior } catch (_) { 0 }",
    );
    for policy in [Policy::default(), Policy::permissive()] {
        for last in [Last::Fresh, Last::Retained, Last::Refused] {
            stores(|probe, other| {
                let realm = bind(probe, &policy, 0);
                let rival = bind(other, &policy, 1);
                let Value::BigInt(first) =
                    run(realm.execute(&script("var saved = 5n; saved"))).unwrap()
                else {
                    panic!("missing retained integer")
                };
                check(&rival, "n[0] = 7; n[0] === 7");
                let mut pending = pin!(realm.execute(&update));
                probe.arm(Purpose::BigInt, Action::Pause);
                suspend(pending.as_mut());
                check(&rival, "Atomics.store(n, 1, 2147483648) === 2147483648");
                probe.arm(Purpose::BigInt, Action::Pause);
                suspend(pending.as_mut());
                check(&rival, "n[0] === 7 && n[1] === 2147483648");
                if matches!(last, Last::Retained) {
                    check(&rival, "n[1] = 0; n[0] = 5; n[0] === 5");
                } else {
                    check(&rival, "n[0] = 8; n[0] === 8");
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
                            "trace === 1 && saved === 5n && prior === 9223372036854775816n",
                        );
                        check(&rival, "n[0] === 9 && n[1] === 2147483648");
                    }
                    Last::Retained => {
                        assert_eq!(result.unwrap(), Value::BigInt(first));
                        check(&realm, "trace === 1 && prior === saved");
                        check(&rival, "n[0] === 4 && n[1] === 0");
                    }
                    Last::Refused => {
                        let Err(ExecutionError::Fault(Fault::Host(error))) = result else {
                            panic!("retry escaped refusal")
                        };
                        assert_eq!(error.kind(), io::ErrorKind::OutOfMemory);
                        check(&rival, "n[0] === 8 && n[1] === 2147483648");
                    }
                }
            });
        }
    }
}
