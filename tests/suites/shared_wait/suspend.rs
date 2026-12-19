//! Public synchronous Atomics waits driven by a deterministic host scheduler.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::future::poll_fn;
use std::io;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::thread;

use jillclimb::{
    Capability, CompileOptions, ExecutionError, ExtensionHost, Fault, Host, Limit, Policy, Program,
    Realm, Resource, SharedId, SharedMemory, SnapshotError, Timeout, Value, WaitQueue, WaitSignal,
    WaitSlot, compile,
};
use jillclimb_host::{Local, Wakes, run};
use jillclimb_snapshot_examples::{Encoding, Output};

macro_rules! storage {
    (BufferBytes, buffer_bytes, $element:ty) => {
        type BufferBytes = Vec<u8>;

        fn can_suspend(&self) -> bool {
            !self.disabled.load(SeqCst)
        }

        fn shared_memory(&self, key: SharedId) -> Option<&SharedMemory<'_>> {
            (key.index() == 0 && !self.revoked.load(SeqCst)).then_some(self.memory)
        }

        fn wake_waiters(&self) {
            self.signal();
            if self.cancel_on_wake.swap(false, SeqCst) {
                self.cancelled.store(true, SeqCst);
            }
        }

        async fn suspend(&self, signal: WaitSignal<'_>, at: Option<i64>) -> io::Result<Option<()>> {
            self.wait(signal, at).await
        }

        async fn buffer_bytes(&self, count: usize) -> io::Result<Vec<u8>> {
            jillclimb_host::storage(count).map_err(io::Error::other)
        }
    };
    ($buffer:ident, $request:ident, $element:ty) => {
        type $buffer = Vec<$element>;
        async fn $request(&self, count: usize) -> io::Result<Self::$buffer> {
            jillclimb_host::storage(count).map_err(io::Error::other)
        }
    };
}

static BLOCKS: jillclimb::SharedBlocks = jillclimb::SharedBlocks::new();

// This test scheduler admits one suspended evaluation at a time.
struct Scheduler<'a> {
    memory: &'a SharedMemory<'a>,
    task: Mutex<Option<Waker>>,
    timer: Timer,
    cancel_on_wake: AtomicBool,
    cancelled: AtomicBool,
    revoked: AtomicBool,
    disabled: AtomicBool,
    mode: Mutex<Mode>,
}

impl<'a> Scheduler<'a> {
    fn new(memory: &'a SharedMemory<'a>) -> Self {
        Self {
            memory,
            task: Mutex::new(None),
            timer: Timer {
                now: AtomicI64::new(20),
                reads: AtomicUsize::new(0),
                pause_clock: AtomicBool::new(false),
            },
            cancel_on_wake: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            revoked: AtomicBool::new(false),
            disabled: AtomicBool::new(false),
            mode: Mutex::new(Mode::Regular),
        }
    }

    fn signal(&self) {
        let task = self.task.lock().unwrap().take();
        if let Some(task) = task {
            task.wake();
        }
    }

    async fn wait(&self, signal: WaitSignal<'_>, at: Option<i64>) -> io::Result<Option<()>> {
        let mode = std::mem::replace(&mut *self.mode.lock().unwrap(), Mode::Regular);
        let mut defer_subscription = match mode {
            Mode::Deny => return Ok(None),
            Mode::Refuse => return Err(io::ErrorKind::OutOfMemory.into()),
            Mode::Spurious => return Ok(Some(())),
            Mode::Late => true,
            Mode::Regular => false,
        };
        let _subscription = Subscription(&self.task);
        poll_fn(|cx| {
            if defer_subscription {
                defer_subscription = false;
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            // Install the current task before checking the durable flag.
            // Do not call waker code under the scheduler lock.
            let current = cx.waker().clone();
            let previous = self.task.lock().unwrap().replace(current);
            drop(previous);
            if signal.notified()
                || at.is_some_and(|end| self.timer.now.load(SeqCst) >= end)
                || self.revoked.load(SeqCst)
                || self.disabled.load(SeqCst)
            {
                Poll::Ready(Ok(Some(())))
            } else {
                Poll::Pending
            }
        })
        .await
    }
}

impl Host for Scheduler<'_> {
    type Error = io::Error;

    fn cancelled(&self) -> bool {
        self.cancelled.load(SeqCst)
    }
}

