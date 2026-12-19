//! Ordinary, overlapping and unaligned guest accesses to external storage.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::io;
use std::pin::pin;
use std::sync::Barrier;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Resume {
    Complete,
    Cancel,
    Revoke,
    Retarget,
    Drop,
}

fn script(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("{source} {e:?}"))
}

fn bind(realm: &Realm<'_, Probe<'_>>, name: &str, key: u64) {
    let declaration = script(&format!(include_str!("cases/bind.js.in"), name = name));
    let Some(id) = run(realm.execute_object(&declaration)).unwrap() else {
        panic!("expected shared buffer")
    };
    jillclimb_host::run(realm.bind_shared(id, SharedId::new(key))).unwrap();
}

fn check(realm: &Realm<'_, Probe<'_>>, source: &str) {
    let result = run(realm.execute(&script(source))).unwrap_or_else(|e| panic!("{source} {e:?}"));
    assert_eq!(result, Value::Boolean(true), "{source}");
}

fn blocks(test: impl Fn(&SharedMemory<'_>, &SharedMemory<'_>, &Policy)) {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut a = [const { AtomicU64::new(0) }; 8];
        let mut b = [const { AtomicU64::new(0) }; 8];
        let first = SharedMemory::new(&BLOCKS, &mut a, 32, Some(64)).unwrap();
        let second = SharedMemory::new(&BLOCKS, &mut b, 32, Some(64)).unwrap();
        test(&first, &second, &policy);
    }
}

/// On one shared block, set clones its source, slice reads preceding
/// writes and copyWithin reverses direction only for right overlap.
#[test]
fn alias_order() {
    blocks(|first, second, policy| {
        let host = Probe::new(first, second);
        let realm = Realm::new(&host, policy);
        bind(&realm, "a", 0);
        bind(&realm, "b", 1);
        check(&realm, include_str!("cases/alias_order.js"));
        check(&realm, include_str!("cases/alias_order_2.js"));
        check(&realm, include_str!("cases/alias_order_3.js"));
        // The first 16-bit write overwrites the next source byte. Only
        // the set operation sees the initially captured value 7 there.
        check(&realm, include_str!("cases/alias_order_4.js"));
    });
}

/// `SetTypedArrayFromTypedArray` clones a common block before conversion,
/// even when the element sizes agree and only signedness differs.
#[test]
fn overlapping_signed_conversion() {
    blocks(|first, second, policy| {
        let host = Probe::new(first, second);
        let realm = Realm::new(&host, policy);
        bind(&realm, "a", 0);
        bind(&realm, "b", 1);
        for target in ["a", "b"] {
            check(
                &realm,
                &format!(
                    include_str!("cases/overlapping_signed_conversion.js.in"),
                    target = target
                ),
            );
        }
    });
}

/// Shared species reject an aliased data block, including an empty slice.
/// A distinct block receives only the requested prefix.
#[test]
fn shared_species() {
    blocks(|first, second, policy| {
        let host = Probe::new(first, second);
        let realm = Realm::new(&host, policy);
        bind(&realm, "a", 0);
        bind(&realm, "b", 1);
        bind(&realm, "c", 2);
        check(&realm, include_str!("cases/shared_species.js"));
    });
}

/// Crossing word boundaries preserves endian order, negative zero, raw
/// NaN payloads and `BigInt` bits in typed copies. Growth preserves aliases.
#[test]
fn raw_and_numeric_transfers() {
    blocks(|first, second, policy| {
        let host = Probe::new(first, second);
        let realm = Realm::new(&host, policy);
        bind(&realm, "a", 0);
        bind(&realm, "b", 1);
        bind(&realm, "c", 2);
        check(&realm, include_str!("cases/raw_and_numeric_transfers.js"));
        check(&realm, include_str!("cases/raw_and_numeric_transfers_2.js"));
        check(&realm, include_str!("cases/raw_and_numeric_transfers_3.js"));
    });
}

/// A malformed suffix commits the valid prefix at the view's offset.
/// Encoding an empty view or an incomplete final group reads no extra byte.
#[test]
fn codecs() {
    blocks(|first, second, policy| {
        let host = Probe::new(first, second);
        let realm = Realm::new(&host, policy);
        bind(&realm, "a", 0);
        check(&realm, include_str!("cases/codecs.js"));
    });
}

