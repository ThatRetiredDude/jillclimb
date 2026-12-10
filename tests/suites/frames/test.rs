//! Guest stack storage and suspension invariants.

#![forbid(unsafe_code)]
#![cfg(test)]

use std::future::Future;
use std::io;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::thread;

use jillclimb_frames::{Arguments, Frame, FrameHost, RegisterAccess, RegisterHost, StackHost};
use jillclimb_policy::{Budget, Cancellation, Fault, Limit, Policy, Resource, Stop};
use jillclimb_registers::WindowLayout;
use jillclimb_value::Value;

const NONE: Arguments<'static> = Arguments::Values(&[]);

type Stack<'a> = jillclimb_frames::Stack<'a, TestHost, usize>;

#[derive(Default)]
struct TestHost {
    inject: Mutex<Option<(Request, Failure)>>,
    cancelled: Arc<AtomicBool>,
    cancel_on_drop: Arc<AtomicBool>,
    substitute: Arc<Mutex<Option<Substitute>>>,
    requests: AtomicUsize,
    live: Arc<AtomicUsize>,
}

impl TestHost {
    async fn request<T>(&self, kind: Request, slots: usize, initial: T) -> io::Result<Buffer<T>>
    where
        T: Copy,
    {
        self.requests.fetch_add(1, Relaxed);
        let failure = self
            .inject
            .lock()
            .unwrap()
            .filter(|(wanted, _)| *wanted == kind)
            .map(|(_, failure)| failure);
        let len = match failure {
            Some(Failure::Refuse) => return Err(io::ErrorKind::OutOfMemory.into()),
            Some(Failure::Short) => slots.checked_sub(1).ok_or(io::ErrorKind::InvalidInput)?,
            Some(Failure::Long) => slots.checked_add(1).ok_or(io::ErrorKind::OutOfMemory)?,
            Some(Failure::Pending) | None => slots,
        };
        let buffer = self.reserve(len, initial)?;
        if matches!(failure, Some(Failure::Pending)) {
            std::future::pending::<()>().await;
        }
        Ok(buffer)
    }

    fn reserve<T>(&self, len: usize, initial: T) -> io::Result<Buffer<T>>
    where
        T: Copy,
    {
        // Keep the substitute in the same allocation, outside the normal view.
        let extent = len.checked_add(1).ok_or(io::ErrorKind::OutOfMemory)?;
        let mut data = Vec::new();
        data.try_reserve_exact(extent)
            .map_err(|_| io::ErrorKind::OutOfMemory)?;
        data.resize(extent, initial);
        self.live.fetch_add(1, Relaxed);
        Ok(Buffer {
            data,
            live: Arc::clone(&self.live),
            cancelled: Arc::clone(&self.cancelled),
            cancel_on_drop: Arc::clone(&self.cancel_on_drop),
            substitute: Arc::clone(&self.substitute),
        })
    }
}

impl Cancellation for TestHost {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl FrameHost<usize> for TestHost {
    type Frames = Buffer<Frame<usize>>;
    type Error = io::Error;

    async fn frames(&self, slots: usize) -> io::Result<Self::Frames> {
        self.request(Request::Frames, slots, Frame::default()).await
    }
}
impl RegisterAccess for TestHost {
    type StackError = io::Error;
    type Values = Self;
    fn register_provider(&self) -> &Self::Values {
        self
    }
}

impl StackHost<usize> for TestHost {
    type Callers = Self;
    fn frame_provider(&self) -> &Self::Callers {
        self
    }
}
impl RegisterHost for TestHost {
    type Registers = Buffer<Value>;
    type Error = io::Error;

    async fn registers(&self, slots: usize) -> io::Result<Self::Registers> {
        self.request(Request::Registers, slots, Value::Null).await
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Request {
    Frames,
    Registers,
}

#[derive(Clone, Copy)]
enum Failure {
    Refuse,
    Short,
    Long,
    Pending,
}

#[derive(Clone, Copy)]
enum Substitute {
    Blank,
    Overlong,
}

struct Buffer<T> {
    data: Vec<T>,
    live: Arc<AtomicUsize>,
    cancelled: Arc<AtomicBool>,
    cancel_on_drop: Arc<AtomicBool>,
    substitute: Arc<Mutex<Option<Substitute>>>,
}

impl<T> AsRef<[T]> for Buffer<T> {
    fn as_ref(&self) -> &[T] {
        self.data.split_last().unwrap().1
    }
}

impl<T> AsMut<[T]> for Buffer<T> {
    fn as_mut(&mut self) -> &mut [T] {
        let substitute = *self.substitute.lock().unwrap();
        match substitute {
            Some(Substitute::Blank) => std::slice::from_mut(self.data.last_mut().unwrap()),
            Some(Substitute::Overlong) => &mut self.data,
            None => self.data.split_last_mut().unwrap().1,
        }
    }
}

impl<T> Drop for Buffer<T> {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Relaxed);
        if self.cancel_on_drop.swap(false, Relaxed) {
            self.cancelled.store(true, Relaxed);
        }
    }
}

fn ready<F>(future: F) -> F::Output
where
    F: Future,
{
    let Poll::Ready(value) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("unexpected suspension");
    };
    value
}