impl jillclimb::ClockHost<io::Error> for Scheduler<'_> {
    type Clock = Timer;

    fn clock(&self) -> &Self::Clock {
        &self.timer
    }
}

struct Timer {
    now: AtomicI64,
    reads: AtomicUsize,
    pause_clock: AtomicBool,
}

impl jillclimb::Clock for Timer {
    type Error = io::Error;

    async fn utc_millis(&self) -> io::Result<Option<i64>> {
        self.reads.fetch_add(1, SeqCst);
        poll_fn(|cx| {
            if self.pause_clock.swap(false, SeqCst) {
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(Ok(Some(self.now.load(SeqCst))))
            }
        })
        .await
    }
}

impl ExtensionHost for Scheduler<'_> {}
jillclimb_host::implement_storage!(Scheduler<'_> => storage; clock);

#[derive(Clone, Copy, Debug)]
enum Mode {
    Regular,
    Late,
    Spurious,
    Deny,
    Refuse,
}

struct Subscription<'a>(&'a Mutex<Option<Waker>>);

impl Drop for Subscription<'_> {
    fn drop(&mut self) {
        let retired = self.0.lock().unwrap().take();
        drop(retired);
    }
}

enum Abort {
    Drop,
    Cancel,
    Revoke,
    Disable,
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

fn eval(realm: &Realm<'_, Scheduler<'_>>, source: &str) -> Value {
    run(pin!(realm.execute(&script(source)))).unwrap()
}

fn setup<'a>(
    host: &'a Scheduler<'a>,
    policy: &Policy,
    queue: &'a WaitQueue<'a>,
    bind: bool,
) -> Realm<'a, Scheduler<'a>> {
    let mut realm = Realm::new(host, policy);
    let script = script(include_str!("suspend_cases/setup.js"));
    let Some(id) = run(pin!(realm.execute_object(&script))).unwrap() else {
        panic!("expected buffer");
    };
    if bind {
        jillclimb_host::run(realm.bind_shared(id, SharedId::new(0))).unwrap();
        realm.join_wait_queue(queue).unwrap();
    }
    realm
}

/// Notify can precede subscription or race a spurious wake. The same
/// suspended execution can resume on another thread and remains exclusive.
#[test]
fn subscriptions_are_durable_and_movable() {
    let wait = script(include_str!(
        "suspend_cases/subscriptions_are_durable_and_movable.js"
    ));
    let notify = script(include_str!(
        "suspend_cases/subscriptions_are_durable_and_movable_2.js"
    ));
    for policy in [Policy::default(), Policy::permissive()] {
        let mut slots = [WaitSlot::default()];
        let queue = WaitQueue::new(&mut slots);
        let mut words = [AtomicU64::new(0)];
        let memory = SharedMemory::new(&BLOCKS, &mut words, 8, None)
            .unwrap()
            .with_waiters(&queue)
            .unwrap();
        let host = Scheduler::new(&memory);
        let owner = setup(&host, &policy, &queue, true);
        let peer = setup(&host, &policy, &queue, true);
        for mode in [Mode::Regular, Mode::Late, Mode::Spurious] {
            *host.mode.lock().unwrap() = mode;
            let count = Arc::new(Wakes::default());
            let waker = Waker::from(Arc::clone(&count));
            let mut task = pin!(owner.execute(&wait));
            assert!(
                task.as_mut()
                    .poll(&mut Context::from_waker(&waker))
                    .is_pending()
            );
            assert!(matches!(
                run(pin!(owner.run_next_job())),
                Err(ExecutionError::Busy)
            ));
            assert!(matches!(
                owner.snapshot(&mut Output::new(Encoding::Varint)),
                Err(SnapshotError::Busy)
            ));
            assert_eq!(
                run(pin!(peer.execute(&notify))).unwrap(),
                Value::Number(1.0)
            );
            assert_eq!(count.0.load(SeqCst), 1);
            thread::scope(|scope| {
                let poll = scope
                    .spawn(move || task.as_mut().poll(&mut Context::from_waker(&waker)))
                    .join()
                    .unwrap();
                assert!(
                    matches!(poll, Poll::Ready(Ok(Value::Boolean(true)))),
                    "{mode:?}: {poll:?}"
                );
            });
            assert_eq!(
                run(pin!(peer.execute(&notify))).unwrap(),
                Value::Number(0.0)
            );
            assert!(host.task.lock().unwrap().is_none());
        }
        assert_eq!(host.timer.reads.load(SeqCst), 0);
    }
}

