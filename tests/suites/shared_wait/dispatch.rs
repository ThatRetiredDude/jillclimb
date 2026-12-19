//! Public Atomics dispatch and delivery across independently leased realms.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::io;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::task::{Context, Poll, Waker};
use std::thread;

use jillclimb::{
    BindError, Capability, Checkpoint, CompileOptions, DynamicRequest, ExecutionError, Fault, Goal,
    Limit, ModuleKey, ModuleLoader, ModuleRequest, ModuleResolution, ModuleSlot, Policy, Program,
    Realm, Resource, SharedId, SharedMemory, SnapshotError, Timeout, Value, ValueHandle, WaitQueue,
    WaitSlot, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_shared_probe::Probe;
use jillclimb_snapshot_examples::{Encoding, Output};

static BLOCKS: jillclimb::SharedBlocks = jillclimb::SharedBlocks::new();

#[derive(Clone, Copy)]
enum Boundary {
    Job,
    Clock,
    Inspect,
    Rejections,
    RepeatJoin,
}

#[derive(Default)]
struct Loader {
    requests: AtomicUsize,
}

impl ModuleLoader for Loader {
    type Error = io::Error;
    type ModuleBuffer = Vec<ModuleSlot>;

    async fn module_buffer(&self, slots: usize) -> io::Result<Self::ModuleBuffer> {
        jillclimb_host::storage(slots).map_err(io::Error::other)
    }

    async fn resolve(&self, _: ModuleKey, _: ModuleRequest<'_>) -> io::Result<ModuleResolution> {
        Ok(ModuleResolution::Denied)
    }

    async fn resolve_dynamic(&self, request: DynamicRequest<'_>) -> io::Result<ModuleResolution> {
        self.requests.fetch_add(1, Ordering::Relaxed);
        if request.specifier().iter().copied().eq("dep".encode_utf16()) {
            Ok(ModuleResolution::Module(ModuleKey(0)))
        } else {
            Ok(ModuleResolution::Denied)
        }
    }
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

fn module(source: &str) -> Program<Vec<u8>> {
    let options = CompileOptions {
        goal: Goal::Module,
        strict: false,
    };
    run(pin!(compile(&Local, source, options, &Policy::default()))).unwrap()
}

fn restore_realm<'h, 'm>(
    host: &'h Probe<'m>,
    policy: &Policy,
    checkpoint: &Checkpoint,
    output: &Output,
) -> Realm<'h, Probe<'m>> {
    run(pin!(Realm::restore(
        host,
        policy,
        checkpoint,
        &mut output.input()
    )))
    .unwrap()
}

// Give repeated immediate polls their own frame. run checks for completion
// on the first poll. Contended operations use drive below.
fn execute(
    realm: &Realm<'_, Probe<'_>>,
    program: &Program<Vec<u8>>,
) -> Result<Value, ExecutionError<io::Error>> {
    run(pin!(realm.execute(program)))
}

fn ready_job(realm: &Realm<'_, Probe<'_>>) -> Result<bool, ExecutionError<io::Error>> {
    run(pin!(realm.run_next_job()))
}

fn module_job(
    realm: &Realm<'_, Probe<'_>>,
    modules: &[Program<Vec<u8>>],
    loader: &Loader,
) -> Result<bool, ExecutionError<io::Error>> {
    run(pin!(realm.run_next_module_job(modules, loader)))
}

fn poll_timeout(realm: &Realm<'_, Probe<'_>>) -> Result<Timeout, ExecutionError<io::Error>> {
    run(pin!(realm.poll_timeout()))
}

fn eval(realm: &Realm<'_, Probe<'_>>, source: &str) -> Value {
    execute(realm, &script(source)).unwrap()
}

fn setup(realm: &Realm<'_, Probe<'_>>) {
    for (key, source) in [
        (0, include_str!("dispatch_cases/setup.js")),
        (1, include_str!("dispatch_cases/setup_2.js")),
        (2, include_str!("dispatch_cases/setup_3.js")),
    ] {
        let Some(id) = drive(pin!(realm.execute_object(&script(source)))).unwrap() else {
            panic!("expected buffer")
        };
        jillclimb_host::run(realm.bind_shared(id, SharedId::new(key))).unwrap();
    }
}

fn jobs(realm: &Realm<'_, Probe<'_>>, count: usize) {
    for _ in 0..count {
        assert!(ready_job(realm).unwrap());
    }
    assert!(!ready_job(realm).unwrap());
}

/// Contending for the waiter list may yield. No guest registration
/// blocks this polling thread.
fn drive<F>(mut task: Pin<&mut F>) -> F::Output
where
    F: Future + Send,
{
    let mut context = Context::from_waker(Waker::noop());
    loop {
        match task.as_mut().poll(&mut context) {
            Poll::Ready(result) => return result,
            Poll::Pending => thread::yield_now(),
        }
    }
}

// Construct each future here to bound temporary storage on the host stack.
fn try_eval(
    realm: &Realm<'_, Probe<'_>>,
    program: &Program<Vec<u8>>,
) -> Result<Value, ExecutionError<io::Error>> {
    drive(pin!(realm.execute(program)))
}

fn next_job(realm: &Realm<'_, Probe<'_>>) -> bool {
    drive(pin!(realm.run_next_job())).unwrap()
}

/// A restored guest needs both grants. A racing store followed by notify
/// must either win the comparison or deliver one reaction in the other agent.
/// Snapshot waiters must wait for remote delivery even with host escrow.
#[test]
fn restored_witness_races_notification() {
    const STACK: usize = 128 * 1024;
    thread::Builder::new()
        .stack_size(STACK)
        .spawn(|| exercise_witness(STACK))
        .unwrap()
        .join()
        .unwrap();
}

fn exercise_witness(stack: usize) {
    let prepare = script(include_str!("dispatch_cases/exercise_witness.js"));
    let reset = script(include_str!("dispatch_cases/exercise_witness_2.js"));
    let wait = script(include_str!("dispatch_cases/exercise_witness_3.js"));
    let notify = script(include_str!("dispatch_cases/exercise_witness_4.js"));
    let pending = script(include_str!("dispatch_cases/exercise_witness_5.js"));
    let delivered = script(include_str!("dispatch_cases/exercise_witness_6.js"));
    let changed = script(include_str!("dispatch_cases/exercise_witness_7.js"));
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut slots = [WaitSlot::default()];
            let queue = WaitQueue::new(&mut slots);
            let mut words = [AtomicU64::new(0)];
            let mut other = [AtomicU64::new(0)];
            let block = SharedMemory::new(&BLOCKS, &mut words, 8, None)
                .unwrap()
                .with_waiters(&queue)
                .unwrap();
            let spare = SharedMemory::new(&BLOCKS, &mut other, 8, None)
                .unwrap()
                .with_waiters(&queue)
                .unwrap();
            let host = Probe::new(&block, &spare).with_escrow();
            let mut sender = Realm::new(&host, &policy);
            sender.join_wait_queue(&queue).unwrap();
            let Some(id) = drive(pin!(sender.execute_owned_object(&prepare))).unwrap() else {
                panic!("expected the buffer from the trusted script");
            };
            let mut snapshot = Output::new(encoding);
            let cp = sender.snapshot(&mut snapshot).unwrap();
            jillclimb_host::run(
                sender.bind_shared(sender.object_handle(&id).unwrap(), SharedId::new(0)),
            )
            .unwrap();
            let restore = |key| {
                let realm = restore_realm(&host, &policy, &cp, &snapshot);
                let buffer = realm.restored_object(cp.object(id.key()).unwrap()).unwrap();
                jillclimb_host::run(
                    realm.bind_shared(realm.object_handle(&buffer).unwrap(), SharedId::new(key)),
                )
                .unwrap();
                drop(buffer);
                realm
            };
            let denied = restore(1);
            assert!(matches!(
                try_eval(&denied, &wait),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::AtomicWait
                )))
            ));
            let mut receiver = restore(1);
            receiver.join_wait_queue(&queue).unwrap();
            let mut distinct = restore(2);
            distinct.join_wait_queue(&queue).unwrap();

            let react = |realm: &Realm<'_, Probe<'_>>| {
                assert_eq!(try_eval(realm, &pending).unwrap(), Value::Boolean(true));
                assert!(next_job(realm));
                assert_eq!(try_eval(realm, &delivered).unwrap(), Value::Boolean(true));
            };
            let complete = |queued| {
                if queued {
                    assert!(matches!(
                        receiver.snapshot(&mut Output::new(encoding)),
                        Err(SnapshotError::Busy)
                    ));
                    assert!(next_job(&receiver));
                    react(&receiver);
                } else {
                    assert_eq!(try_eval(&receiver, &changed).unwrap(), Value::Boolean(true));
                }
                assert!(!next_job(&receiver));
            };

            // Force both legal orders and reject the two unrelated notifications.
            assert_eq!(try_eval(&receiver, &wait).unwrap(), Value::Boolean(true));
            assert_eq!(try_eval(&distinct, &notify).unwrap(), Value::Number(0.0));
            assert_eq!(
                try_eval(
                    &sender,
                    &script(include_str!("dispatch_cases/exercise_witness_8.js"))
                )
                .unwrap(),
                Value::Number(0.0)
            );
            assert!(!next_job(&receiver));
            assert!(matches!(
                receiver.snapshot(&mut Output::new(encoding)),
                Err(SnapshotError::Busy)
            ));
            let mut image = Output::new(encoding);
            let checkpoint = {
                let mut save = pin!(receiver.wait_snapshot(&mut image));
                assert!(jillclimb_host::poll(save.as_mut()).is_pending());
                assert_eq!(try_eval(&sender, &notify).unwrap(), Value::Number(1.0));
                assert!(jillclimb_host::poll(save.as_mut()).is_pending());
                assert!(next_job(&receiver));
                run(save).unwrap()
            };
            let resumed = restore_realm(&host, &policy, &checkpoint, &image);
            for realm in [&receiver, &resumed] {
                react(realm);
                assert!(!next_job(realm));
            }
            assert_eq!(try_eval(&sender, &notify).unwrap(), Value::Number(0.0));
            assert_eq!(try_eval(&receiver, &wait).unwrap(), Value::Boolean(false));
            complete(false);

            thread::scope(|scope| {
                let (start, round) = std::sync::mpsc::sync_channel::<bool>(0);
                let (finish, count) = std::sync::mpsc::sync_channel(0);
                let notify = &notify;
                let sender_ref = &sender;
                thread::Builder::new()
                    .stack_size(stack)
                    .spawn_scoped(scope, move || {
                        for defer in round {
                            if defer {
                                thread::yield_now();
                            }
                            finish.send(try_eval(sender_ref, notify).unwrap()).unwrap();
                        }
                    })
                    .unwrap();
                for trial in 0..32 {
                    assert_eq!(try_eval(&receiver, &reset).unwrap(), Value::Number(0.0));
                    start.send(trial % 2 == 0).unwrap();
                    if trial % 2 == 1 {
                        thread::yield_now();
                    }
                    let Value::Boolean(queued) = try_eval(&receiver, &wait).unwrap() else {
                        panic!("expected registration status")
                    };
                    assert_eq!(count.recv().unwrap(), Value::Number(f64::from(queued)));
                    complete(queued);
                }
            });
            assert!(!next_job(&sender));
        }
    }
}

