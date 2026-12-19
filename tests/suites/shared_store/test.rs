//! Authority, lifetime and peak-memory controls for shared blocks.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::error::Error;
use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::task::{Context, Poll, Waker};

use jillclimb::{
    BindError, BindingError, Capability, CompileOptions, ExecutionError, Fault, Limit,
    ObjectHandle, Policy, Program, Realm, Resource, SharedError, SharedId, SharedMemory,
    SnapshotError, Value, WaitQueue, WaitSlot, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_shared_probe::{Action, Probe, Purpose};
use jillclimb_snapshot_examples::{Encoding, Input, Output};

static BLOCKS: jillclimb::SharedBlocks = jillclimb::SharedBlocks::new();

const KEY: SharedId = SharedId::new(0);

fn script(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap()
}

fn object(realm: &Realm<'_, Probe<'_>>, source: &str) -> ObjectHandle {
    run(pin!(realm.execute_object(&script(source))))
        .unwrap()
        .expect("expected an object")
}

fn eval(realm: &Realm<'_, Probe<'_>>, source: &str) -> Value {
    run(pin!(realm.execute(&script(source)))).unwrap()
}

/// Malformed lengths and short or oversized storage leave host data intact.
/// Successful construction clears the inactive tail before any grant.
#[test]
fn storage_admission_and_zeroing() {
    let mut words = [AtomicU64::new(u64::MAX)];
    for (length, maximum, expected) in [
        (9, Some(7), SharedError::InvalidLength),
        (0, Some(usize::MAX), SharedError::InvalidLength),
        (0, Some(9), SharedError::Capacity),
        (0, None, SharedError::Capacity),
    ] {
        let actual = SharedMemory::new(&BLOCKS, &mut words, length, maximum)
            .err()
            .unwrap();
        assert_eq!(actual, expected);
        assert!(!actual.to_string().is_empty());
        assert_eq!(words[0].load(SeqCst), u64::MAX);
    }
    let empty = SharedMemory::new(&BLOCKS, &mut [], 0, None).unwrap();
    assert_eq!(empty.max_byte_length(), 0);
    let block = SharedMemory::new(&BLOCKS, &mut words, 1, Some(7)).unwrap();
    assert_eq!(block.byte_length(), 1);
    assert_eq!(block.max_byte_length(), 7);
    assert_eq!(words[0].load(SeqCst), 0);
}

/// A caller must grant the specific shared object. Shape mismatches and
/// unknown or revoked credentials never copy local bytes into the shared block.
#[test]
fn only_explicit_compatible_grants_replace_storage() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut words = [const { AtomicU64::new(7) }; 2];
        let block = SharedMemory::new(&BLOCKS, &mut words, 7, Some(13)).unwrap();
        let services = Probe::new(&block, &block);
        let realm = Realm::new(&services, &policy);
        for setup in [
            include_str!("cases/only_explicit_compatible_grants_replace_storage.js"),
            include_str!("cases/only_explicit_compatible_grants_replace_storage_2.js"),
        ] {
            let id = object(&realm, setup);
            assert!(matches!(
                jillclimb_host::run(realm.bind_shared(id, KEY)),
                Err(BindError::WrongKind)
            ));
        }
        for setup in [
            include_str!("cases/only_explicit_compatible_grants_replace_storage_3.js"),
            include_str!("cases/only_explicit_compatible_grants_replace_storage_4.js"),
            include_str!("cases/only_explicit_compatible_grants_replace_storage_5.js"),
        ] {
            let id = object(&realm, setup);
            assert!(matches!(
                jillclimb_host::run(realm.bind_shared(id, KEY)),
                Err(BindError::Incompatible)
            ));
        }
        let id = object(
            &realm,
            include_str!("cases/only_explicit_compatible_grants_replace_storage_6.js"),
        );
        let denied = jillclimb_host::run(realm.bind_shared(id, SharedId::new(7))).unwrap_err();
        assert!(matches!(
            denied,
            BindError::Fault(Fault::MissingCapability(Capability::SharedMemory))
        ));
        assert!(denied.source().is_some());
        assert_eq!(
            eval(
                &realm,
                include_str!("cases/only_explicit_compatible_grants_replace_storage_7.js")
            ),
            Value::Number(71.0)
        );
        jillclimb_host::run(realm.bind_shared(id, KEY)).unwrap();
        assert!(matches!(
            jillclimb_host::run(realm.bind_shared(id, KEY)),
            Err(BindError::AlreadyBound)
        ));
        assert_eq!(
            eval(
                &realm,
                include_str!("cases/only_explicit_compatible_grants_replace_storage_8.js")
            ),
            Value::Number(0.0)
        );
        assert_eq!(
            eval(
                &realm,
                include_str!("cases/only_explicit_compatible_grants_replace_storage_9.js")
            ),
            Value::Boolean(true)
        );
        assert_eq!(block.byte_length(), 13);
        assert_eq!(
            eval(
                &realm,
                include_str!("cases/only_explicit_compatible_grants_replace_storage_10.js")
            ),
            Value::Boolean(true)
        );
    }
}