/// Neighboring writes share two physical words. No bulk update can
/// republish stale neighbors. A distinct grant is the isolation control.
#[test]
fn racing_neighbors() {
    let left = script(include_str!("cases/racing_neighbors.js"));
    let right = script(include_str!("cases/racing_neighbors_2.js"));
    for right_key in [1, 2] {
        blocks(|first, second, policy| {
            let barrier = Barrier::new(2);
            let worker = |key, program: &Program<Vec<u8>>| {
                let host = Probe::new(first, second);
                let realm = Realm::new(&host, policy);
                bind(&realm, "a", key);
                barrier.wait();
                assert_eq!(run(realm.execute(program)).unwrap(), Value::Boolean(true));
            };
            thread::scope(|scope| {
                let a = thread::Builder::new()
                    .stack_size(128 * 1024)
                    .spawn_scoped(scope, || worker(0, &left))
                    .unwrap();
                let b = thread::Builder::new()
                    .stack_size(128 * 1024)
                    .spawn_scoped(scope, || worker(right_key, &right))
                    .unwrap();
                a.join().unwrap();
                b.join().unwrap();
            });
            let host = Probe::new(first, second);
            let reader = Realm::new(&host, policy);
            bind(&reader, "a", 0);
            bind(&reader, "b", right_key);
            check(&reader, include_str!("cases/racing_neighbors_3.js"));
            check(
                &reader,
                if right_key == 1 {
                    include_str!("cases/racing_neighbors_4.js")
                } else {
                    include_str!("cases/racing_neighbors_5.js")
                },
            );
        });
    }
}

/// Storage faults during prefix decoding or same-block cloning escape
/// guest handlers and leave both external stores unchanged.
#[test]
fn rejected_scratch() {
    for write in [
        include_str!("cases/rejected_scratch.js"),
        include_str!("cases/rejected_scratch_2.js"),
    ] {
        let operation = script(&format!(
            include_str!("cases/rejected_scratch.js.in"),
            write = write
        ));
        for mode in [Action::Short, Action::Long, Action::Refuse] {
            blocks(|first, second, policy| {
                let host = Probe::new(first, second);
                let realm = Realm::new(&host, policy);
                bind(&realm, "a", 0);
                bind(&realm, "b", 1);
                check(&realm, include_str!("cases/rejected_scratch_3.js"));
                host.arm(Purpose::Buffer, mode);
                let error = run(realm.execute(&operation)).unwrap_err();
                match mode {
                    Action::Short | Action::Long => {
                        assert!(matches!(error, ExecutionError::Fault(Fault::Capacity)))
                    }
                    Action::Refuse => assert!(
                        matches!(error,ExecutionError::Fault(Fault::Host(e)) if e.kind()==io::ErrorKind::OutOfMemory)
                    ),
                    Action::Pause => panic!("expected an immediate request"),
                }
                let observer = Realm::new(&host, policy);
                bind(&observer, "a", 0);
                bind(&observer, "c", 2);
                check(&observer, include_str!("cases/rejected_scratch_4.js"));
            });
        }
    }
}