/// One notify selects mixed-width aliases from both agents in FIFO order.
/// The local resolution is inline, the remote one is a separate task, and
/// neither agent can run the other's Promise reactions.
#[test]
fn local_and_remote_delivery() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut slots: [WaitSlot; 4] = Default::default();
        let queue = WaitQueue::new(&mut slots);
        let mut words = [AtomicU64::new(0)];
        let mut other = [AtomicU64::new(0)];
        let block = SharedMemory::new(&BLOCKS, &mut words, 8, None)
            .unwrap()
            .with_waiters(&queue)
            .unwrap();
        let second = SharedMemory::new(&BLOCKS, &mut other, 8, None)
            .unwrap()
            .with_waiters(&queue)
            .unwrap();
        let host = Probe::new(&block, &second);
        let mut left = Realm::new(&host, &policy);
        let mut right = Realm::new(&host, &policy);
        for realm in [&mut left, &mut right] {
            let joined: Result<(), BindError<std::convert::Infallible>> =
                realm.join_wait_queue(&queue);
            joined.unwrap();
            setup(realm);
            assert!(matches!(
                realm.join_wait_queue(&queue),
                Err(BindError::AlreadyBound)
            ));
        }
        eval(
            &left,
            include_str!("dispatch_cases/local_and_remote_delivery.js"),
        );
        eval(
            &right,
            include_str!("dispatch_cases/local_and_remote_delivery_2.js"),
        );
        eval(
            &left,
            include_str!("dispatch_cases/local_and_remote_delivery_3.js"),
        );
        eval(
            &right,
            include_str!("dispatch_cases/local_and_remote_delivery_4.js"),
        );
        let wake = script(include_str!(
            "dispatch_cases/local_and_remote_delivery_5.js"
        ));
        thread::scope(|threads| {
            let value = threads
                .spawn(|| execute(&left, &wake).unwrap())
                .join()
                .unwrap();
            assert_eq!(value, Value::Boolean(true));
        });
        for realm in [&left, &right] {
            assert_eq!(poll_timeout(realm).unwrap(), Timeout::Idle);
            assert!(matches!(
                realm.snapshot(&mut Output::new(Encoding::Fixed)),
                Err(SnapshotError::Busy)
            ));
        }
        jobs(&left, 3);
        assert_eq!(
            eval(
                &left,
                include_str!("dispatch_cases/local_and_remote_delivery_6.js")
            ),
            Value::Boolean(true)
        );
        assert_eq!(
            eval(
                &right,
                include_str!("dispatch_cases/local_and_remote_delivery_7.js")
            ),
            Value::Boolean(true)
        );
        jobs(&right, 4);
        assert_eq!(
            eval(
                &right,
                include_str!("dispatch_cases/local_and_remote_delivery_8.js")
            ),
            Value::Boolean(true)
        );
        jobs(&left, 2);
        assert_eq!(
            eval(
                &left,
                include_str!("dispatch_cases/local_and_remote_delivery_9.js")
            ),
            Value::Boolean(true)
        );
    }
}