/// A foreign slot cannot attach an identical buffer on the same host.
#[test]
fn colliding_buffers_require_independent_grants() {
    let mut words = [AtomicU64::new(0)];
    let block = SharedMemory::new(&BLOCKS, &mut words, 1, None).unwrap();
    let services = Probe::new(&block, &block);
    let policy = Policy::default();
    let a = Realm::new(&services, &policy);
    let b = Realm::new(&services, &policy);
    let [first, second] = [&a, &b].map(|realm| {
        object(
            realm,
            include_str!("cases/colliding_buffers_require_independent_grants.js"),
        )
    });
    assert_eq!(first.id(), second.id());
    assert!(matches!(
        jillclimb_host::run(b.bind_shared(first, KEY)),
        Err(BindError::Fault(Fault::InvalidState))
    ));
    assert_eq!(
        eval(
            &b,
            include_str!("cases/only_explicit_compatible_grants_replace_storage_7.js")
        ),
        Value::Number(7.0)
    );
    jillclimb_host::run(b.bind_shared(second, KEY)).unwrap();
    assert_eq!(
        eval(
            &b,
            include_str!("cases/only_explicit_compatible_grants_replace_storage_7.js")
        ),
        Value::Number(0.0)
    );
    assert_eq!(
        eval(
            &a,
            include_str!("cases/only_explicit_compatible_grants_replace_storage_7.js")
        ),
        Value::Number(7.0)
    );
}

/// A pending isolated waiter belongs to its original block until resolved.
/// Reject the grant without dropping the waiter or changing its stored marks.
#[test]
fn registration_cannot_be_orphaned_by_a_grant() {
    let mut words = [AtomicU64::new(0)];
    let block = SharedMemory::new(&BLOCKS, &mut words, 8, None).unwrap();
    let services = Probe::new(&block, &block);
    let realm = Realm::new(&services, &Policy::default());
    let id = object(
        &realm,
        include_str!("cases/registration_cannot_be_orphaned_by_a_grant.js"),
    );
    assert!(matches!(
        jillclimb_host::run(realm.bind_shared(id, KEY)),
        Err(BindError::PendingWait)
    ));
    assert_eq!(
        eval(
            &realm,
            include_str!("cases/registration_cannot_be_orphaned_by_a_grant_2.js")
        ),
        Value::Number(1.0)
    );
    jillclimb_host::run(realm.bind_shared(id, KEY)).unwrap();
}

/// Revoking a key or silently retargeting it to a same-shaped block
/// fails outside guest handlers and cannot mutate either allocation.
#[test]
fn changing_registry_cannot_redirect_existing_authority() {
    let setup = script(include_str!(
        "cases/changing_registry_cannot_redirect_existing_authority.js"
    ));
    let modify = script(include_str!(
        "cases/changing_registry_cannot_redirect_existing_authority_2.js"
    ));
    for policy in [Policy::default(), Policy::permissive()] {
        for redirect in [true, false] {
            let mut one = [AtomicU64::new(0)];
            let mut two = [AtomicU64::new(0)];
            let original = SharedMemory::new(&BLOCKS, &mut one, 4, None).unwrap();
            let second = SharedMemory::new(&BLOCKS, &mut two, 4, None).unwrap();
            let services = Probe::new(&original, &second);
            let realm = Realm::new(&services, &policy);
            let id = run(pin!(realm.execute_object(&setup))).unwrap().unwrap();
            jillclimb_host::run(realm.bind_shared(id, KEY)).unwrap();
            assert_eq!(
                eval(
                    &realm,
                    include_str!("cases/changing_registry_cannot_redirect_existing_authority_3.js")
                ),
                Value::Number(11.0)
            );
            if redirect {
                services.retarget();
            } else {
                services.revoke();
            }
            assert!(matches!(
                run(pin!(realm.execute(&modify))),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::SharedMemory
                )))
            ));
            drop(realm);
            assert_eq!(one[0].load(SeqCst), 11);
            assert_eq!(two[0].load(SeqCst), 0);
        }
    }
}