fn prepare_reused_window(host: &TestHost, stack: &mut Stack<'_>) {
    ready(stack.push(host, 1, 1, NONE)).unwrap();
    stack.top().unwrap().registers[0] = Value::Null;
    ready(stack.push(host, 2, 6, NONE)).unwrap();
    stack.top().unwrap().registers.fill(Value::Boolean(true));
    stack.pop().unwrap();
    ready(stack.push(host, 3, 0, Arguments::Registers { first: 0, count: 1 })).unwrap();
    ready(stack.prepare(host, 1)).unwrap();
    stack.top().unwrap().registers[0] = Value::Number(-0.0);
}

fn clean(host: &TestHost, budget: &Budget) {
    assert_eq!(host.live.load(Relaxed), 0);
    for resource in [Resource::Frames, Resource::MemoryBytes] {
        assert_eq!(budget.used(resource), 0);
    }
}

/// Suspended argument lists survive growth. A returned frame's cursor and
/// registers are restored and reused register slots start as undefined.
#[test]
fn call_windows() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut stack = Stack::new(&mut budget);
    ready(stack.push(&host, 10, 3, NONE)).unwrap();
    let top = stack.top().unwrap();
    assert_eq!(top.registers, [Value::Undefined; 3]);
    *top.context = 11;
    top.registers[1] = Value::Number(7.0);
    let args = Arguments::Registers { first: 1, count: 2 };
    ready(stack.push(&host, 20, 1, args)).unwrap();
    stack.top().unwrap().registers[0] = Value::Boolean(true);
    let inline = [Value::Boolean(false)];
    ready(stack.push(&host, 30, 4, Arguments::Values(&inline))).unwrap();
    assert_eq!(stack.top().unwrap().arguments, inline);
    assert_eq!(stack.pop().unwrap(), 30);
    let top = stack.top().unwrap();
    assert_eq!(top.arguments, [Value::Number(7.0), Value::Undefined]);
    assert_eq!(top.registers, [Value::Boolean(true)]);
    assert_eq!(stack.pop().unwrap(), 20);
    assert_eq!(stack.top().unwrap().registers[1], Value::Number(7.0));
    ready(stack.push(&host, 21, 1, args)).unwrap();
    assert_eq!(stack.top().unwrap().registers, [Value::Undefined]);
    assert_eq!(stack.pop().unwrap(), 21);
    assert_eq!(stack.pop().unwrap(), 11);
    assert!(stack.is_empty());
    assert!(matches!(stack.pop(), Err(Fault::InvalidState)));
    drop(stack);
    clean(&host, &budget);
}

/// Rejected and dropped growth requests at either storage boundary refund
/// both buffers. A retry sees the intact parent and cannot reclaim work.
#[test]
fn retry_after_failed_growth() {
    for policy in [Policy::default(), Policy::permissive()] {
        for kind in [Request::Frames, Request::Registers] {
            for failure in [
                Failure::Short,
                Failure::Long,
                Failure::Refuse,
                Failure::Pending,
            ] {
                let host = TestHost::default();
                let mut budget = Budget::new(&policy);
                let mut stack = Stack::new(&mut budget);
                ready(stack.push(&host, 1, 1, NONE)).unwrap();
                stack.top().unwrap().registers[0] = Value::Boolean(true);
                *host.inject.lock().unwrap() = Some((kind, failure));
                {
                    let mut push = pin!(stack.push(&host, 2, 1, NONE));
                    let result = push.as_mut().poll(&mut Context::from_waker(Waker::noop()));
                    match failure {
                        Failure::Short | Failure::Long => {
                            assert!(matches!(result, Poll::Ready(Err(Fault::Capacity))))
                        }
                        Failure::Refuse => assert!(
                            matches!(result, Poll::Ready(Err(Fault::Host(e))) if e.kind() == io::ErrorKind::OutOfMemory)
                        ),
                        Failure::Pending => assert!(result.is_pending()),
                    }
                }
                assert_eq!(host.live.load(Relaxed), 1);
                let top = stack.top().unwrap();
                assert_eq!(top.budget.used(Resource::Frames), 1);
                assert_eq!(top.budget.used(Resource::MemoryBytes), size_of::<Value>());
                assert!(top.budget.used(Resource::Fuel) >= 2);
                assert_eq!(top.registers, [Value::Boolean(true)]);
                *host.inject.lock().unwrap() = None;
                ready(stack.push(&host, 2, 1, NONE)).unwrap();
                assert_eq!(stack.pop().unwrap(), 2);
                assert_eq!(stack.pop().unwrap(), 1);
                drop(stack);
                clean(&host, &budget);
            }
        }
    }
}

