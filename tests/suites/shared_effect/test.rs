//! Explicit shared grants from an installed host service during evaluation.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::error::Error;
use std::future::poll_fn;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::{Barrier, Mutex, OnceLock};
use std::task::{Context, Poll, Waker};
use std::thread;

use jillclimb::{
    BindingError, Capability, CompileOptions, ErrorKind, ExecutionError, ExtensionHost,
    ExtensionId, Fault, Goal, Host, HostBinding, HostDispatch, HostResult, Limit, Policy, Program,
    Realm, Resource, SharedArgument, SharedError, SharedId, SharedMemory, SnapshotError, Value,
    ValueHandle, compile, export_cache, import_cache,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

macro_rules! storage {
    (BufferBytes, buffer_bytes, $element:ty) => {
        jillclimb_host::implement_storage!(BufferBytes, buffer_bytes, $element);

        fn shared_memory(&self, key: SharedId) -> Option<&SharedMemory<'_>> {
            if key != KEY || self.revoked.load(SeqCst) {
                return None;
            }
            self.shared.get()
        }
    };
    ($buffer:ident, $request:ident, $element:ty) => {
        jillclimb_host::implement_storage!($buffer, $request, $element);
    };
}

static BLOCKS: jillclimb::SharedBlocks = jillclimb::SharedBlocks::new();

const KEY: SharedId = SharedId::new(27);
const OFFER: ExtensionId = ExtensionId::new(1);
const JOIN: ExtensionId = ExtensionId::new(2);
const INSPECT: ExtensionId = ExtensionId::new(3);
const DECLINE: ExtensionId = ExtensionId::new(4);

const LOCAL: &str = include_str!("cases/local.js");
const EXPORTED: &str = include_str!("cases/exported.raw.js");
const UNCHANGED: &str = include_str!("cases/unchanged.js");

struct Services<'a> {
    unused: Mutex<Option<&'a mut [AtomicU64]>>,
    shared: OnceLock<SharedMemory<'a>>,
    pause: AtomicBool,
    revoked: AtomicBool,
    cancelled: AtomicBool,
}

impl<'a> Services<'a> {
    fn new(words: &'a mut [AtomicU64]) -> Self {
        Self {
            unused: Mutex::new(Some(words)),
            shared: OnceLock::new(),
            pause: AtomicBool::new(false),
            revoked: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
        }
    }

    fn realm(&self, policy: &Policy) -> Realm<'_, Self> {
        let realm = Realm::new(self, policy);
        for (name, service) in [
            ("offer", OFFER),
            ("joinBlock", JOIN),
            ("inspect", INSPECT),
            ("decline", DECLINE),
        ] {
            run(realm.install(None, name, HostBinding::Function { arity: 2, service })).unwrap();
        }
        realm
    }
}

impl Host for Services<'_> {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.cancelled.load(SeqCst)
    }
}

impl ExtensionHost for Services<'_> {
    async fn extension(
        request: HostDispatch<'_, Self>,
    ) -> Result<Option<HostResult<'_, Self>>, Self::Error> {
        let (host, service, call) = request.into_parts();
        let Some(argument) = call.shared_buffer(1).unwrap() else {
            return Ok(Some(HostResult::Error(ErrorKind::Type)));
        };
        if service == INSPECT {
            let granted = matches!(argument, SharedArgument::Bound(key) if key == KEY);
            return Ok(Some(HostResult::Return(jillclimb::Immediate::Boolean(
                granted,
            ))));
        }
        let SharedArgument::Isolated(buffer) = argument else {
            return Ok(Some(HostResult::Error(ErrorKind::Type)));
        };
        if service == OFFER {
            let words = host.unused.lock().unwrap().take().unwrap();
            let fresh =
                SharedMemory::from_bytes(&BLOCKS, words, buffer.bytes().unwrap(), buffer.maximum())
                    .unwrap();
            assert!(host.shared.set(fresh).is_ok());
        }
        let result = HostResult::BindShared(buffer.bind(KEY));
        if service == DECLINE {
            return Ok(Some(HostResult::Return(jillclimb::Immediate::Undefined)));
        }
        if host.pause.swap(false, SeqCst) {
            let mut first = true;
            poll_fn(|cx| {
                if first {
                    first = false;
                    cx.waker().wake_by_ref();
                    Poll::Pending
                } else {
                    Poll::Ready(())
                }
            })
            .await;
        }
        Ok(Some(result))
    }
}