/// Cancellation during host grant lookup cannot publish the new identity.
/// Cancellation remains terminal even after the host clears its signal.
#[test]
fn cancellation_at_grant_admission_is_terminal() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut words = [AtomicU64::new(0)];
        let block = SharedMemory::new(&BLOCKS, &mut words, 4, None).unwrap();
        let services = Probe::new(&block, &block);
        let realm = Realm::new(&services, &policy);
        let id = object(
            &realm,
            include_str!("cases/cancellation_at_grant_admission_is_terminal.js"),
        );
        services.cancel_lookup();
        assert!(matches!(
            jillclimb_host::run(realm.bind_shared(id, KEY)),
            Err(BindError::Fault(Fault::Cancelled))
        ));
        services.reset_cancellation();
        assert!(matches!(
            jillclimb_host::run(realm.bind_shared(id, KEY)),
            Err(BindError::Fault(Fault::Cancelled))
        ));
        drop(realm);
        assert_eq!(words[0].load(SeqCst), 0);
    }
}

/// Binding must fund the whole padded block and any waiter queue, including
/// both headers, while the restored object's private allocation still exists.
#[test]
fn restored_policy_bounds_the_binding_peak() {
    let setup = script(include_str!(
        "cases/restored_policy_bounds_the_binding_peak.js"
    ));
    let mut words = jillclimb_host::storage::<AtomicU64>(8193).unwrap();
    let backing = size_of_val(words.as_slice());
    for capacity in [None, Some(0), Some(31)] {
        let mut slots = jillclimb_host::storage::<WaitSlot>(capacity.unwrap_or(0)).unwrap();
        let slot_bytes = size_of_val(slots.as_slice());
        let queue = WaitQueue::new(&mut slots);
        let mut block = SharedMemory::new(&BLOCKS, &mut words, 1, Some(65537)).unwrap();
        let mut bytes = backing + size_of_val(&block);
        if capacity.is_some() {
            block = block.with_waiters(&queue).unwrap();
            bytes += size_of_val(&queue) + slot_bytes;
        }
        assert_eq!(block.waiter_capacity(), capacity);
        check_binding_peak(&setup, &block, bytes);
    }
}

fn check_binding_peak(setup: &Program<Vec<u8>>, block: &SharedMemory<'_>, bytes: usize) {
    let services = Probe::new(block, block);
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let initial = Realm::new(&Local, &policy);
            let id = run(pin!(initial.execute_owned_object(setup)))
                .unwrap()
                .unwrap();
            assert!(matches!(
                jillclimb_host::run(initial.bind_shared(initial.object_handle(&id).unwrap(), KEY)),
                Err(BindError::Fault(Fault::MissingCapability(
                    Capability::SharedMemory
                )))
            ));
            let mut output = Output::new(encoding);
            let checkpoint = initial.snapshot(&mut output).unwrap();
            let peak = checkpoint.budget().used(Resource::MemoryBytes) + bytes;
            for limit in [peak - 1, peak] {
                let mut ceiling = policy.clone();
                // A host grant needs live storage credit even without guest CPU credit.
                ceiling.set(Resource::Fuel, Limit::Finite(0));
                ceiling.set(Resource::MemoryBytes, Limit::Finite(limit));
                let restored = run(Realm::restore(
                    &services,
                    &ceiling,
                    &checkpoint,
                    &mut output.input(),
                ))
                .unwrap();
                let buffer = restored
                    .restored_object(checkpoint.object(id.key()).unwrap())
                    .unwrap();
                let grant = restored.bind_shared(restored.object_handle(&buffer).unwrap(), KEY);
                if limit == peak {
                    run(grant).unwrap();
                } else {
                    assert!(jillclimb_host::poll(grant).is_pending());
                }
            }
        }
    }
}