/// Sharing bytes conveys no scheduling authority. A rejected or cancelled
/// evaluation and a dropped realm must leave no externally reachable signal.
#[test]
fn explicit_membership_and_cleanup() {
    let wait = script(include_str!(
        "dispatch_cases/explicit_membership_and_cleanup.js"
    ));
    for policy in [Policy::default(), Policy::permissive()] {
        let mut slots = [WaitSlot::default()];
        let queue = WaitQueue::new(&mut slots);
        let foreign = WaitQueue::new(&mut []);
        let mut words = [AtomicU64::new(0)];
        let block = SharedMemory::new(&BLOCKS, &mut words, 8, None)
            .unwrap()
            .with_waiters(&queue)
            .unwrap();
        let host = Probe::new(&block, &block);
        let mut observer = Realm::new(&host, &policy);
        observer.join_wait_queue(&queue).unwrap();
        setup(&observer);
        for wrong in [false, true] {
            let mut realm = Realm::new(&host, &policy);
            if wrong {
                realm.join_wait_queue(&foreign).unwrap();
            }
            setup(&realm);
            assert!(matches!(
                execute(&realm, &wait),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::AtomicWait
                )))
            ));
        }
        let mut zero = policy.clone();
        zero.set(Resource::Jobs, Limit::Finite(0));
        let mut realm = Realm::new(&host, &zero);
        realm.join_wait_queue(&queue).unwrap();
        setup(&realm);
        assert!(matches!(
            execute(&realm, &wait),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Jobs)))
        ));
        for _ in 0..2 {
            let mut owner = Realm::new(&host, &policy);
            owner.join_wait_queue(&queue).unwrap();
            setup(&owner);
            assert_eq!(execute(&owner, &wait).unwrap(), Value::Boolean(true));
            drop(owner);
            assert_eq!(
                eval(
                    &observer,
                    include_str!("dispatch_cases/explicit_membership_and_cleanup_2.js")
                ),
                Value::Number(0.0)
            );
        }
        let mut owner = Realm::new(&host, &policy);
        owner.join_wait_queue(&queue).unwrap();
        setup(&owner);
        assert_eq!(execute(&owner, &wait).unwrap(), Value::Boolean(true));
        assert_eq!(execute(&owner, &wait).unwrap(), Value::Boolean(false));
        assert_eq!(
            eval(
                &observer,
                include_str!("dispatch_cases/explicit_membership_and_cleanup_2.js")
            ),
            Value::Number(1.0)
        );
        jobs(&owner, 1);
        assert_eq!(execute(&observer, &wait).unwrap(), Value::Boolean(true));
        assert_eq!(
            eval(
                &observer,
                include_str!("dispatch_cases/explicit_membership_and_cleanup_2.js")
            ),
            Value::Number(1.0)
        );
    }
}