/// Cancellation during either host request latches with both presets.
/// Dropping the stopped stack releases all live storage and frame charges.
#[test]
fn cancellation_at_suspension() {
    for policy in [Policy::default(), Policy::permissive()] {
        for kind in [Request::Frames, Request::Registers] {
            let host = TestHost::default();
            let mut budget = Budget::new(&policy);
            let mut stack = Stack::new(&mut budget);
            ready(stack.push(&host, 1, 1, NONE)).unwrap();
            *host.inject.lock().unwrap() = Some((kind, Failure::Pending));
            {
                let mut push = pin!(stack.push(&host, 2, 1, NONE));
                let mut cx = Context::from_waker(Waker::noop());
                assert!(push.as_mut().poll(&mut cx).is_pending());
                host.cancelled.store(true, Relaxed);
                assert!(matches!(
                    push.as_mut().poll(&mut cx),
                    Poll::Ready(Err(Fault::Cancelled))
                ));
            }
            assert_eq!(stack.budget().used(Resource::Frames), 1);
            drop(stack);
            clean(&host, &budget);
            host.cancelled.store(false, Relaxed);
            assert!(matches!(budget.poll(&host), Err(Stop::Cancelled)));
        }
    }
}

/// Both the original and replacement buffers count against the peak.
/// Re-enabling one quota can stop a call before any guest frame changes.
#[test]
fn quota_boundaries() {
    let peak = size_of::<Frame<usize>>() + 3 * size_of::<Value>();
    for (kind, required) in [
        (Resource::Fuel, 3),
        (Resource::Frames, 2),
        (Resource::MemoryBytes, peak),
    ] {
        for limit in [0, required - 1, required] {
            let host = TestHost::default();
            let mut policy = Policy::permissive();
            policy.set(kind, Limit::Finite(limit));
            let mut budget = Budget::new(&policy);
            let mut stack = Stack::new(&mut budget);
            let result = ready(stack.push(&host, 1, 1, NONE))
                .and_then(|()| ready(stack.push(&host, 2, 1, NONE)));
            if limit < required {
                assert!(matches!(result, Err(Fault::Exhausted(r)) if r == kind));
                if limit == 0 {
                    assert_eq!(host.requests.load(Relaxed), 0);
                }
            } else {
                result.unwrap();
                assert_eq!(
                    stack.budget().used(Resource::MemoryBytes),
                    peak - size_of::<Value>()
                );
            }
            drop(stack);
            clean(&host, &budget);
        }
    }
}

/// Argument ranges cannot reach neighboring frames or wrap the machine word.
/// Empty frames need no register buffer and have empty argument views.
#[test]
fn invalid_ranges() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut stack = Stack::new(&mut budget);
    ready(stack.push(&host, 1, 0, NONE)).unwrap();
    assert!(stack.top().unwrap().arguments.is_empty());
    let outside = Arguments::Registers { first: 0, count: 1 };
    assert!(matches!(
        ready(stack.push(&host, 2, 0, outside)),
        Err(Fault::InvalidState)
    ));
    let overflow = Arguments::Registers {
        first: usize::MAX,
        count: 1,
    };
    assert!(matches!(
        ready(stack.push(&host, 2, 0, overflow)),
        Err(Fault::Overflow)
    ));
    assert_eq!(host.requests.load(Relaxed), 0);
    drop(stack);
    clean(&host, &budget);
}

/// One substituted slot still fits the live window but violates its charged
/// extent. An empty caller in a correctly sized slot also blocks a return.
/// An extra slot must be rejected even when all live values are intact.
#[test]
fn changed_live_views() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut stack = Stack::new(&mut budget);
        assert!(matches!(
            ready(stack.push(&host, 1, 2, Arguments::Forward { skip: 0 })),
            Err(Fault::InvalidState)
        ));
        assert_eq!(host.requests.load(Relaxed), 0);
        ready(stack.push(&host, 0, 2, NONE)).unwrap();
        assert_eq!(stack.pop().unwrap(), 0);
        ready(stack.push(&host, 1, 1, NONE)).unwrap();
        stack.top().unwrap().registers[0] = Value::Number(42.0);
        ready(stack.push(&host, 2, 0, Arguments::Registers { first: 0, count: 1 })).unwrap();
        let bytes = stack.budget().used(Resource::MemoryBytes);
        assert_eq!(bytes, 2 * size_of::<Value>() + size_of::<Frame<usize>>());
        for change in [Substitute::Blank, Substitute::Overlong] {
            *host.substitute.lock().unwrap() = Some(change);
            assert!(matches!(stack.top(), Err(Fault::Capacity)));
            match change {
                Substitute::Blank => assert!(matches!(stack.pop(), Err(Fault::InvalidState))),
                Substitute::Overlong => assert!(matches!(stack.pop(), Err(Fault::Capacity))),
            }
            assert_eq!(stack.budget().used(Resource::Frames), 2);
            assert_eq!(stack.budget().used(Resource::MemoryBytes), bytes);
        }
        *host.substitute.lock().unwrap() = None;
        assert_eq!(stack.top().unwrap().arguments, [Value::Number(42.0)]);
        assert_eq!(stack.pop().unwrap(), 2);
        assert_eq!(stack.top().unwrap().registers[0], Value::Number(42.0));
        assert_eq!(stack.pop().unwrap(), 1);
        drop(stack);
        clean(&host, &budget);
    }
}