/// An evaluation retains the instance lease while a private buffer request
/// suspends. The failed grant cannot replace any guest bytes on re-entry.
#[test]
fn paused_evaluation_excludes_shared_binding() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let setup = script(include_str!(
                "cases/paused_evaluation_excludes_shared_binding.js"
            ));
            let allocate = script(include_str!(
                "cases/paused_evaluation_excludes_shared_binding_2.js"
            ));
            for policy in [Policy::default(), Policy::permissive()] {
                let mut words = [AtomicU64::new(0)];
                let block = SharedMemory::new(&BLOCKS, &mut words, 1, None).unwrap();
                let services = Probe::new(&block, &block);
                let realm = Realm::new(&services, &policy);
                let id = run(pin!(realm.execute_object(&setup))).unwrap().unwrap();
                services.arm(Purpose::Buffer, Action::Pause);
                let mut task = pin!(realm.execute(&allocate));
                let mut context = Context::from_waker(Waker::noop());
                assert!(matches!(task.as_mut().poll(&mut context), Poll::Pending));
                assert!(matches!(
                    jillclimb_host::run(realm.bind_shared(id, KEY)),
                    Err(BindError::Busy)
                ));
                assert_eq!(run(task).unwrap(), Value::Number(7.0));
                jillclimb_host::run(realm.bind_shared(id, KEY)).unwrap();
                assert_eq!(
                    eval(
                        &realm,
                        include_str!("cases/paused_evaluation_excludes_shared_binding_3.js")
                    ),
                    Value::Number(0.0)
                );
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Access to shared bytes alone grants neither wait registration nor agent
/// suspension. Immediate results need neither a clock nor a waiter queue.
#[test]
fn shared_words_do_not_grant_scheduling() {
    let setup = script(include_str!(
        "cases/shared_words_do_not_grant_scheduling.js"
    ));
    let immediate = script(include_str!(
        "cases/shared_words_do_not_grant_scheduling_2.js"
    ));
    for policy in [Policy::default(), Policy::permissive()] {
        let mut words = [AtomicU64::new(0)];
        let block = SharedMemory::new(&BLOCKS, &mut words, 8, None).unwrap();
        let services = Probe::new(&block, &block);
        for pending in [
            include_str!("cases/shared_words_do_not_grant_scheduling_3.js"),
            include_str!("cases/shared_words_do_not_grant_scheduling_4.js"),
        ] {
            let realm = Realm::new(&services, &policy);
            let id = run(pin!(realm.execute_object(&setup))).unwrap().unwrap();
            jillclimb_host::run(realm.bind_shared(id, KEY)).unwrap();
            assert_eq!(
                run(pin!(realm.execute(&immediate))).unwrap(),
                Value::Boolean(true)
            );
            assert!(matches!(
                run(pin!(realm.execute(&script(pending)))),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::AtomicWait
                )))
            ));
        }
    }
}

/// Shared views compare after the last coercion. An immediate async return
/// requires no job slot, while synchronous denial still observes conversions.
#[test]
fn shared_wait_samples_after_conversion() {
    let source = script(include_str!(
        "cases/shared_wait_samples_after_conversion.js"
    ));
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Jobs, Limit::Finite(0));
        let mut words = [AtomicU64::new(0)];
        let block = SharedMemory::new(&BLOCKS, &mut words, 8, None).unwrap();
        let host = Probe::new(&block, &block);
        let realm = Realm::new(&host, &policy);
        let a = object(
            &realm,
            include_str!("cases/shared_wait_samples_after_conversion_2.js"),
        );
        let b = object(
            &realm,
            include_str!("cases/shared_wait_samples_after_conversion_3.js"),
        );
        jillclimb_host::run(realm.bind_shared(a, KEY)).unwrap();
        jillclimb_host::run(realm.bind_shared(b, SharedId::new(1))).unwrap();
        assert_eq!(
            run(pin!(realm.execute(&source))).unwrap(),
            Value::Boolean(true)
        );
        let wait = script(include_str!(
            "cases/shared_wait_samples_after_conversion_4.js"
        ));
        assert!(matches!(
            run(pin!(realm.execute(&wait))),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::AtomicWait
            )))
        ));
        assert!(matches!(
            run(pin!(realm.execute(&wait))),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
    }
}