jillclimb_host::implement_storage!(Services<'_> => storage);

#[derive(Clone, Copy, Eq, PartialEq)]
enum Resume {
    Complete,
    Cancel,
    Revoke,
    Drop,
}

#[derive(Clone, Copy)]
enum ResumeOrder {
    Race,
    Original,
    Restored,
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

/// Keep the pinned future for each immediate evaluation in one reusable frame.
/// A suspended grant must still be pinned separately by the caller.
fn immediate(
    realm: &Realm<'_, Services<'_>>,
    program: &Program<Vec<u8>>,
) -> Result<Value, ExecutionError<TryReserveError>> {
    immediate_value(realm, program).map(ValueHandle::raw)
}

fn immediate_value(
    realm: &Realm<'_, Services<'_>>,
    program: &Program<Vec<u8>>,
) -> Result<ValueHandle, ExecutionError<TryReserveError>> {
    run(pin!(realm.execute_value(program)))
}

/// Reuse one frame for each ready job. Pinning at every call site reserves
/// a separate future for each step in these multi-job tests.
fn next_job(realm: &Realm<'_, Services<'_>>) -> Result<bool, ExecutionError<TryReserveError>> {
    run(pin!(realm.run_next_job()))
}

fn check(realm: &Realm<'_, Services<'_>>, source: &str) {
    assert_eq!(
        immediate(realm, &script(source)).unwrap(),
        Value::Boolean(true),
        "{source}"
    );
}

fn scenarios(test: impl Fn(&Services<'_>, &Policy)) {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut words = [const { AtomicU64::new(u64::MAX) }; 2];
        test(&Services::new(&mut words), &policy);
    }
}

/// An installed service copies nonzero bytes into a fresh host block.
/// Joining a live block never copies the recipient's private data over it.
#[test]
fn distribute_during_guest_execution() {
    scenarios(|host, policy| {
        let sender = host.realm(policy);
        check(
            &sender,
            &format!(
                include_str!("cases/distribute_during_guest_execution.js.in"),
                LOCAL = LOCAL,
                EXPORTED = EXPORTED,
                UNCHANGED = UNCHANGED
            ),
        );
        let receiver = host.realm(policy);
        check(
            &receiver,
            include_str!("cases/distribute_during_guest_execution.js"),
        );
        check(
            &receiver,
            include_str!("cases/distribute_during_guest_execution_2.js"),
        );
        check(
            &sender,
            include_str!("cases/distribute_during_guest_execution_3.js"),
        );
    });
}

/// Brands are tested directly. Missing and ordinary arguments, proxies,
/// fake prototypes and typed views cannot grant a backing or invoke accessors.
#[test]
fn argument_is_a_direct_shared_object() {
    scenarios(|host, policy| {
        let realm = host.realm(policy);
        check(
            &realm,
            include_str!("cases/argument_is_a_direct_shared_object.js"),
        );
        check(
            &realm,
            include_str!("cases/argument_is_a_direct_shared_object_2.js"),
        );
        assert!(host.shared.get().is_none());
    });
}

/// Dropping a selected grant leaves the source isolated and the external
/// bytes unchanged. A later service must issue its own request.
#[test]
fn dropped_shared_request() {
    scenarios(|host, policy| {
        let sender = host.realm(policy);
        check(&sender, &format!("{LOCAL} {EXPORTED}"));
        let realm = host.realm(policy);
        check(
            &realm,
            &format!(
                include_str!("cases/dropped_shared_request.js.in"),
                LOCAL = LOCAL
            ),
        );
        check(&sender, UNCHANGED);
        check(&realm, include_str!("cases/dropped_shared_request.js"));
    });
}

/// Pending local waits and shape mismatches
/// report precise terminal faults without altering any external bytes.
#[test]
fn rejected_grants_are_uncatchable() {
    scenarios(|host, policy| {
        let sender = host.realm(policy);
        check(&sender, &format!("{LOCAL} {EXPORTED}"));
        for (source, reason) in [
            (
                include_str!("cases/rejected_grants_are_uncatchable_2.js"),
                BindingError::Incompatible,
            ),
            (
                include_str!("cases/rejected_grants_are_uncatchable_3.js"),
                BindingError::PendingWait,
            ),
        ] {
            let realm = host.realm(policy);
            let program = script(&format!(
                include_str!("cases/rejected_grants_are_uncatchable.js.in"),
                LOCAL = LOCAL,
                source = source
            ));
            let error = immediate(&realm, &program).unwrap_err();
            let ExecutionError::Fault(fault) = error else {
                panic!("{error:?}")
            };
            assert_eq!(
                fault.source().unwrap().downcast_ref::<BindingError>(),
                Some(&reason)
            );
            assert_eq!(fault.to_string(), reason.to_string());
            assert!(matches!(fault, Fault::SharedBinding(value) if value==reason));
            check(&sender, UNCHANGED);
        }
    });
}

/// The proposed grant remains unpublished across suspension. Recheck
/// cancellation and authority, even when the second poll uses another thread.
#[test]
fn suspended_attachment() {
    let transfer = script(&format!(
        include_str!("cases/suspended_attachment.js.in"),
        LOCAL = LOCAL
    ));
    for action in [
        Resume::Complete,
        Resume::Cancel,
        Resume::Revoke,
        Resume::Drop,
    ] {
        scenarios(|host, policy| {
            let sender = host.realm(policy);
            check(&sender, &format!("{LOCAL} {EXPORTED}"));
            let receiver = host.realm(policy);
            host.pause.store(true, SeqCst);
            {
                let mut task = pin!(receiver.execute(&transfer));
                assert!(
                    task.as_mut()
                        .poll(&mut Context::from_waker(Waker::noop()))
                        .is_pending()
                );
                assert!(matches!(
                    immediate(&receiver, &transfer),
                    Err(ExecutionError::Busy)
                ));
                check(&sender, include_str!("cases/suspended_attachment.js"));
                if action != Resume::Drop {
                    thread::scope(|scope| {
                        thread::Builder::new()
                            .stack_size(128 * 1024)
                            .spawn_scoped(scope, move || match action {
                                Resume::Complete => {
                                    assert_eq!(run(task).unwrap(), Value::Boolean(true))
                                }
                                Resume::Cancel => {
                                    host.cancelled.store(true, SeqCst);
                                    assert!(matches!(
                                        run(task),
                                        Err(ExecutionError::Fault(Fault::Cancelled))
                                    ));
                                }
                                Resume::Revoke => {
                                    host.revoked.store(true, SeqCst);
                                    assert!(matches!(
                                        run(task),
                                        Err(ExecutionError::Fault(Fault::MissingCapability(
                                            Capability::SharedMemory
                                        )))
                                    ));
                                }
                                Resume::Drop => unreachable!(),
                            })
                            .unwrap();
                    });
                }
            }
            host.cancelled.store(false, SeqCst);
            host.revoked.store(false, SeqCst);
            check(
                &sender,
                if action == Resume::Complete {
                    include_str!("cases/suspended_attachment_2.js")
                } else {
                    include_str!("cases/suspended_attachment_3.js")
                },
            );
        });
    }
}

/// Invalid fresh data shapes fail before touching any supplied word,
/// including bytes that a later growth could reveal.
#[test]
fn reject_invalid_initial_storage() {
    let mut words = [AtomicU64::new(73)];
    let data = [0xff; 9];
    for (n, maximum, reason) in [
        (9, None, SharedError::Capacity),
        (1, Some(9), SharedError::Capacity),
        (2, Some(1), SharedError::InvalidLength),
    ] {
        assert!(
            matches!(SharedMemory::from_bytes(&BLOCKS, &mut words, &data[..n], maximum), Err(e) if e==reason)
        );
        assert_eq!(words[0].load(SeqCst), 73);
    }
}

/// A captured join callback needs a new grant after restore. Concurrent
/// grants must preserve the atomic order and the identity of each store,
/// even when independent hosts use identical registry keys.
#[test]
fn restored_join_races_the_original() {
    restored_grants(0, ResumeOrder::Race);
}

/// Either agent may complete its grant first. Signed overflow on the
/// selected lane must preserve its neighbor in the same backing word.
#[test]
fn restored_grants_preserve_the_neighbor_in_both_orders() {
    for initial in [i32::MAX, i32::MIN, -7, 0] {
        restored_grants(initial, ResumeOrder::Original);
        restored_grants(initial, ResumeOrder::Restored);
    }
}

fn restored_grants(initial: i32, order: ResumeOrder) {
    let setup = script(include_str!("cases/restored_grants.js"));
    let step = script(include_str!("cases/restored_grants_2.js"));
    let inspect = script(include_str!("cases/restored_grants_3.js"));
    let adjacent = script(include_str!("cases/restored_grants_4.js"));
    let offer = format!(
        include_str!("cases/restored_grants.js.in"),
        initial = initial
    );
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            for shared in [false, true] {
                let mut left = [AtomicU64::new(u64::MAX)];
                let mut right = [AtomicU64::new(u64::MAX)];
                let sender = Services::new(&mut left);
                let isolated = Services::new(&mut right);
                let receiver = if shared { &sender } else { &isolated };
                for service in [&sender, &isolated] {
                    check(&service.realm(&policy), &offer);
                }
                let original = sender.realm(&policy);
                let ValueHandle::Object(callback) = immediate_value(&original, &setup).unwrap()
                else {
                    panic!("expected a callable")
                };
                let mut image = Output::new(encoding);
                let callback = original.retain_object(callback).unwrap();
                let checkpoint = original.snapshot(&mut image).unwrap();
                let restore = || {
                    run(Realm::restore(
                        receiver,
                        &policy,
                        &checkpoint,
                        &mut image.input(),
                    ))
                    .unwrap()
                };
                let denied = restore();
                assert!(matches!(
                    immediate(&denied, &step),
                    Err(ExecutionError::Fault(Fault::MissingCapability(
                        Capability::Extension
                    )))
                ));

                let restored = restore();
                let restored_callback = restored
                    .restored_object(checkpoint.object(callback.key()).unwrap())
                    .unwrap();
                restored
                    .bind_function(
                        restored.object_handle(&restored_callback).unwrap(),
                        Some(JOIN),
                    )
                    .unwrap();
                check(&restored, include_str!("cases/restored_grants_5.js"));
                let pair = {
                    let mut a = pin!(original.execute(&step));
                    let mut b = pin!(restored.execute(&step));
                    let mut cx = Context::from_waker(Waker::noop());
                    sender.pause.store(true, SeqCst);
                    assert!(a.as_mut().poll(&mut cx).is_pending());
                    receiver.pause.store(true, SeqCst);
                    assert!(b.as_mut().poll(&mut cx).is_pending());
                    let ready = &Barrier::new(2);
                    thread::scope(|scope| match order {
                        ResumeOrder::Race => {
                            let one = scope.spawn(move || {
                                ready.wait();
                                run(a).unwrap()
                            });
                            ready.wait();
                            let two = run(b).unwrap();
                            [one.join().unwrap(), two]
                        }
                        ResumeOrder::Original => {
                            let one = scope.spawn(move || run(a).unwrap()).join().unwrap();
                            [one, run(b).unwrap()]
                        }
                        ResumeOrder::Restored => {
                            let two = scope.spawn(move || run(b).unwrap()).join().unwrap();
                            [run(a).unwrap(), two]
                        }
                    })
                };
                let num = |v: i32| Value::Number(f64::from(v));
                let added = initial.wrapping_add(7);
                let flipped = initial ^ 3;
                let expected = if shared {
                    if pair == [num(initial), num(added)] {
                        assert!(!matches!(order, ResumeOrder::Restored));
                        [added ^ 3; 2]
                    } else {
                        assert!(!matches!(order, ResumeOrder::Original));
                        assert_eq!(pair, [num(flipped), num(initial)]);
                        [flipped.wrapping_add(7); 2]
                    }
                } else {
                    assert_eq!(pair, [num(initial); 2]);
                    [added, flipped]
                };
                for (realm, value) in [&original, &restored].into_iter().zip(expected) {
                    assert_eq!(immediate(realm, &inspect).unwrap(), num(value));
                    assert_eq!(immediate(realm, &adjacent).unwrap(), num(i32::MIN + 1));
                }
            }
        }
    }
}