/// Deep calls, returns and destruction require constant native stack space.
/// Exceeding the default frame limit works with the permissive policy.
#[test]
fn deep_stack() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let host = TestHost::default();
            let mut budget = Budget::new(&Policy::permissive());
            let mut stack = Stack::new(&mut budget);
            for i in 0..20_000 {
                ready(stack.push(&host, i, 1, NONE)).unwrap();
            }
            for i in (10_000..20_000).rev() {
                assert_eq!(stack.pop().unwrap(), i);
            }
            drop(stack);
            clean(&host, &budget);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Growing both buffers must fit if their exact simultaneous requirement
/// fits, even when the usual geometric capacities would exceed the quota.
#[test]
fn combined_peak() {
    let host = TestHost::default();
    let mut policy = Policy::default();
    let peak = 9 * size_of::<Value>() + 5 * size_of::<Frame<usize>>();
    policy.set(Resource::MemoryBytes, Limit::Finite(peak));
    let mut budget = Budget::new(&policy);
    let mut stack = Stack::new(&mut budget);
    for (cursor, count) in [1, 1, 2, 1].into_iter().enumerate() {
        ready(stack.push(&host, cursor, count, NONE)).unwrap();
    }
    assert_eq!(
        stack.budget().used(Resource::MemoryBytes),
        5 * size_of::<Value>() + 3 * size_of::<Frame<usize>>()
    );
    for cursor in (0..4).rev() {
        assert_eq!(stack.pop().unwrap(), cursor);
    }
    drop(stack);
    clean(&host, &budget);
}

/// Forwarding aliases an immutable suffix of suspended arguments through
/// repeated growth and may skip more arguments than were supplied.
#[test]
fn forwarding() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut stack = Stack::new(&mut budget);
    let input = [Value::Null, Value::Boolean(true), Value::Number(42.0)];
    ready(stack.push(&host, 1, 0, Arguments::Values(&input))).unwrap();
    for (cursor, skip) in [(2, 1), (3, 1), (4, usize::MAX)] {
        ready(stack.push(&host, cursor, 1, Arguments::Forward { skip })).unwrap();
    }
    for cursor in (1..=4).rev() {
        assert_eq!(stack.top().unwrap().arguments, &input[cursor - 1..]);
        assert_eq!(stack.pop().unwrap(), cursor);
    }
    drop(stack);
    clean(&host, &budget);
}

/// A parked frame keeps its charge even after the active stack is dropped.
/// Resuming transfers that charge at the exact limit and restores both windows.
#[test]
fn park_and_resume() {
    let host = TestHost::default();
    let mut policy = Policy::permissive();
    policy.set(Resource::Frames, Limit::Finite(1));
    let mut budget = Budget::new(&policy);
    let mut stack = Stack::new(&mut budget);
    let args = [Value::Boolean(true)];
    let values = [Value::Number(2.0), Value::Null];
    assert!(matches!(
        ready(
            stack.resume(&host, 7, args.len(), values.len(), |_, _, _| panic!(
                "missing charge"
            ))
        ),
        Err(Fault::InvalidState)
    ));
    ready(stack.push(&host, 7, 2, Arguments::Values(&args))).unwrap();
    stack.top().unwrap().registers.copy_from_slice(&values);
    let failed = ready(stack.park(async |_, _, _, _| Err(Fault::Capacity)));
    assert!(matches!(failed, Err(Fault::Capacity)));
    assert_eq!(*stack.top().unwrap().context, 7);
    let parked = ready(stack.park(async |_, context, a, r| {
        assert_eq!(context, 7);
        assert_eq!(a, args);
        assert_eq!(r, values);
        Ok(())
    }))
    .unwrap();
    assert!(stack.is_empty());
    drop(stack);
    assert_eq!(budget.used(Resource::Frames), 1);
    let mut stack = Stack::new(&mut budget);
    ready(stack.resume(
        &host,
        parked,
        args.len(),
        values.len(),
        |budget, slots, refund| {
            let (a, r) = slots.split_at_mut(args.len());
            a.copy_from_slice(&args);
            r.copy_from_slice(&values);
            budget.release(Resource::MemoryBytes, refund)
        },
    ))
    .unwrap();
    let view = stack.top().unwrap();
    assert_eq!(*view.context, 7);
    assert_eq!(view.arguments, args);
    assert_eq!(view.registers, values);
    assert_eq!(view.budget.used(Resource::Frames), 1);
    drop(stack);
    clean(&host, &budget);
}