/// Exhausting shared wait slots must leave peers on disjoint blocks usable.
/// A refused registration must release its promise and job credit.
#[test]
fn full_queue_preserves_peer() {
    let mut slots = [WaitSlot::default()];
    let queue = WaitQueue::new(&mut slots);
    let mut left = [AtomicU64::new(0)];
    let mut right = [AtomicU64::new(0)];
    let first = SharedMemory::new(&BLOCKS, &mut left, 8, None)
        .unwrap()
        .with_waiters(&queue)
        .unwrap();
    let second = SharedMemory::new(&BLOCKS, &mut right, 8, None)
        .unwrap()
        .with_waiters(&queue)
        .unwrap();
    let host = Probe::new(&first, &first);
    let peer_host = Probe::new(&second, &second);
    let mut policy = Policy::default();
    policy.set(Resource::Jobs, Limit::Finite(1));
    let mut owner = Realm::new(&host, &policy);
    let mut peer = Realm::new(&peer_host, &policy);
    for realm in [&mut owner, &mut peer] {
        realm.join_wait_queue(&queue).unwrap();
        setup(realm);
    }
    assert_eq!(
        eval(
            &owner,
            include_str!("dispatch_cases/explicit_membership_and_cleanup.js")
        ),
        Value::Boolean(true)
    );
    assert_eq!(
        eval(&peer, include_str!("dispatch_cases/full_queue.js")),
        Value::Boolean(true)
    );
    assert_eq!(poll_timeout(&peer).unwrap(), Timeout::Idle);
    jobs(&peer, 0);
    drop(owner);
    assert_eq!(
        eval(&peer, include_str!("dispatch_cases/retry_wait.js")),
        Value::Boolean(true)
    );
}