/// A module continuation observes a peer's intervening byte write through an
/// offset view. Revocation before resumption must prevent the atomic update.
#[test]
fn resumed_module_checks_shared_grant() {
    let source = include_str!("cases/resumed_module_checks_shared_grant.js");
    let options = CompileOptions {
        goal: Goal::Module,
        strict: false,
    };
    let compiled = run(compile(&Local, source, options, &Policy::default())).unwrap();
    for revoke in [false, true] {
        scenarios(|host, policy| {
            let code = run(import_cache(
                &Local,
                source,
                options,
                policy,
                &mut export_cache(&compiled),
            ))
            .unwrap();
            let sender = host.realm(policy);
            check(&sender, &format!("{LOCAL} {EXPORTED}"));
            let receiver = host.realm(policy);
            check(
                &receiver,
                &format!(
                    include_str!("cases/resumed_module_checks_shared_grant.js.in"),
                    LOCAL = LOCAL
                ),
            );
            let ValueHandle::Object(promise) = immediate_value(&receiver, &code).unwrap() else {
                panic!("expected a module evaluation promise")
            };
            assert_eq!(receiver.promise_result(promise).unwrap(), None);
            thread::scope(|scope| {
                scope.spawn(|| {
                    check(
                        &sender,
                        include_str!("cases/resumed_module_checks_shared_grant_2.js"),
                    )
                });
            });
            host.revoked.store(revoke, SeqCst);
            let resumed = next_job(&receiver);
            if revoke {
                assert!(matches!(
                    resumed,
                    Err(ExecutionError::Fault(Fault::MissingCapability(
                        Capability::SharedMemory
                    )))
                ));
                host.revoked.store(false, SeqCst);
                check(
                    &sender,
                    include_str!("cases/resumed_module_checks_shared_grant_3.js"),
                );
            } else {
                assert!(resumed.unwrap());
                check(
                    &sender,
                    include_str!("cases/resumed_module_checks_shared_grant_4.js"),
                );
                assert_eq!(receiver.promise_result(promise).unwrap(), None);
                assert!(next_job(&receiver).unwrap());
                assert_eq!(
                    receiver.promise_result(promise).unwrap(),
                    Some(ValueHandle::Undefined)
                );
                assert!(!next_job(&receiver).unwrap());
                check(
                    &sender,
                    include_str!("cases/resumed_module_checks_shared_grant_4.js"),
                );
            }
        });
    }
}