/// Refusing a parked frame after both buffers grow leaves the caller,
/// frame charge and spent work intact. A retry fits the same peak.
#[test]
fn refused_transfer_at_peak() {
    let peak = 3 * size_of::<Value>() + size_of::<Frame<usize>>();
    for mut policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        policy.set(Resource::Frames, Limit::Finite(2));
        policy.set(Resource::MemoryBytes, Limit::Finite(peak));
        let mut budget = Budget::new(&policy);
        let mut stack = Stack::new(&mut budget);
        ready(stack.push(&host, 1, 1, NONE)).unwrap();
        stack.top().unwrap().registers[0] = Value::Number(42.0);
        let mut saved = Value::Undefined;
        let parked = ready(stack.park(async |_, _, _, registers| {
            saved = registers[0];
            Ok(())
        }))
        .unwrap();
        ready(stack.push(&host, 2, 1, NONE)).unwrap();
        stack.top().unwrap().registers[0] = Value::Boolean(true);
        let fuel = stack.budget().used(Resource::Fuel);
        let failed = ready(stack.resume(&host, parked, 0, 1, |budget, added, refund| {
            assert_eq!(budget.used(Resource::MemoryBytes), peak);
            assert_eq!(refund, size_of::<Value>());
            added[0] = Value::Null;
            Err(Fault::Host(io::ErrorKind::Interrupted.into()))
        }));
        assert!(matches!(failed, Err(Fault::Host(e)) if e.kind() == io::ErrorKind::Interrupted));
        let view = stack.top().unwrap();
        assert_eq!(*view.context, 2);
        assert_eq!(view.registers, [Value::Boolean(true)]);
        assert_eq!(view.budget.used(Resource::MemoryBytes), size_of::<Value>());
        assert_eq!(view.budget.used(Resource::Frames), 2);
        assert_eq!(view.budget.used(Resource::Fuel), fuel + 2);
        assert_eq!(host.live.load(Relaxed), 1);
        ready(stack.resume(&host, parked, 0, 1, |budget, added, refund| {
            assert_eq!(budget.used(Resource::MemoryBytes), peak);
            added[0] = saved;
            budget.release(Resource::MemoryBytes, refund)
        }))
        .unwrap();
        assert_eq!(stack.top().unwrap().registers, [Value::Number(42.0)]);
        assert_eq!(stack.pop().unwrap(), parked);
        assert_eq!(stack.top().unwrap().registers, [Value::Boolean(true)]);
        drop(stack);
        clean(&host, &budget);
    }
}

/// Native work windows preserve argument aliases and depth. A reused
/// window never exposes a previous invocation's values.
#[test]
fn prepare_native_registers() {
    let host = TestHost::default();
    let mut limits = Policy::default();
    limits.set(Resource::Frames, Limit::Finite(2));
    let mut budget = Budget::new(&limits);
    let mut stack = Stack::new(&mut budget);
    assert!(matches!(
        ready(stack.prepare(&host, 1)),
        Err(Fault::InvalidState)
    ));
    ready(stack.push(&host, 1, 1, NONE)).unwrap();
    stack.top().unwrap().registers[0] = Value::Null;
    for _ in 0..2 {
        ready(stack.push(&host, 2, 0, Arguments::Registers { first: 0, count: 1 })).unwrap();
        ready(stack.prepare(&host, 3)).unwrap();
        let top = stack.top().unwrap();
        assert_eq!(top.arguments, [Value::Null]);
        assert_eq!(top.registers, [Value::Undefined; 3]);
        assert_eq!(top.budget.used(Resource::Frames), 2);
        top.registers.fill(Value::Number(42.0));
        assert!(matches!(
            ready(stack.prepare(&host, 1)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(stack.pop().unwrap(), 2);
        assert_eq!(stack.top().unwrap().registers, [Value::Null]);
    }
    drop(stack);
    clean(&host, &budget);
}

/// A refused, malformed or dropped work request preserves the active
/// frame and its memory charge. Retry is safe under either policy.
#[test]
fn retry_native_work() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut stack = Stack::new(&mut budget);
        ready(stack.push(&host, 1, 0, Arguments::Values(&[Value::Boolean(true)]))).unwrap();
        for failure in [
            Failure::Refuse,
            Failure::Short,
            Failure::Long,
            Failure::Pending,
        ] {
            *host.inject.lock().unwrap() = Some((Request::Registers, failure));
            {
                let mut prepare = pin!(stack.prepare(&host, 5));
                let result = prepare
                    .as_mut()
                    .poll(&mut Context::from_waker(Waker::noop()));
                match failure {
                    Failure::Refuse => assert!(matches!(result, Poll::Ready(Err(Fault::Host(_))))),
                    Failure::Short | Failure::Long => {
                        assert!(matches!(result, Poll::Ready(Err(Fault::Capacity))))
                    }
                    Failure::Pending => assert!(result.is_pending()),
                }
            }
            let top = stack.top().unwrap();
            assert_eq!(*top.context, 1);
            assert!(top.registers.is_empty());
            assert_eq!(top.arguments, [Value::Boolean(true)]);
            assert_eq!(top.budget.used(Resource::MemoryBytes), size_of::<Value>());
            assert_eq!(top.budget.used(Resource::Frames), 1);
            assert_eq!(host.live.load(Relaxed), 1);
        }
        *host.inject.lock().unwrap() = None;
        ready(stack.prepare(&host, 5)).unwrap();
        assert_eq!(stack.top().unwrap().registers, [Value::Undefined; 5]);
        drop(stack);
        clean(&host, &budget);
    }
}

/// Growth charges both old and replacement storage. Exact capacity
/// wins over doubling at the boundary without charging another frame.
#[test]
fn native_work_peak_capacity() {
    for slots in [4, 5] {
        let host = TestHost::default();
        let mut policy = Policy::permissive();
        policy.set(
            Resource::MemoryBytes,
            Limit::Finite(slots * size_of::<Value>()),
        );
        let mut budget = Budget::new(&policy);
        let mut stack = Stack::new(&mut budget);
        ready(stack.push(&host, 1, 0, Arguments::Values(&[Value::Null; 2]))).unwrap();
        let result = ready(stack.prepare(&host, 1));
        if slots == 5 {
            result.unwrap();
            assert_eq!(
                stack.budget().used(Resource::MemoryBytes),
                3 * size_of::<Value>()
            );
        } else {
            assert!(matches!(
                result,
                Err(Fault::Exhausted(Resource::MemoryBytes))
            ));
            assert!(stack.top().unwrap().registers.is_empty());
        }
        drop(stack);
        clean(&host, &budget);
    }
}

/// Cancellation while acquiring work registers latches even without
/// quotas. No part of the requested register window becomes active.
#[test]
fn cancelled_native_work() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut stack = Stack::new(&mut budget);
    ready(stack.push(&host, 1, 0, NONE)).unwrap();
    *host.inject.lock().unwrap() = Some((Request::Registers, Failure::Pending));
    {
        let mut prepare = pin!(stack.prepare(&host, 4));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(prepare.as_mut().poll(&mut cx).is_pending());
        host.cancelled.store(true, Relaxed);
        assert!(matches!(
            prepare.as_mut().poll(&mut cx),
            Poll::Ready(Err(Fault::Cancelled))
        ));
    }
    host.cancelled.store(false, Relaxed);
    assert!(matches!(
        ready(stack.prepare(&host, 0)),
        Err(Fault::Cancelled)
    ));
    assert!(stack.top().unwrap().registers.is_empty());
    drop(stack);
    clean(&host, &budget);
}