/// Clean terminal failures keep the latched cause and release every
/// external wait, including a notification already selected for delivery.
#[test]
fn cancellation_before_guest_mutation_retires_registrations() {
    let wait = script(include_str!(
        "dispatch_cases/cancellation_before_guest_mutation_retires_registrations.js"
    ));
    for policy in [Policy::default(), Policy::permissive()] {
        let mut slots = [WaitSlot::default()];
        let queue = WaitQueue::new(&mut slots);
        let mut words = [AtomicU64::new(0)];
        let block = SharedMemory::new(&BLOCKS, &mut words, 8, None)
            .unwrap()
            .with_waiters(&queue)
            .unwrap();
        let peer_host = Probe::new(&block, &block);
        let mut peer = Realm::new(&peer_host, &policy);
        peer.join_wait_queue(&queue).unwrap();
        setup(&peer);
        for boundary in [
            Boundary::Job,
            Boundary::Clock,
            Boundary::Inspect,
            Boundary::Rejections,
            Boundary::RepeatJoin,
        ] {
            let host = Probe::new(&block, &block);
            let mut owner = Realm::new(&host, &policy);
            owner.join_wait_queue(&queue).unwrap();
            setup(&owner);
            let Some(object) = run(pin!(owner.execute_object(&script(include_str!(
                "dispatch_cases/cancellation_before_guest_mutation_retires_registrations_2.js"
            )))))
            .unwrap() else {
                panic!("expected ordinary object")
            };
            assert_eq!(execute(&owner, &wait).unwrap(), Value::Boolean(true));
            if matches!(boundary, Boundary::Clock) {
                assert_eq!(
                    eval(
                        &peer,
                        include_str!("dispatch_cases/explicit_membership_and_cleanup_2.js")
                    ),
                    Value::Number(1.0)
                );
            }
            host.cancel();
            match boundary {
                Boundary::Job => assert!(matches!(
                    ready_job(&owner),
                    Err(ExecutionError::Fault(Fault::Cancelled))
                )),
                Boundary::Clock => assert!(matches!(
                    poll_timeout(&owner),
                    Err(ExecutionError::Fault(Fault::Cancelled))
                )),
                Boundary::Inspect => assert!(matches!(
                    owner.inspect_object(object, &[u16::from(b'x')]),
                    Err(ExecutionError::Fault(Fault::Cancelled))
                )),
                Boundary::Rejections => assert!(matches!(
                    owner.has_unhandled_rejection(),
                    Err(ExecutionError::Fault(Fault::Cancelled))
                )),
                Boundary::RepeatJoin => assert!(matches!(
                    owner.join_wait_queue(&queue),
                    Err(BindError::Fault(Fault::Cancelled))
                )),
            }
            host.reset_cancellation();
            assert_eq!(
                eval(
                    &peer,
                    include_str!("dispatch_cases/explicit_membership_and_cleanup_2.js")
                ),
                Value::Number(0.0)
            );
            assert_eq!(execute(&peer, &wait).unwrap(), Value::Boolean(true));
            assert!(matches!(
                ready_job(&owner),
                Err(ExecutionError::Fault(Fault::Cancelled))
            ));
            assert_eq!(
                eval(
                    &peer,
                    include_str!("dispatch_cases/explicit_membership_and_cleanup_2.js")
                ),
                Value::Number(1.0)
            );
        }
    }
}