/// Zero and mismatched waits need no clock. Positive finite timeouts
/// cannot resolve early, even when the scheduler wakes spuriously.
#[test]
fn matching_and_timeouts() {
    let quick = script(include_str!("suspend_cases/matching_and_timeouts.js"));
    let delayed = script(include_str!("suspend_cases/matching_and_timeouts_2.js"));
    for policy in [Policy::default(), Policy::permissive()] {
        let mut slots = [WaitSlot::default()];
        let queue = WaitQueue::new(&mut slots);
        let mut words = [AtomicU64::new(0)];
        let memory = SharedMemory::new(&BLOCKS, &mut words, 8, None)
            .unwrap()
            .with_waiters(&queue)
            .unwrap();
        for bind in [false, true] {
            let host = Scheduler::new(&memory);
            let owner = setup(&host, &policy, &queue, bind);
            assert_eq!(
                run(pin!(owner.execute(&quick))).unwrap(),
                Value::Boolean(true)
            );
            assert_eq!(host.timer.reads.load(SeqCst), 0);
            *host.mode.lock().unwrap() = Mode::Spurious;
            let mut task = pin!(owner.execute(&delayed));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(task.as_mut().poll(&mut cx).is_pending());
            host.timer.now.store(21, SeqCst);
            assert!(task.as_mut().poll(&mut cx).is_pending());
            host.timer.now.store(22, SeqCst);
            host.signal();
            assert!(matches!(
                task.as_mut().poll(&mut cx),
                Poll::Ready(Ok(Value::Boolean(true)))
            ));
            assert_eq!(host.timer.reads.load(SeqCst), 3);
            assert!(host.task.lock().unwrap().is_none());
        }
    }
}

/// Refusing a synchronous wait must preserve the existing sleeper and
/// let the same peer notify it and reuse the slot.
#[test]
fn full_queue_preserves_sleeper() {
    let mut slots = [WaitSlot::default()];
    let queue = WaitQueue::new(&mut slots);
    let mut words = [AtomicU64::new(0)];
    let memory = SharedMemory::new(&BLOCKS, &mut words, 8, None)
        .unwrap()
        .with_waiters(&queue)
        .unwrap();
    let host = Scheduler::new(&memory);
    let policy = Policy::default();
    let owner = setup(&host, &policy, &queue, true);
    let peer = setup(&host, &policy, &queue, true);
    let wait = script(include_str!(
        "suspend_cases/subscriptions_are_durable_and_movable.js"
    ));
    let mut task = pin!(owner.execute(&wait));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(task.as_mut().poll(&mut cx).is_pending());
    assert_eq!(
        eval(&peer, include_str!("suspend_cases/full_queue.js")),
        Value::Boolean(true)
    );
    assert_eq!(
        eval(
            &peer,
            include_str!("suspend_cases/subscriptions_are_durable_and_movable_2.js")
        ),
        Value::Number(1.0)
    );
    assert!(matches!(
        task.as_mut().poll(&mut cx),
        Poll::Ready(Ok(Value::Boolean(true)))
    ));
    assert_eq!(
        eval(
            &peer,
            include_str!("suspend_cases/matching_and_timeouts.js")
        ),
        Value::Boolean(true)
    );
}

/// Even an uncaught refusal on a zero-slot queue leaves no pending timer
/// and the same realm can use its sole job credit again.
#[test]
fn zero_wait_slots_are_recoverable() {
    let queue = WaitQueue::new(&mut []);
    let mut words = [AtomicU64::new(0)];
    let memory = SharedMemory::new(&BLOCKS, &mut words, 8, None)
        .unwrap()
        .with_waiters(&queue)
        .unwrap();
    let host = Scheduler::new(&memory);
    let mut policy = Policy::default();
    policy.set(Resource::Jobs, Limit::Finite(1));
    let realm = setup(&host, &policy, &queue, true);
    let wait = script(include_str!(
        "suspend_cases/timeout_and_remote_notify_have_one_winner.js"
    ));
    for _ in 0..2 {
        let result = run(pin!(realm.execute(&wait)));
        assert!(
            matches!(result, Err(ExecutionError::Exception(value)) if value.object().is_some()),
            "{result:?}"
        );
        assert_eq!(run(pin!(realm.poll_timeout())).unwrap(), Timeout::Idle);
    }
}