/// Growth preserves the native prefix and the caller's argument alias
/// even across failed requests. Reused registers are initialized again.
#[test]
fn extend_native_registers() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut stack = Stack::new(&mut budget);
        assert!(matches!(
            ready(stack.grow(&host, 1)),
            Err(Fault::InvalidState)
        ));
        prepare_reused_window(&host, &mut stack);
        let requests = host.requests.load(Relaxed);
        ready(stack.grow(&host, 5)).unwrap();
        let top = stack.top().unwrap();
        assert_eq!(top.registers[1..], [Value::Undefined; 4]);
        top.registers[4] = Value::Boolean(false);
        let bytes = top.budget.used(Resource::MemoryBytes);
        for invalid in [0, 4, 5] {
            assert!(matches!(
                ready(stack.grow(&host, invalid)),
                Err(Fault::InvalidState)
            ));
        }
        assert!(matches!(
            ready(stack.grow(&host, usize::MAX)),
            Err(Fault::Overflow)
        ));
        assert_eq!(host.requests.load(Relaxed), requests);
        *host.inject.lock().unwrap() = Some((Request::Registers, Failure::Refuse));
        assert!(matches!(ready(stack.grow(&host, 12)), Err(Fault::Host(_))));
        assert_eq!(stack.top().unwrap().registers.len(), 5);
        assert_eq!(stack.budget().used(Resource::MemoryBytes), bytes);
        *host.inject.lock().unwrap() = None;
        ready(stack.grow(&host, 12)).unwrap();
        let top = stack.top().unwrap();
        assert!(top.registers[0].same_value(Value::Number(-0.0)));
        assert_eq!(top.registers[4], Value::Boolean(false));
        assert_eq!(top.registers[5..], [Value::Undefined; 7]);
        assert_eq!(top.arguments, [Value::Null]);
        assert_eq!(top.budget.used(Resource::Frames), 2);
        assert_eq!(stack.pop().unwrap(), 3);
        assert_eq!(stack.top().unwrap().registers, [Value::Null]);
        drop(stack);
        clean(&host, &budget);
    }
}

/// Budget the old and replacement together. Copying the active
/// prefix also costs fuel, even though its contents are unchanged.
#[test]
fn growth_boundaries() {
    for (resource, unit) in [
        (Resource::MemoryBytes, size_of::<Value>()),
        (Resource::Fuel, 1),
    ] {
        for slots in [4, 5] {
            let host = TestHost::default();
            let mut policy = Policy::permissive();
            policy.set(resource, Limit::Finite(slots * unit));
            let mut budget = Budget::new(&policy);
            let mut stack = Stack::new(&mut budget);
            ready(stack.push(&host, 1, 2, NONE)).unwrap();
            stack.top().unwrap().registers[1] = Value::Null;
            let result = ready(stack.grow(&host, 3));
            if slots == 5 {
                result.unwrap();
                assert_eq!(
                    stack.top().unwrap().registers,
                    [Value::Undefined, Value::Null, Value::Undefined]
                );
            } else {
                assert!(matches!(result, Err(Fault::Exhausted(r)) if r == resource));
                assert_eq!(
                    stack.top().unwrap().registers,
                    [Value::Undefined, Value::Null]
                );
            }
            drop(stack);
            clean(&host, &budget);
        }
    }
}