/// Cancellation cannot authorize a pending atomic write or undo a committed one.
/// The peer can still read the whole block, including the last partial word.
#[test]
fn cancel_between_module_jobs() {
    let source = include_str!("cases/cancel_between_module_jobs.js");
    let options = CompileOptions {
        goal: Goal::Module,
        strict: false,
    };
    let code = run(compile(&Local, source, options, &Policy::default())).unwrap();
    for commit in [false, true] {
        scenarios(|host, policy| {
            let peer = host.realm(policy);
            check(&peer, &format!("{LOCAL} {EXPORTED}"));
            let worker = host.realm(policy);
            check(
                &worker,
                &format!(
                    include_str!("cases/resumed_module_checks_shared_grant.js.in"),
                    LOCAL = LOCAL
                ),
            );
            let ValueHandle::Object(root) = immediate_value(&worker, &code).unwrap() else {
                panic!("expected a module evaluation promise");
            };
            if commit {
                assert!(next_job(&worker).unwrap());
            }
            assert_eq!(worker.promise_result(root).unwrap(), None);
            host.cancelled.store(true, SeqCst);
            assert!(matches!(
                next_job(&worker),
                Err(ExecutionError::Fault(Fault::Cancelled))
            ));
            host.cancelled.store(false, SeqCst);
            assert!(matches!(
                next_job(&worker),
                Err(ExecutionError::Fault(Fault::Cancelled))
            ));
            let expected = if commit {
                include_str!("cases/cancel_between_module_jobs_2.js")
            } else {
                UNCHANGED
            };
            thread::scope(|scope| {
                scope.spawn(|| check(&peer, expected));
            });
        });
    }
}