/// Drop, cancellation, lost grants and scheduler refusal stay outside
/// guest handlers. A selected waiter releases its slot on interruption.
/// Dropping its realm after reuse must leave the new registration intact.
#[test]
fn interrupted_suspension() {
    let wait = script(include_str!("suspend_cases/interrupted_suspension.js"));
    let notify = script(include_str!(
        "suspend_cases/subscriptions_are_durable_and_movable_2.js"
    ));
    for policy in [Policy::default(), Policy::permissive()] {
        let mut slots = [WaitSlot::default()];
        let queue = WaitQueue::new(&mut slots);
        let mut words = [AtomicU64::new(0)];
        let memory = SharedMemory::new(&BLOCKS, &mut words, 8, None)
            .unwrap()
            .with_waiters(&queue)
            .unwrap();
        let observer = Scheduler::new(&memory);
        let peer = setup(&observer, &policy, &queue, true);
        for (abort, notified) in [
            (Abort::Drop, false),
            (Abort::Cancel, false),
            (Abort::Revoke, false),
            (Abort::Disable, false),
            (Abort::Drop, true),
            (Abort::Cancel, true),
        ] {
            let host = Scheduler::new(&memory);
            let owner = setup(&host, &policy, &queue, true);
            {
                let mut task = pin!(owner.execute(&wait));
                let mut cx = Context::from_waker(Waker::noop());
                assert!(task.as_mut().poll(&mut cx).is_pending());
                assert!(host.task.lock().unwrap().is_some());
                if notified {
                    assert_eq!(
                        run(pin!(peer.execute(&notify))).unwrap(),
                        Value::Number(1.0)
                    );
                    assert_eq!(
                        run(pin!(peer.execute(&notify))).unwrap(),
                        Value::Number(0.0)
                    );
                }
                match abort {
                    Abort::Drop => {}
                    Abort::Cancel => {
                        host.cancelled.store(true, SeqCst);
                        host.signal();
                        assert!(matches!(
                            task.as_mut().poll(&mut cx),
                            Poll::Ready(Err(ExecutionError::Fault(Fault::Cancelled)))
                        ));
                    }
                    Abort::Revoke => {
                        host.revoked.store(true, SeqCst);
                        host.signal();
                        assert!(matches!(
                            task.as_mut().poll(&mut cx),
                            Poll::Ready(Err(ExecutionError::Fault(Fault::MissingCapability(
                                Capability::SharedMemory
                            ))))
                        ));
                    }
                    Abort::Disable => {
                        host.disabled.store(true, SeqCst);
                        host.signal();
                        assert!(matches!(
                            task.as_mut().poll(&mut cx),
                            Poll::Ready(Err(ExecutionError::Fault(Fault::MissingCapability(
                                Capability::AtomicWait
                            ))))
                        ));
                    }
                }
            }
            assert!(host.task.lock().unwrap().is_none());
            assert_eq!(
                run(pin!(peer.execute(&notify))).unwrap(),
                Value::Number(0.0)
            );
            if notified {
                assert_eq!(
                    eval(
                        &peer,
                        include_str!("suspend_cases/interrupted_suspension_2.js")
                    ),
                    Value::Boolean(true)
                );
                drop(owner);
                assert_eq!(
                    run(pin!(peer.execute(&notify))).unwrap(),
                    Value::Number(1.0)
                );
            }
        }
        for mode in [Mode::Deny, Mode::Refuse] {
            let host = Scheduler::new(&memory);
            let owner = setup(&host, &policy, &queue, true);
            *host.mode.lock().unwrap() = mode;
            match run(pin!(owner.execute(&wait))).unwrap_err() {
                ExecutionError::Fault(Fault::MissingCapability(Capability::AtomicWait)) => {
                    assert!(matches!(mode, Mode::Deny))
                }
                ExecutionError::Fault(Fault::Host(e)) => {
                    assert!(matches!(mode, Mode::Refuse));
                    assert_eq!(e.kind(), io::ErrorKind::OutOfMemory);
                }
                e => panic!("wrong interruption: {e:?}"),
            }
            assert_eq!(
                run(pin!(peer.execute(&notify))).unwrap(),
                Value::Number(0.0)
            );
        }
    }
}