/// A pending clone transfers no authority and freezes no bytes. Resume
/// sees intervening writes, while loss of authority, cancellation and
/// drop before publication leave the other agent's writes intact.
#[test]
fn resumed_clone() {
    let copy = script(include_str!("cases/resumed_clone.js"));
    for resume in [
        Resume::Complete,
        Resume::Cancel,
        Resume::Revoke,
        Resume::Retarget,
        Resume::Drop,
    ] {
        blocks(|first, second, policy| {
            let host = Probe::new(first, second);
            let realm = Realm::new(&host, policy);
            bind(&realm, "a", 0);
            bind(&realm, "b", 1);
            check(&realm, include_str!("cases/resumed_clone_2.js"));
            let reader = Probe::new(first, second);
            let observer = Realm::new(&reader, policy);
            bind(&observer, "a", 0);
            bind(&observer, "c", 2);
            host.arm(Purpose::Buffer, Action::Pause);
            {
                let mut task = pin!(realm.execute(&copy));
                assert!(
                    task.as_mut()
                        .poll(&mut Context::from_waker(Waker::noop()))
                        .is_pending()
                );
                assert!(matches!(
                    run(realm.execute(&copy)),
                    Err(ExecutionError::Busy)
                ));
                check(&observer, include_str!("cases/resumed_clone_3.js"));
                match resume {
                    Resume::Complete => assert_eq!(run(task).unwrap(), Value::Boolean(true)),
                    Resume::Cancel => {
                        host.cancel();
                        assert!(matches!(
                            run(task),
                            Err(ExecutionError::Fault(Fault::Cancelled))
                        ));
                    }
                    Resume::Revoke | Resume::Retarget => {
                        if resume == Resume::Revoke {
                            host.revoke();
                        } else {
                            host.retarget();
                        }
                        assert!(matches!(
                            run(task),
                            Err(ExecutionError::Fault(Fault::MissingCapability(
                                Capability::SharedMemory
                            )))
                        ));
                    }
                    Resume::Drop => {}
                }
            }
            check(
                &observer,
                if resume == Resume::Complete {
                    include_str!("cases/resumed_clone_4.js")
                } else {
                    include_str!("cases/resumed_clone_5.js")
                },
            );
        });
    }
}

/// Growth while storage is pending changes a tracking view's length, but
/// cannot enlarge a transfer already in progress. Resume on a different
/// thread and read the competing writes inside the captured range.
#[test]
fn growing_during_reservation() {
    for (operation, original) in [
        (
            include_str!("cases/growing_during_reservation.js"),
            "27030404",
        ),
        (
            include_str!("cases/growing_during_reservation_2.js"),
            "01270304",
        ),
        (
            include_str!("cases/growing_during_reservation_3.js"),
            "01270304",
        ),
        (
            include_str!("cases/growing_during_reservation_4.js"),
            "01270304",
        ),
        (
            include_str!("cases/growing_during_reservation_5.js"),
            "01270304",
        ),
        (
            include_str!("cases/growing_during_reservation_6.js"),
            "01270304",
        ),
        // Growth during a nested reversal must not change which original
        // element -2 replaces. The value conversion sees the new elements.
        (
            include_str!("cases/growing_during_reservation_7.js"),
            "01270304",
        ),
        // Index 3 exists by the time coercion finishes, but only a
        // subsequent lookup may use the new length.
        (
            include_str!("cases/growing_during_reservation_8.js"),
            "01270304",
        ),
        (
            include_str!("cases/growing_during_reservation_9.js"),
            "11223344",
        ),
        // Both sorts collect values before the comparator pauses. The
        // nested reverse sees the peer's write. Sorting in place must
        // preserve the new suffix beyond the original length.
        (
            include_str!("cases/growing_during_reservation_10.js"),
            "01040302",
        ),
    ] {
        let transfer = script(operation);
        blocks(|first, second, policy| {
            let host = Probe::new(first, second);
            let realm = Realm::new(&host, policy);
            bind(&realm, "a", 0);
            bind(&realm, "b", 1);
            check(
                &realm,
                include_str!("cases/growing_during_reservation_11.js"),
            );
            let peer = Probe::new(first, second);
            let writer = Realm::new(&peer, policy);
            bind(&writer, "w", 1);
            host.arm(Purpose::Buffer, Action::Pause);
            let mut task = pin!(realm.execute(&transfer));
            assert!(
                task.as_mut()
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending(),
                "{operation}"
            );
            check(
                &writer,
                include_str!("cases/growing_during_reservation_12.js"),
            );
            thread::scope(|scope| {
                thread::Builder::new()
                    .stack_size(128 * 1024)
                    .spawn_scoped(scope, move || {
                        assert_eq!(run(task).unwrap(), Value::Boolean(true), "{operation}");
                    })
                    .unwrap();
            });
            check(
                &writer,
                &format!(
                    include_str!("cases/growing_during_reservation.js.in"),
                    original = original
                ),
            );
            check(
                &realm,
                include_str!("cases/growing_during_reservation_13.js"),
            );
        });
    }
}