/// An escrowed snapshot keeps live shared identity across hosts and key
/// aliases. Private bytes remain local. A resumed job sees intervening
/// writes and growth while fixed-length views retain their original bounds.
#[test]
fn restore_reconnects_shared_views() {
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let mut words = [const { AtomicU64::new(0) }; 2];
        let mut slots = jillclimb_host::storage::<WaitSlot>(3).unwrap();
        let queue = WaitQueue::new(&mut slots);
        let block = SharedMemory::new(&BLOCKS, &mut words, 8, Some(16))
            .unwrap()
            .with_waiters(&queue)
            .unwrap();
        let host = Probe::new(&block, &block).with_escrow();
        let policy = Policy::default();
        let original = Realm::new(&host, &policy);
        let peer = Realm::new(&host, &policy);
        let setup = include_str!("cases/restore_reconnects_shared_views_setup.js");
        for realm in [&original, &peer] {
            run(realm.bind_shared(object(realm, setup), SharedId::new(1))).unwrap();
        }
        let alias = object(
            &original,
            include_str!("cases/restore_reconnects_shared_views.js"),
        );
        run(original.bind_shared(alias, KEY)).unwrap();
        eval(
            &original,
            include_str!("cases/restore_reconnects_shared_views_2.js"),
        );
        let mut data = Output::new(encoding);
        let saved = original.snapshot(&mut data).unwrap();
        eval(
            &peer,
            include_str!("cases/restore_reconnects_shared_views_3.js"),
        );
        let mut later = Output::new(encoding);
        original.snapshot(&mut later).unwrap();
        assert_eq!(data.bytes(), later.bytes());
        drop(original);

        eval(
            &peer,
            include_str!("cases/restore_reconnects_shared_views_4.js"),
        );
        let receiver = Probe::new(&block, &block).with_escrow();
        let restored = run(Realm::restore(
            &receiver,
            &policy,
            &saved,
            &mut data.input(),
        ))
        .unwrap();
        assert!(receiver.asked_to_authorize());
        let again = restored.snapshot(&mut Output::new(encoding)).unwrap();
        for &resource in Resource::ALL {
            assert_eq!(saved.budget().used(resource), again.budget().used(resource));
        }
        assert!(run(restored.run_next_job()).unwrap());
        assert!(!run(restored.run_next_job()).unwrap());
        assert_eq!(
            eval(
                &restored,
                include_str!("cases/restore_reconnects_shared_views_5.js")
            ),
            Value::Boolean(true)
        );
        assert_eq!(
            eval(
                &peer,
                include_str!("cases/restore_reconnects_shared_views_6.js")
            ),
            Value::Number(8.0)
        );
    }
}