/// A peer can change bytes while the waiter requests a deadline. Neither
/// kind of wait may publish the stale comparison or leak the staged job.
#[test]
fn compare_after_clock_suspension() {
    let asynchronous = script(include_str!(
        "suspend_cases/compare_after_clock_suspension.js"
    ));
    let synchronous = script(include_str!(
        "suspend_cases/compare_after_clock_suspension_2.js"
    ));
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Jobs, Limit::Finite(1));
        let mut slots = [WaitSlot::default()];
        let queue = WaitQueue::new(&mut slots);
        let mut words = [AtomicU64::new(0)];
        let memory = SharedMemory::new(&BLOCKS, &mut words, 8, None)
            .unwrap()
            .with_waiters(&queue)
            .unwrap();
        let host = Scheduler::new(&memory);
        let owner = setup(&host, &policy, &queue, true);
        let peer = setup(&host, &policy, &queue, true);
        for wait in [&asynchronous, &synchronous] {
            host.timer.pause_clock.store(true, SeqCst);
            let mut task = pin!(owner.execute(wait));
            assert!(
                task.as_mut()
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
            assert_eq!(
                eval(
                    &peer,
                    include_str!("suspend_cases/compare_after_clock_suspension_3.js")
                ),
                Value::Number(0.0)
            );
            assert_eq!(run(task).unwrap(), Value::Boolean(true));
            assert_eq!(
                eval(
                    &peer,
                    include_str!("suspend_cases/compare_after_clock_suspension_4.js")
                ),
                Value::Number(0.0)
            );
            assert_eq!(
                eval(
                    &owner,
                    include_str!("suspend_cases/interrupted_suspension_2.js")
                ),
                Value::Boolean(true)
            );
            assert_eq!(
                eval(
                    &peer,
                    include_str!("suspend_cases/subscriptions_are_durable_and_movable_2.js")
                ),
                Value::Number(1.0)
            );
            assert!(run(pin!(owner.run_next_job())).unwrap());
            assert!(!run(pin!(owner.run_next_job())).unwrap());
        }
    }
}

/// A due timer can lose to notify while the clock is suspended. Only
/// the winner may resolve the promise, exactly once, on the owner.
#[test]
fn timeout_and_remote_notify_have_one_winner() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Jobs, Limit::Finite(1));
        let mut slots = [WaitSlot::default()];
        let queue = WaitQueue::new(&mut slots);
        let mut words = [AtomicU64::new(0)];
        let memory = SharedMemory::new(&BLOCKS, &mut words, 8, None)
            .unwrap()
            .with_waiters(&queue)
            .unwrap();
        let host = Scheduler::new(&memory);
        let owner = setup(&host, &policy, &queue, true);
        let peer = setup(&host, &policy, &queue, true);
        for notify_first in [false, true] {
            eval(
                &owner,
                include_str!("suspend_cases/timeout_and_remote_notify_have_one_winner.js"),
            );
            host.timer.now.fetch_add(1, SeqCst);
            host.timer.pause_clock.store(true, SeqCst);
            let mut timer = pin!(owner.poll_timeout());
            assert!(
                timer
                    .as_mut()
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
            let expected = if notify_first {
                assert_eq!(
                    eval(
                        &peer,
                        include_str!(
                            "suspend_cases/timeout_and_remote_notify_have_one_winner_2.js"
                        )
                    ),
                    Value::Number(1.0)
                );
                assert_eq!(run(timer).unwrap(), Timeout::Idle);
                assert!(run(pin!(owner.run_next_job())).unwrap());
                include_str!("suspend_cases/timeout_and_remote_notify_have_one_winner_3.js")
            } else {
                assert_eq!(run(timer).unwrap(), Timeout::Fired);
                assert_eq!(
                    eval(
                        &peer,
                        include_str!(
                            "suspend_cases/timeout_and_remote_notify_have_one_winner_2.js"
                        )
                    ),
                    Value::Number(0.0)
                );
                include_str!("suspend_cases/timeout_and_remote_notify_have_one_winner_4.js")
            };
            assert_eq!(
                eval(
                    &owner,
                    include_str!("suspend_cases/timeout_and_remote_notify_have_one_winner_5.js")
                ),
                Value::Boolean(true)
            );
            assert!(run(pin!(owner.run_next_job())).unwrap());
            assert!(!run(pin!(owner.run_next_job())).unwrap());
            assert_eq!(eval(&owner, expected), Value::Boolean(true));
        }
    }
}