/// A transfer at the depth limit preserves borrowed arguments, including
/// after an overlapping move, without allocating another frame.
#[test]
fn replace_live_frame() {
    let host = TestHost::default();
    let mut policy = Policy::default();
    policy.set(Resource::Frames, Limit::Finite(2));
    let mut budget = Budget::new(&policy);
    let mut stack = Stack::new(&mut budget);
    assert!(matches!(
        ready(stack.replace(&host, 0, 0, NONE)),
        Err(Fault::InvalidState)
    ));
    ready(stack.push(&host, 1, 2, NONE)).unwrap();
    let parent = [Value::Boolean(true), Value::Null];
    stack.top().unwrap().registers.copy_from_slice(&parent);
    ready(stack.push(&host, 2, 6, Arguments::Registers { first: 0, count: 2 })).unwrap();
    let requests = host.requests.load(Relaxed);
    ready(stack.replace(&host, 3, 5, Arguments::Forward { skip: 1 })).unwrap();
    let top = stack.top().unwrap();
    assert_eq!(top.arguments, [Value::Null]);
    let inputs = [
        Value::Boolean(false),
        Value::Number(7.0),
        Value::Number(8.0),
    ];
    top.registers[..3].copy_from_slice(&inputs);
    ready(stack.replace(&host, 4, 3, Arguments::Registers { first: 0, count: 3 })).unwrap();
    let top = stack.top().unwrap();
    assert_eq!(top.arguments, inputs);
    assert_eq!(top.registers, [Value::Undefined; 3]);
    assert_eq!(top.budget.used(Resource::Frames), 2);
    assert_eq!(host.requests.load(Relaxed), requests);
    assert_eq!(stack.pop().unwrap(), 4);
    assert_eq!(stack.top().unwrap().registers, parent);
    ready(stack.replace(&host, 5, 0, Arguments::Values(&inputs))).unwrap();
    assert_eq!(stack.top().unwrap().arguments, inputs);
    assert_eq!(stack.pop().unwrap(), 5);
    drop(stack);
    clean(&host, &budget);
}

/// A tail can receive an external list, forward an overlapping suffix,
/// then forward nothing. Overflow before admission leaves the source intact.
#[test]
fn replace_argument_sources() {
    let host = TestHost::default();
    let mut policy = Policy::default();
    policy.set(Resource::Frames, Limit::Finite(1));
    policy.set(Resource::MemoryBytes, Limit::Finite(6 * size_of::<Value>()));
    let mut budget = Budget::new(&policy);
    let mut stack = Stack::new(&mut budget);
    ready(stack.push(&host, 1, 2, NONE)).unwrap();
    let input = [Value::Null, Value::Number(-0.0), Value::Number(f64::NAN)];
    ready(stack.replace(&host, 2, 1, Arguments::Values(&input))).unwrap();
    let fuel = stack.budget().used(Resource::Fuel);
    let requests = host.requests.load(Relaxed);
    let suffix = Arguments::Forward { skip: 1 };
    assert!(matches!(
        ready(stack.replace(&host, 3, usize::MAX, suffix)),
        Err(Fault::Overflow)
    ));
    assert_eq!(stack.budget().used(Resource::Fuel), fuel);
    assert_eq!(*stack.top().unwrap().context, 2);
    ready(stack.replace(&host, 3, 2, suffix)).unwrap();
    let view = stack.top().unwrap();
    let [Value::Number(zero), Value::Number(nan)] = view.arguments else {
        panic!("lost forwarded numbers")
    };
    assert_eq!(zero.to_bits(), (-0.0_f64).to_bits());
    assert!(nan.is_nan());
    assert_eq!(view.registers, [Value::Undefined; 2]);
    ready(stack.replace(&host, 4, 4, Arguments::Forward { skip: usize::MAX })).unwrap();
    let view = stack.top().unwrap();
    assert!(view.arguments.is_empty());
    assert_eq!(view.registers, [Value::Undefined; 4]);
    assert_eq!(host.requests.load(Relaxed), requests);
    assert_eq!(stack.pop().unwrap(), 4);
    drop(stack);
    clean(&host, &budget);
}

/// Refused, invalid and cancelled growth must preserve the original
/// activation. A dropped request can be retried without reclaiming fuel.
#[test]
fn replace_growth_failure() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut stack = Stack::new(&mut budget);
        ready(stack.push(&host, 1, 1, NONE)).unwrap();
        stack.top().unwrap().registers[0] = Value::Null;
        assert!(matches!(
            ready(stack.replace(&host, 2, 1, Arguments::Registers { first: 1, count: 1 })),
            Err(Fault::InvalidState)
        ));
        let args = Arguments::Registers { first: 0, count: 1 };
        for failure in [
            Failure::Short,
            Failure::Long,
            Failure::Refuse,
            Failure::Pending,
        ] {
            let fuel = stack.budget().used(Resource::Fuel);
            *host.inject.lock().unwrap() = Some((Request::Registers, failure));
            {
                let mut replace = pin!(stack.replace(&host, 2, 3, args));
                let result = replace
                    .as_mut()
                    .poll(&mut Context::from_waker(Waker::noop()));
                match failure {
                    Failure::Short | Failure::Long => {
                        assert!(matches!(result, Poll::Ready(Err(Fault::Capacity))))
                    }
                    Failure::Refuse => assert!(matches!(result, Poll::Ready(Err(Fault::Host(_))))),
                    Failure::Pending => assert!(result.is_pending()),
                }
            }
            assert_eq!(host.live.load(Relaxed), 1);
            let top = stack.top().unwrap();
            assert_eq!(*top.context, 1);
            assert_eq!(top.registers, [Value::Null]);
            assert_eq!(top.budget.used(Resource::Frames), 1);
            assert_eq!(top.budget.used(Resource::MemoryBytes), size_of::<Value>());
            assert!(top.budget.used(Resource::Fuel) > fuel);
        }
        *host.inject.lock().unwrap() = None;
        ready(stack.replace(&host, 2, 3, args)).unwrap();
        host.cancelled.store(true, Relaxed);
        assert!(matches!(
            ready(stack.replace(&host, 3, 0, NONE)),
            Err(Fault::Cancelled)
        ));
        assert_eq!(stack.top().unwrap().arguments, [Value::Null]);
        assert_eq!(stack.pop().unwrap(), 2);
        drop(stack);
        clean(&host, &budget);
    }
}