/// A parked module retains its aliases and spent fuel. Only an explicit
/// regrant may attach its private view to a peer's current bytes after restore.
#[test]
fn restored_module_needs_a_fresh_grant_and_remaining_fuel() {
    let options = CompileOptions {
        goal: Goal::Module,
        strict: false,
    };
    let source = include_str!("cases/restored_module_needs_a_fresh_grant_and_remaining_fuel.js");
    let code = run(compile(&Local, source, options, &Policy::default())).unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        scenarios(|host, policy| {
            let peer = host.realm(policy);
            check(&peer, &format!("{LOCAL} {EXPORTED}"));
            let original = host.realm(policy);
            let ValueHandle::Object(callback) = immediate_value(
                &original,
                &script(&format!(
                    include_str!(
                        "cases/restored_module_needs_a_fresh_grant_and_remaining_fuel.js.in"
                    ),
                    LOCAL = LOCAL
                )),
            )
            .unwrap() else {
                panic!("expected the installed callback")
            };
            let callback = original.retain_object(callback).unwrap();
            let ValueHandle::Object(root) = immediate_value(&original, &code).unwrap() else {
                panic!("expected a pending module")
            };
            let mut image = Output::new(encoding);
            let root = original.retain_object(root).unwrap();
            let saved = original.snapshot(&mut image).unwrap();
            let restore = |limit: &Policy| {
                run(pin!(Realm::restore(
                    host,
                    limit,
                    &saved,
                    &mut image.input()
                )))
                .unwrap()
            };
            let denied = restore(policy);
            assert!(matches!(
                next_job(&denied),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::Extension
                )))
            ));
            check(&peer, UNCHANGED);

            let mut limit = policy.clone();
            // Host rebinding and queue inspection need no guest credit.
            let fuel = saved.budget().used(Resource::Fuel);
            limit.set(Resource::Fuel, Limit::Finite(fuel));
            let limited = restore(&limit);
            let limited_callback = limited
                .restored_object(saved.object(callback.key()).unwrap())
                .unwrap();
            limited
                .bind_function(
                    limited.object_handle(&limited_callback).unwrap(),
                    Some(JOIN),
                )
                .unwrap();
            assert!(limited.has_ready_job().unwrap());
            assert!(jillclimb_host::poll(pin!(limited.run_next_job())).is_pending());
            check(&peer, UNCHANGED);

            let granted = restore(policy);
            let granted_callback = granted
                .restored_object(saved.object(callback.key()).unwrap())
                .unwrap();
            granted
                .bind_function(
                    granted.object_handle(&granted_callback).unwrap(),
                    Some(JOIN),
                )
                .unwrap();
            let resumed = granted
                .restored_object(saved.object(root.key()).unwrap())
                .unwrap();
            for (worker, root) in [(&original, &root), (&granted, &resumed)] {
                assert_eq!(
                    worker
                        .promise_result(worker.object_handle(root).unwrap())
                        .unwrap(),
                    None
                );
                assert!(worker.has_ready_job().unwrap());
                thread::scope(|s| {
                    s.spawn(|| {
                        check(
                            &peer,
                            include_str!(
                                "cases/restored_module_needs_a_fresh_grant_and_remaining_fuel_2.js"
                            ),
                        )
                    });
                });
                assert!(next_job(worker).unwrap());
                check(
                    &peer,
                    include_str!(
                        "cases/restored_module_needs_a_fresh_grant_and_remaining_fuel_3.js"
                    ),
                );
                assert!(next_job(worker).unwrap());
                assert!(!worker.has_ready_job().unwrap());
                assert_eq!(
                    worker
                        .promise_result(worker.object_handle(root).unwrap())
                        .unwrap(),
                    Some(ValueHandle::Undefined)
                );
                // Missing escrow is final even when the caller is willing to wait.
                assert!(matches!(
                    run(worker.wait_snapshot(&mut Output::new(encoding))),
                    Err(SnapshotError::Fault(Fault::Unsupported))
                ));
                assert!(matches!(
                    worker.snapshot(&mut Output::new(encoding)),
                    Err(SnapshotError::Fault(Fault::Unsupported))
                ));
            }
        });
    }
}