/// Notification commits before the host receives its scheduler hint.
/// Cancellation there cannot retract another agent's selected signal.
#[test]
fn cancellation_after_notify_preserves_remote_selection() {
    let notify = script(include_str!(
        "suspend_cases/cancellation_after_notify_preserves_remote_selection.js"
    ));
    for policy in [Policy::default(), Policy::permissive()] {
        let mut slots: [WaitSlot; 2] = Default::default();
        let queue = WaitQueue::new(&mut slots);
        let mut words = [AtomicU64::new(0)];
        let memory = SharedMemory::new(&BLOCKS, &mut words, 8, None)
            .unwrap()
            .with_waiters(&queue)
            .unwrap();
        let waiting = Scheduler::new(&memory);
        let issuing = Scheduler::new(&memory);
        let owner = setup(&waiting, &policy, &queue, true);
        let peer = setup(&issuing, &policy, &queue, true);
        eval(
            &owner,
            include_str!("suspend_cases/cancellation_after_notify_preserves_remote_selection_2.js"),
        );
        assert_eq!(
            eval(
                &peer,
                include_str!(
                    "suspend_cases/cancellation_after_notify_preserves_remote_selection_3.js"
                )
            ),
            Value::Boolean(true)
        );
        issuing.cancel_on_wake.store(true, SeqCst);
        assert!(matches!(
            run(pin!(peer.execute(&notify))),
            Err(ExecutionError::Fault(Fault::Cancelled))
        ));
        assert_eq!(
            eval(
                &owner,
                include_str!("suspend_cases/subscriptions_are_durable_and_movable_2.js")
            ),
            Value::Number(0.0)
        );
        assert!(run(pin!(owner.run_next_job())).unwrap());
        assert!(run(pin!(owner.run_next_job())).unwrap());
        assert!(!run(pin!(owner.run_next_job())).unwrap());
        assert_eq!(
            eval(
                &owner,
                include_str!("suspend_cases/timeout_and_remote_notify_have_one_winner_3.js")
            ),
            Value::Boolean(true)
        );
        // Reuse both slots without dropping the notifying realm.
        assert_eq!(
            eval(
                &owner,
                include_str!(
                    "suspend_cases/cancellation_after_notify_preserves_remote_selection_4.js"
                )
            ),
            Value::Number(2.0)
        );
    }
}

/// A parked waiter delays collection. Either delivery must collect before
/// publishing the turn, relocate owned roots, and enqueue the reaction once.
#[test]
fn collection_after_delivery() {
    let policy = Policy::permissive();
    let pressure = script(include_str!("suspend_cases/collection_after_delivery.js"));
    for remote in [false, true] {
        let mut slots = [WaitSlot::default()];
        let queue = WaitQueue::new(&mut slots);
        let mut words = [AtomicU64::new(0)];
        let memory = SharedMemory::new(&BLOCKS, &mut words, 8, None)
            .unwrap()
            .with_waiters(&queue)
            .unwrap();
        let host = Scheduler::new(&memory);
        let owner = setup(&host, &policy, &queue, true);
        let peer = setup(&host, &policy, &queue, true);
        eval(
            &owner,
            include_str!("suspend_cases/timeout_and_remote_notify_have_one_winner.js"),
        );
        let old = run(pin!(owner.execute_object(&pressure))).unwrap().unwrap();
        let owned = owner.retain_object(old).unwrap();
        let expected = if remote {
            assert_eq!(
                eval(
                    &peer,
                    include_str!("suspend_cases/timeout_and_remote_notify_have_one_winner_2.js")
                ),
                Value::Number(1.0)
            );
            assert!(run(pin!(owner.run_next_job())).unwrap());
            include_str!("suspend_cases/timeout_and_remote_notify_have_one_winner_3.js")
        } else {
            host.timer.now.fetch_add(1, SeqCst);
            assert_eq!(run(pin!(owner.poll_timeout())).unwrap(), Timeout::Fired);
            include_str!("suspend_cases/timeout_and_remote_notify_have_one_winner_4.js")
        };
        assert!(matches!(
            owner.retain_object(old),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
        let current = owner.object_handle(&owned).unwrap();
        assert_ne!(old.id(), current.id());
        assert!(run(pin!(owner.run_next_job())).unwrap());
        assert!(!run(pin!(owner.run_next_job())).unwrap());
        assert_eq!(eval(&owner, expected), Value::Boolean(true));
    }
}