/// Invalid streams must fail before authorization. Denied access, a
/// redirected key or a changed block shape cannot publish a realm or
/// overwrite live words. The same checkpoint remains usable after denial.
#[test]
fn restore_requires_fresh_compatible_authority() {
    let mut words = [AtomicU64::new(0)];
    let mut spare = [AtomicU64::new(0)];
    let mut wider = [AtomicU64::new(0)];
    let block = SharedMemory::new(&BLOCKS, &mut words, 4, None).unwrap();
    let other = SharedMemory::new(&BLOCKS, &mut spare, 4, None).unwrap();
    let wrong = SharedMemory::new(&BLOCKS, &mut wider, 8, None).unwrap();
    let host = Probe::new(&block, &other).with_escrow();
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    let id = object(
        &realm,
        include_str!("cases/restore_requires_fresh_compatible_authority.js"),
    );
    run(realm.bind_shared(id, KEY)).unwrap();
    eval(
        &realm,
        include_str!("cases/changing_registry_cannot_redirect_existing_authority_3.js"),
    );
    let mut data = Output::new(Encoding::Fixed);
    let saved = realm.snapshot(&mut data).unwrap();
    let mut extra = data.bytes().to_vec();
    extra.extend_from_slice(&[1, 0]);
    assert!(matches!(
        run(Realm::restore(
            &host,
            &policy,
            &saved,
            &mut Input::new(Encoding::Fixed, &extra)
        )),
        Err(SnapshotError::Trailing)
    ));
    assert!(!host.asked_to_authorize());
    let mut tight = policy.clone();
    let used = saved.budget().used(Resource::MemoryBytes);
    tight.set(Resource::MemoryBytes, Limit::Finite(used - 1));
    assert!(matches!(
        run(Realm::restore(&host, &tight, &saved, &mut data.input())),
        Err(SnapshotError::Fault(Fault::Exhausted(
            Resource::MemoryBytes
        )))
    ));
    assert!(!host.asked_to_authorize());
    tight.set(Resource::MemoryBytes, Limit::Finite(used));
    tight.set(Resource::Fuel, Limit::Finite(0));
    let exact = run(Realm::restore(&host, &tight, &saved, &mut data.input())).unwrap();
    drop(exact);
    let denied = Probe::new(&block, &other);
    let redirected = Probe::new(&block, &other).with_escrow();
    redirected.retarget();
    for receiver in [&denied, &redirected] {
        assert!(matches!(
            run(Realm::restore(receiver, &policy, &saved, &mut data.input())),
            Err(SnapshotError::Fault(Fault::MissingCapability(
                Capability::SharedMemory
            )))
        ));
    }
    let mut slots = jillclimb_host::storage::<WaitSlot>(1).unwrap();
    let queue = WaitQueue::new(&mut slots);
    let mut with_queue = [AtomicU64::new(0)];
    let queued = SharedMemory::new(&BLOCKS, &mut with_queue, 4, None)
        .unwrap()
        .with_waiters(&queue)
        .unwrap();
    for block in [&wrong, &queued] {
        let incompatible = Probe::new(block, &other).with_escrow();
        assert!(matches!(
            run(Realm::restore(
                &incompatible,
                &policy,
                &saved,
                &mut data.input()
            )),
            Err(SnapshotError::Fault(Fault::SharedBinding(
                BindingError::Incompatible
            )))
        ));
    }
    let recovered = run(Realm::restore(&host, &policy, &saved, &mut data.input())).unwrap();
    assert_eq!(
        eval(
            &recovered,
            include_str!("cases/paused_evaluation_excludes_shared_binding_3.js")
        ),
        Value::Number(11.0)
    );
    drop(recovered);
    drop(realm);
    assert_eq!(spare[0].load(SeqCst), 0);
    assert_eq!(wider[0].load(SeqCst), 0);
}

/// A stale retained registry must not substitute a same-shaped live block.
#[test]
fn escrow_and_live_lookup_must_name_the_same_block() {
    let mut words = [AtomicU64::new(0)];
    let mut spare = [AtomicU64::new(0)];
    let block = SharedMemory::new(&BLOCKS, &mut words, 4, None).unwrap();
    let other = SharedMemory::new(&BLOCKS, &mut spare, 4, None).unwrap();
    let host = Probe::new(&block, &other).with_escrow();
    let stale = Probe::new(&block, &other).with_escrow().stale_escrow();
    stale.retarget();
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    let init = include_str!("cases/restore_requires_fresh_compatible_authority.js");
    run(realm.bind_shared(object(&realm, init), KEY)).unwrap();
    eval(
        &realm,
        include_str!("cases/changing_registry_cannot_redirect_existing_authority_3.js"),
    );
    let mut data = Output::new(Encoding::Fixed);
    let saved = realm.snapshot(&mut data).unwrap();
    assert!(matches!(
        run(Realm::restore(&stale, &policy, &saved, &mut data.input())),
        Err(SnapshotError::Fault(Fault::MissingCapability(
            Capability::SharedMemory
        )))
    ));
    let redirected = Realm::new(&stale, &policy);
    run(redirected.bind_shared(object(&redirected, init), KEY)).unwrap();
    assert!(matches!(
        redirected.snapshot(&mut Output::new(Encoding::Fixed)),
        Err(SnapshotError::Fault(Fault::MissingCapability(
            Capability::SharedMemory
        )))
    ));
    assert_eq!(
        eval(
            &redirected,
            include_str!("cases/paused_evaluation_excludes_shared_binding_3.js")
        ),
        Value::Number(0.0)
    );
    let recovered = run(Realm::restore(&host, &policy, &saved, &mut data.input())).unwrap();
    assert_eq!(
        eval(
            &recovered,
            include_str!("cases/paused_evaluation_excludes_shared_binding_3.js")
        ),
        Value::Number(11.0)
    );
}