/// Retirement can itself cancel the run. The new window remains charged
/// until cleanup, and resetting the host cannot clear the terminal fault.
#[test]
fn cancellation_on_stack_replacement() {
    let mut missed = Vec::new();
    for policy in [Policy::default(), Policy::permissive()] {
        for action in 0..4 {
            let host = TestHost::default();
            let mut budget = Budget::new(&policy);
            let mut stack = Stack::new(&mut budget);
            ready(stack.push(&host, 1, 1, NONE)).unwrap();
            if action == 3 {
                ready(stack.push(&host, 2, 0, NONE)).unwrap();
            }
            host.cancel_on_drop.store(true, Relaxed);
            let result = match action {
                0 => ready(stack.push(&host, 2, 16, NONE)),
                1 => ready(stack.replace(&host, 3, 16, NONE)),
                2 => ready(stack.grow(&host, 16)),
                _ => ready(stack.prepare(&host, 16)),
            };
            assert!(host.cancelled.swap(false, Relaxed));
            let stopped = stack.budget().poll(&host);
            if !matches!(
                (result, stopped),
                (Err(Fault::Cancelled), Err(Stop::Cancelled))
            ) {
                missed.push(action);
            }
            drop(stack);
            clean(&host, &budget);
        }
    }
    assert!(missed.is_empty(), "missed {missed:?}");
}

/// Caller lookup skips popped frames, charges each visit and updates the
/// nearest saved context without changing the active frame's register window.
#[test]
fn nearest_live_context() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut stack = Stack::new(&mut budget);
        assert!(stack.nearest(&host, |_| true).unwrap().is_none());
        for id in 0..7 {
            ready(stack.push(&host, id, 1, NONE)).unwrap();
            stack.top().unwrap().registers[0] = Value::Number(id as f64);
        }
        stack.pop().unwrap();
        let initial = stack.budget().used(Resource::Fuel);
        let hit = stack.nearest(&host, |id| id % 3 == 0).unwrap().unwrap();
        assert_eq!(*hit, 3);
        *hit = 33;
        assert_eq!(stack.budget().used(Resource::Fuel), initial + 3);
        assert_eq!(stack.top().unwrap().registers[0], Value::Number(5.0));
        assert!(stack.nearest(&host, |id| *id == 6).unwrap().is_none());
        assert_eq!(stack.budget().used(Resource::Fuel), initial + 9);
        for expected in [5, 4, 33, 2, 1, 0] {
            assert_eq!(stack.pop().unwrap(), expected);
        }
        drop(stack);
        clean(&host, &budget);
    }
}

/// Both halves belong to one checked view. A saved layout rejects a
/// changed buffer length even if the argument prefix would still fit.
#[test]
fn parked_window_rechecks_extent() {
    assert!(WindowLayout::new(1, usize::MAX).is_none());
    let all = WindowLayout::new(usize::MAX, 0).unwrap();
    assert_eq!(all.slots(), usize::MAX);
    assert!(all.split(&[]).is_none());

    let empty = WindowLayout::new(0, 0).unwrap();
    let (arguments, registers) = empty.split(&[]).unwrap();
    assert!(arguments.is_empty() && registers.is_empty());
    assert!(empty.split_mut(&mut [Value::Undefined]).is_none());

    let mut buffer = [Value::Null, Value::Undefined, Value::Undefined];
    for n in 0..=2 {
        let window = WindowLayout::new(n, 2 - n).unwrap();
        assert_eq!(window.slots(), 2);
        assert!(window.split(&buffer[..1]).is_none());
        assert!(window.split(&buffer).is_none());
        assert!(window.split_mut(&mut buffer[..1]).is_none());
        assert!(window.split_mut(&mut buffer).is_none());
        let (inputs, outputs) = window.split_mut(&mut buffer[..2]).unwrap();
        inputs.fill(Value::Boolean(true));
        outputs.fill(Value::Boolean(false));
        let (arguments, registers) = window.split(&buffer[..2]).unwrap();
        assert_eq!(arguments, &[Value::Boolean(true); 2][..n]);
        assert_eq!(registers, &[Value::Boolean(false); 2][..2 - n]);
        assert_eq!(buffer[2], Value::Undefined);
    }
}