/// A parked module and its second import survive restore. The same grant
/// ID can name a different store in each host. Wakes stay on that store.
#[test]
fn restored_import_waits_on_its_own_grant() {
    let prepare = script(include_str!(
        "dispatch_cases/restored_import_waits_on_its_own_grant.js"
    ));
    let modules = [module(include_str!(
        "dispatch_cases/restored_import_waits_on_its_own_grant_2.js"
    ))];
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut slots = [WaitSlot::default(), WaitSlot::default()];
            let queue = WaitQueue::new(&mut slots);
            let mut a = [AtomicU64::new(0)];
            let mut c = [AtomicU64::new(0)];
            let left = SharedMemory::new(&BLOCKS, &mut a, 8, None)
                .unwrap()
                .with_waiters(&queue)
                .unwrap();
            let right = SharedMemory::new(&BLOCKS, &mut c, 8, None)
                .unwrap()
                .with_waiters(&queue)
                .unwrap();
            let original = Probe::new(&left, &right).with_imports();
            let fresh = Probe::new(&right, &left).with_imports();
            let loader = Loader::default();
            let mut live = Realm::new(&original, &policy);
            let Some(buffer) = drive(pin!(live.execute_owned_object(&prepare))).unwrap() else {
                panic!("expected the buffer from the trusted script");
            };
            assert!(module_job(&live, &modules, &loader).unwrap());
            let mut output = Output::new(encoding);
            let checkpoint = live.snapshot(&mut output).unwrap();
            let mut restored = restore_realm(&fresh, &policy, &checkpoint, &output);
            let restored_buffer = restored
                .restored_object(checkpoint.object(buffer.key()).unwrap())
                .unwrap();
            for (realm, buffer) in [(&live, buffer), (&restored, restored_buffer)] {
                assert_eq!(
                    eval(
                        realm,
                        include_str!("dispatch_cases/restored_import_waits_on_its_own_grant_3.js")
                    ),
                    Value::Boolean(true)
                );
                jillclimb_host::run(
                    realm.bind_shared(realm.object_handle(&buffer).unwrap(), SharedId::new(0)),
                )
                .unwrap();
            }
            for realm in [&mut live, &mut restored] {
                realm.join_wait_queue(&queue).unwrap();
                assert!(module_job(realm, &modules, &loader).unwrap());
                assert_eq!(
                    eval(
                        realm,
                        include_str!("dispatch_cases/restored_import_waits_on_its_own_grant_4.js")
                    ),
                    Value::Undefined
                );
                jobs(realm, 1);
                assert_eq!(
                    eval(
                        realm,
                        include_str!("dispatch_cases/restored_import_waits_on_its_own_grant_5.js")
                    ),
                    Value::Boolean(true)
                );
                assert!(matches!(
                    realm.snapshot(&mut Output::new(encoding)),
                    Err(SnapshotError::Busy)
                ));
            }
            assert_eq!(loader.requests.load(Ordering::Relaxed), 3);
            let mut peer = Realm::new(&original, &policy);
            peer.join_wait_queue(&queue).unwrap();
            setup(&peer);
            for (realm, other, name, digit) in
                [(&live, &restored, "a", 7), (&restored, &live, "c", 41)]
            {
                let source = format!(
                    include_str!("dispatch_cases/restored_import_waits_on_its_own_grant.js.in"),
                    name = name,
                    digit = digit
                );
                let selected = thread::scope(|s| s.spawn(|| eval(&peer, &source)).join().unwrap());
                assert_eq!(selected, Value::Number(1.0));
                assert!(!next_job(other));
                // Remote delivery precedes the six module and reaction turns.
                jobs(realm, 7);
                assert_eq!(
                    eval(
                        realm,
                        include_str!("dispatch_cases/restored_import_waits_on_its_own_grant_6.js")
                    ),
                    Value::Boolean(true)
                );
                assert_eq!(
                    eval(realm, include_str!("dispatch_cases/read_first_digit.js")),
                    Value::Number(f64::from(digit))
                );
                assert!(!realm.has_unhandled_rejection().unwrap());
            }
        }
    }
}