fn with_fueled_writer(test: impl FnOnce(&Probe<'_>, &Realm<'_, Probe<'_>>, &Realm<'_, Probe<'_>>)) {
    const SIZE: usize = 32 * 1024;
    let mut words = [const { AtomicU64::new(0) }; SIZE / size_of::<u64>()];
    let block = SharedMemory::new(&BLOCKS, &mut words, SIZE, None).unwrap();
    let host = Probe::new(&block, &block).with_escrow();
    let policy = Policy::default();
    let peer = Realm::new(&host, &policy);
    let buffer = object(
        &peer,
        &format!(include_str!("cases/fueled_writer_setup.js.in"), SIZE = SIZE),
    );
    run(peer.bind_shared(buffer, KEY)).unwrap();
    let mut out = Output::new(Encoding::Fixed);
    let saved = peer.snapshot(&mut out).unwrap();
    let mut limited = policy.clone();
    limited.set(
        Resource::Fuel,
        Limit::Finite(saved.budget().used(Resource::Fuel)),
    );
    let realm = run(Realm::restore(&host, &limited, &saved, &mut out.input())).unwrap();
    test(&host, &realm, &peer);
}

fn transfer(
    host: &Probe<'_>,
    realm: &Realm<'_, Probe<'_>>,
    operation: &str,
    mut on_wait: impl FnMut(usize),
) -> Result<Value, ExecutionError<std::io::Error>> {
    const REFILL: NonZeroUsize = NonZeroUsize::new(512).unwrap();
    let mut granted = 0;
    let program = script(operation);
    let mut task = pin!(realm.execute(&program));
    loop {
        if let Poll::Ready(result) = jillclimb_host::poll(task.as_mut()) {
            return result;
        }
        let ticket = host.pump.request().unwrap();
        assert_eq!(ticket.request().resource(), Resource::Fuel);
        on_wait(granted);
        let amount = ticket
            .request()
            .minimum()
            .max(REFILL)
            .min(ticket.request().maximum());
        ticket.grant(amount).unwrap();
        granted += amount.get();
    }
}

/// No bulk write can run to completion on a tiny grant. A peer can edit
/// the completed portion at a fuel wait without the writer replaying it.
#[test]
fn shared_transfers_preserve_progress_at_fuel_waits() {
    with_fueled_writer(|host, realm, peer| {
        let mut missing = Vec::new();

        for (operation, partial, completed) in [
            (
                include_str!("cases/fill_two.js"),
                include_str!("cases/shared_write_wait.js"),
                include_str!("cases/shared_write_done.js"),
            ),
            (
                include_str!("cases/set_local.js"),
                include_str!("cases/shared_write_wait.js"),
                include_str!("cases/shared_write_done.js"),
            ),
            (
                include_str!("cases/reverse.js"),
                include_str!("cases/reverse_wait.js"),
                include_str!("cases/reverse_done.js"),
            ),
            (
                include_str!("cases/copy_within.js"),
                include_str!("cases/copy_within_wait.js"),
                include_str!("cases/copy_within_done.js"),
            ),
            (
                include_str!("cases/set_left.js"),
                include_str!("cases/set_left_wait.js"),
                include_str!("cases/set_left_done.js"),
            ),
        ] {
            eval(peer, include_str!("cases/initialize_transfer.js"));
            let probe = script(partial);
            let mut observed = false;
            transfer(host, realm, operation, |_| {
                if !observed {
                    observed = run(peer.execute(&probe)).unwrap() == Value::Number(7.0);
                }
            })
            .unwrap();
            if observed {
                assert_eq!(eval(peer, completed), Value::Boolean(true), "{operation}");
            } else {
                missing.push(operation);
            }
        }
        assert!(
            missing.is_empty(),
            "no fuel wait between shared writes for {missing:?}"
        );
    });
}

/// A bulk read parks between its first and last byte, including when set
/// must clone the source before writing through a view of the same block.
#[test]
fn shared_reads_span_fuel_grants() {
    with_fueled_writer(|host, realm, peer| {
        let update = script(include_str!("cases/update_shared_edges.js"));
        let mut missing = Vec::new();
        for operation in [
            include_str!("cases/read_set_local.js"),
            include_str!("cases/read_set_shared.js"),
            include_str!("cases/read_constructor.js"),
            include_str!("cases/read_reversed.js"),
            include_str!("cases/read_with.js"),
            include_str!("cases/read_slice.js"),
            include_str!("cases/read_buffer_slice.js"),
        ] {
            eval(peer, include_str!("cases/clear_shared.js"));
            let outcome = transfer(host, realm, operation, |_| {
                run(peer.execute(&update)).unwrap();
            })
            .unwrap();
            if outcome != Value::Boolean(true) {
                missing.push(operation);
            }
        }
        assert!(
            missing.is_empty(),
            "no fuel wait between shared reads for {missing:?}"
        );
    });
}

/// Cancellation preserves the written prefix and never advances into the
/// untouched suffix, even if the host grants the outstanding request.
#[test]
fn cancelled_shared_fill_preserves_prefix() {
    with_fueled_writer(|host, realm, peer| {
        let progress = script(include_str!("cases/first_untouched.js"));
        let mut stopped = None;
        let result = transfer(host, realm, include_str!("cases/fill_one.js"), |granted| {
            let frontier = run(peer.execute(&progress)).unwrap();
            let Value::Number(n) = frontier else {
                panic!("expected a byte index");
            };
            assert!(
                (0.0..=f64::from(u32::try_from(granted).unwrap())).contains(&n),
                "first untouched byte {n}, granted {granted}"
            );
            if n > 0.0 {
                stopped = Some(frontier);
                host.cancel();
            }
        });
        host.reset_cancellation();
        assert!(
            matches!(result, Err(ExecutionError::Fault(Fault::Cancelled))),
            "{result:?}"
        );
        assert_eq!(Some(run(peer.execute(&progress)).unwrap()), stopped);
    });
}

/// Shared authorization cannot publish a child whose restore permission it
/// withdraws. A new attempt with both grants can still run the saved job.
#[test]
fn shared_authorization_cannot_revive_child() {
    use jillclimb_shared_probe::{CREATE_CHILD, ChildGrant};
    let setup = include_str!("cases/restore_requires_fresh_compatible_authority.js");
    let policy = Policy::default();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let mut words = [AtomicU64::new(0)];
        let original = SharedMemory::new(&BLOCKS, &mut words, 4, None).unwrap();
        let source = Probe::new(&original, &original)
            .with_escrow()
            .with_child_grant(ChildGrant::Granted);
        let realm = Realm::new(&source, &policy);
        run(realm.install(
            None,
            "createChild",
            jillclimb::HostBinding::Function {
                arity: 0,
                service: CREATE_CHILD,
            },
        ))
        .unwrap();
        run(realm.bind_shared(object(&realm, setup), KEY)).unwrap();
        eval(&realm, include_str!("cases/queue_child_write.js"));
        let mut image = Output::new(encoding);
        let saved = realm.snapshot(&mut image).unwrap();
        drop(realm);

        let mut fresh = [AtomicU64::new(0)];
        let block = SharedMemory::new(&BLOCKS, &mut fresh, 4, None).unwrap();
        let observer = Probe::new(&block, &block);
        let peer = Realm::new(&observer, &policy);
        run(peer.bind_shared(object(&peer, setup), KEY)).unwrap();
        let observe = include_str!("cases/paused_evaluation_excludes_shared_binding_3.js");
        eval(&peer, include_str!("cases/set_peer_word.js"));
        for grant in [
            ChildGrant::UntilSharedAuthorization,
            ChildGrant::RegrantOnMemoryLookup,
        ] {
            let receiver = Probe::new(&block, &block)
                .with_escrow()
                .with_child_grant(grant);
            let denied = run(Realm::restore(
                &receiver,
                &policy,
                &saved,
                &mut image.input(),
            ));
            assert!(receiver.asked_to_authorize());
            if let Ok(revived) = &denied {
                run(revived.run_next_job()).unwrap();
            }
            assert_eq!(eval(&peer, observe), Value::Number(31.0));
            assert!(matches!(
                denied,
                Err(SnapshotError::Fault(Fault::MissingCapability(
                    Capability::SecondaryRealms
                )))
            ));
        }

        let authorized = Probe::new(&block, &block)
            .with_escrow()
            .with_child_grant(ChildGrant::Granted);
        let restored = run(Realm::restore(
            &authorized,
            &policy,
            &saved,
            &mut image.input(),
        ))
        .unwrap();
        assert!(run(restored.run_next_job()).unwrap());
        assert_eq!(eval(&peer, observe), Value::Number(38.0));
    }
}