/// A remote wake cannot bypass a queued import or its loader. Cancellation
/// at any module entry releases the selected ticket without dispatching it.
#[test]
fn selected_wait_preserves_the_import_fifo() {
    enum Cancel {
        Inspect,
        Load,
        Result,
        Rejections,
        Ready,
    }
    let modules = [module(include_str!(
        "dispatch_cases/selected_wait_preserves_the_import_fifo.js"
    ))];
    let register = script(include_str!(
        "dispatch_cases/selected_wait_preserves_the_import_fifo_2.js"
    ));
    for policy in [Policy::default(), Policy::permissive()] {
        let mut slots = [WaitSlot::default()];
        let queue = WaitQueue::new(&mut slots);
        let mut words = [AtomicU64::new(0)];
        let block = SharedMemory::new(&BLOCKS, &mut words, 8, None)
            .unwrap()
            .with_waiters(&queue)
            .unwrap();
        let peer_host = Probe::new(&block, &block);
        let mut peer = Realm::new(&peer_host, &policy);
        peer.join_wait_queue(&queue).unwrap();
        setup(&peer);
        for cancel in [
            None,
            Some(Cancel::Inspect),
            Some(Cancel::Load),
            Some(Cancel::Result),
            Some(Cancel::Rejections),
            Some(Cancel::Ready),
        ] {
            let host = Probe::new(&block, &block).with_imports();
            let mut owner = Realm::new(&host, &policy);
            owner.join_wait_queue(&queue).unwrap();
            setup(&owner);
            let loader = Loader::default();
            let Some(wait) = drive(pin!(owner.execute_object(&register))).unwrap() else {
                panic!("expected a pending wait");
            };
            assert_eq!(
                eval(
                    &peer,
                    include_str!("dispatch_cases/explicit_membership_and_cleanup_2.js")
                ),
                Value::Number(1.0)
            );
            assert!(owner.has_ready_job().unwrap());
            assert!(owner.pending_module(|_| ()).unwrap().is_none());
            assert!(next_job(&owner));
            assert_eq!(
                eval(&owner, include_str!("dispatch_cases/read_trace.js")),
                Value::Number(1.0)
            );
            assert!(owner.has_ready_job().unwrap());
            assert_eq!(owner.pending_module(|_| ()).unwrap(), Some(()));
            assert!(matches!(
                ready_job(&owner),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::ModuleLoader
                )))
            ));
            assert_eq!(owner.promise_result(wait).unwrap(), None);
            if let Some(boundary) = cancel {
                host.cancel();
                let error = match boundary {
                    Cancel::Inspect => owner
                        .pending_module(|_| panic!("cancelled request"))
                        .unwrap_err(),
                    Cancel::Load => module_job(&owner, &modules, &loader).unwrap_err(),
                    Cancel::Result => owner.promise_result(wait).unwrap_err(),
                    Cancel::Rejections => owner.unhandled_rejections().unwrap_err(),
                    Cancel::Ready => owner.has_ready_job().unwrap_err(),
                };
                assert!(matches!(error, ExecutionError::Fault(Fault::Cancelled)));
                assert_eq!(loader.requests.load(Ordering::Relaxed), 0);
                host.reset_cancellation();
                assert_eq!(
                    eval(
                        &peer,
                        include_str!(
                            "dispatch_cases/cancellation_before_guest_mutation_retires_registrations.js"
                        )
                    ),
                    Value::Boolean(true)
                );
                assert!(matches!(
                    ready_job(&owner),
                    Err(ExecutionError::Fault(Fault::Cancelled))
                ));
                drop(owner);
                assert_eq!(
                    eval(
                        &peer,
                        include_str!("dispatch_cases/explicit_membership_and_cleanup_2.js")
                    ),
                    Value::Number(1.0)
                );
                continue;
            }
            assert!(module_job(&owner, &modules, &loader).unwrap());
            assert_eq!(loader.requests.load(Ordering::Relaxed), 1);
            for _ in 0..16 {
                // Only an empty FIFO permits delivery of the selected wake.
                let queued = owner.has_ready_job().unwrap();
                assert!(next_job(&owner));
                let woke = owner.promise_result(wait).unwrap().is_some();
                assert_eq!(woke, !queued);
                if woke {
                    break;
                }
            }
            assert!(matches!(
                owner.promise_result(wait).unwrap(),
                Some(ValueHandle::String(_))
            ));
            assert_eq!(
                eval(&owner, include_str!("dispatch_cases/read_trace.js")),
                Value::Number(12.0)
            );
            assert!(owner.has_ready_job().unwrap());
            jobs(&owner, 1);
            assert!(!owner.has_ready_job().unwrap());
            assert_eq!(
                eval(&owner, include_str!("dispatch_cases/read_trace.js")),
                Value::Number(123.0)
            );
            assert!(!owner.has_unhandled_rejection().unwrap());
        }
    }
}

/// Completed external waits cease to pin the heap. Compaction can then
/// recycle their Promise slots while the agent still belongs to this realm.
#[test]
fn completed_wait_survives_compaction() {
    let policy = Policy::default();
    let mut slots = [WaitSlot::default()];
    let queue = WaitQueue::new(&mut slots);
    let mut words = [AtomicU64::new(0)];
    let block = SharedMemory::new(&BLOCKS, &mut words, 8, None)
        .unwrap()
        .with_waiters(&queue)
        .unwrap();
    let host = Probe::new(&block, &block).with_escrow();
    let mut owner = Realm::new(&host, &policy);
    let mut peer = Realm::new(&host, &policy);
    for realm in [&mut owner, &mut peer] {
        realm.join_wait_queue(&queue).unwrap();
        setup(realm);
    }
    let wait = script(include_str!(
        "dispatch_cases/cancellation_before_guest_mutation_retires_registrations.js"
    ));
    let notify = script(include_str!(
        "dispatch_cases/explicit_membership_and_cleanup_2.js"
    ));
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        for _ in 0..4 {
            assert_eq!(execute(&owner, &wait).unwrap(), Value::Boolean(true));
            assert_eq!(execute(&owner, &notify).unwrap(), Value::Number(1.0));
        }
        owner.snapshot(&mut Output::new(encoding)).unwrap();
        assert_eq!(execute(&owner, &wait).unwrap(), Value::Boolean(true));
        assert_eq!(execute(&peer, &notify).unwrap(), Value::Number(1.0));
        assert!(ready_job(&owner).unwrap());
        jobs(&owner, 0);
    }
}
