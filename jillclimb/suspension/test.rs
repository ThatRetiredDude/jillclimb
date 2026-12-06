#![forbid(unsafe_code)]
#![cfg(test)]

use std::cell::Cell;
use std::future::{Future, pending};
use std::io;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};
use std::thread;

use frames::{Arguments, Frame, FrameHost, Stack};
use policy::{Budget, Fault, Host, Limit, Policy, Resource};
use suspension::{Saved, Slot, SuspensionHost, Suspensions};
use value::{ObjectId, Value};

const FIRST: ObjectId = ObjectId::new(1);
const SECOND: ObjectId = ObjectId::new(2);
const NONE: Arguments<'static> = Arguments::Values(&[]);

#[derive(Default)]
struct Storage {
    requests: Cell<usize>,
    failure: Cell<Option<(usize, Failure)>>,
    state: Rc<State>,
}

impl Storage {
    async fn get<T>(&self, n: usize) -> io::Result<Buffer<T>>
    where
        T: Default,
    {
        let index = self.requests.get() + 1;
        self.requests.set(index);
        let fail = self
            .failure
            .get()
            .filter(|(at, _)| *at == index)
            .map(|(_, f)| f);
        let count = match fail {
            Some(Failure::Refuse) => return Err(io::ErrorKind::OutOfMemory.into()),
            Some(Failure::Short) => n - 1,
            Some(Failure::Long) => n + 1,
            _ => n,
        };
        let mut data = Vec::new();
        data.resize_with(count, T::default);
        let bytes = std::mem::size_of_val(data.as_slice());
        self.state.live.set(self.state.live.get() + bytes);
        let buffer = Buffer {
            data,
            state: Rc::clone(&self.state),
        };
        if matches!(fail, Some(Failure::Cancel | Failure::Drop)) {
            pending::<()>().await
        }
        Ok(buffer)
    }
}

impl Host for Storage {
    type Error = io::Error;
    fn cancelled(&self) -> bool {
        self.state.cancelled.get()
    }
}
impl FrameHost<u32> for Storage {
    type Frames = Buffer<Frame<u32>>;
    type Registers = Buffer<Value>;

    async fn frames(&self, n: usize) -> io::Result<Self::Frames> {
        self.get(n).await
    }
    async fn registers(&self, n: usize) -> io::Result<Self::Registers> {
        self.get(n).await
    }
}
impl SuspensionHost<u32> for Storage {
    type Suspensions = Buffer<Slot<u32, Buffer<Value>>>;

    async fn suspensions(&self, n: usize) -> io::Result<Self::Suspensions> {
        self.get(n).await
    }
}

#[derive(Clone, Copy, Debug)]
enum Failure {
    Refuse,
    Short,
    Long,
    Cancel,
    Drop,
}

#[derive(Default)]
struct State {
    live: Cell<usize>,
    views: Cell<usize>,
    cancel_at: Cell<usize>,
    cancelled: Cell<bool>,
}
impl State {
    fn touch(&self) {
        let views = self.views.get() + 1;
        self.views.set(views);
        if views == self.cancel_at.get() {
            self.cancelled.set(true)
        }
    }
}

struct Buffer<T> {
    data: Vec<T>,
    state: Rc<State>,
}

impl<T> AsRef<[T]> for Buffer<T> {
    fn as_ref(&self) -> &[T] {
        self.state.touch();
        &self.data
    }
}
impl<T> AsMut<[T]> for Buffer<T> {
    fn as_mut(&mut self) -> &mut [T] {
        self.state.touch();
        &mut self.data
    }
}
impl<T> Drop for Buffer<T> {
    fn drop(&mut self) {
        self.state
            .live
            .set(self.state.live.get() - std::mem::size_of_val(self.data.as_slice()));
    }
}

fn run<F>(future: F) -> F::Output
where
    F: Future,
{
    let Poll::Ready(value) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("unexpected suspension")
    };
    value
}

fn image(owner: ObjectId) -> Saved<'static, u32> {
    Saved {
        owner,
        context: owner.index(),
        arguments: &[Value::Boolean(true)],
        registers: &[Value::Number(23.0)],
    }
}

fn injected<T, F>(host: &Storage, fail: Failure, future: F)
where
    F: Future<Output = Result<T, Fault<io::Error>>>,
{
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    let result = future.as_mut().poll(&mut cx);
    match fail {
        Failure::Refuse => assert!(matches!(result, Poll::Ready(Err(Fault::Host(_))))),
        Failure::Short | Failure::Long => {
            assert!(matches!(result, Poll::Ready(Err(Fault::Capacity))))
        }
        Failure::Cancel => {
            assert!(result.is_pending());
            host.state.cancelled.set(true);
            assert!(matches!(
                future.poll(&mut cx),
                Poll::Ready(Err(Fault::Cancelled))
            ));
        }
        Failure::Drop => assert!(result.is_pending()),
    }
}

/// Borrowed caller arguments, aliases and signed zero survive the end of
/// one evaluation. Resume uses the parked charge at the exact frame limit.
#[test]
fn transfer() {
    let host = Storage::default();
    let mut policy = Policy::default();
    policy.set(Resource::Frames, Limit::Finite(2));
    let mut budget = Budget::new(&policy);
    let mut store = Suspensions::new();
    {
        let mut stack = Stack::new(&mut budget);
        run(stack.push(&host, 3, 1, NONE)).unwrap();
        stack.top().unwrap().registers[0] = Value::Object(SECOND);
        run(stack.push(&host, 4, 2, Arguments::Registers { first: 0, count: 1 })).unwrap();
        let view = stack.top().unwrap();
        view.registers[0] = view.arguments[0];
        view.registers[1] = Value::Number(-0.0);
        assert_eq!(run(store.suspend(&host, &mut stack, FIRST)).unwrap(), 4);
        assert_eq!(stack.budget().used(Resource::Frames), 2);
        stack.top().unwrap().registers[0] = Value::Undefined;
    }
    assert_eq!(budget.used(Resource::Frames), 1);
    let mut stack = Stack::new(&mut budget);
    run(stack.push(&host, 5, 1, NONE)).unwrap();
    run(store.resume(&host, &mut stack, FIRST)).unwrap();
    assert!(store.is_empty());
    assert_eq!(stack.budget().used(Resource::Frames), 2);
    let view = stack.top().unwrap();
    assert_eq!(view.arguments, [Value::Object(SECOND)]);
    assert_eq!(view.registers[0], view.arguments[0]);
    assert!(view.registers[1].same_value(Value::Number(-0.0)));
    assert_eq!(stack.pop().unwrap(), 4);
    assert_eq!(stack.pop().unwrap(), 5);
    drop(stack);
    assert_eq!(host.state.live.get(), 0);
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
    assert_eq!(budget.used(Resource::Frames), 0);
}

/// Failed initial allocation, growth, and reactivation do not expose a
/// partial frame or leak a request, memory, or frame charge.
#[test]
fn failed_requests() {
    for policy in [Policy::default(), Policy::permissive()] {
        for request in 1..=2 {
            for fail in [
                Failure::Refuse,
                Failure::Short,
                Failure::Long,
                Failure::Cancel,
                Failure::Drop,
            ] {
                for phase in 0..3 {
                    let host = Storage::default();
                    let mut budget = Budget::new(&policy);
                    let mut store = Suspensions::new();
                    if phase != 0 {
                        run(store.restore(&host, &mut budget, image(FIRST))).unwrap()
                    }
                    let mut stack = Stack::new(&mut budget);
                    run(stack.push(&host, 3, 1, NONE)).unwrap();
                    host.failure
                        .set(Some((host.requests.get() + request, fail)));
                    let bytes = stack.budget().used(Resource::MemoryBytes);
                    let parked = store.len();
                    if phase == 2 {
                        injected(&host, fail, store.resume(&host, &mut stack, FIRST));
                    } else {
                        injected(&host, fail, store.suspend(&host, &mut stack, SECOND));
                    }
                    assert_eq!(store.len(), parked);
                    assert_eq!(*stack.top().unwrap().context, 3);
                    assert_eq!(stack.budget().used(Resource::Frames), parked + 1);
                    assert_eq!(stack.budget().used(Resource::HostOperations), 0);
                    assert_eq!(stack.budget().used(Resource::MemoryBytes), bytes);
                    assert_eq!(host.state.live.get(), bytes);
                    if !matches!(fail, Failure::Cancel) {
                        if phase == 2 {
                            run(store.resume(&host, &mut stack, FIRST)).unwrap()
                        } else {
                            run(store.suspend(&host, &mut stack, SECOND)).unwrap();
                        }
                    }
                    drop(stack);
                    drop(store);
                    assert_eq!(host.state.live.get(), 0);
                }
            }
        }
    }
}

/// Cancellation from any stable host slice view leaves the caller and
/// original snapshot entry intact with all live capacity accounted for.
#[test]
fn cancelled_view() {
    for resume in [false, true] {
        for at in 1..100 {
            let host = Storage::default();
            let mut budget = Budget::new(&Policy::permissive());
            let mut store = Suspensions::new();
            run(store.restore(&host, &mut budget, image(FIRST))).unwrap();
            let mut stack = Stack::new(&mut budget);
            run(stack.push(&host, 3, 1, NONE)).unwrap();
            let before = host.state.live.get();
            host.state.cancel_at.set(host.state.views.get() + at);
            let result = if resume {
                run(store.resume(&host, &mut stack, FIRST))
            } else {
                run(store.suspend(&host, &mut stack, SECOND)).map(|_| ())
            };
            if !host.cancelled() {
                assert!(result.is_ok());
                assert!(at < 99);
                break;
            }
            assert!(matches!(result, Err(Fault::Cancelled)));
            assert_eq!(store.len(), 1);
            assert_eq!(store.entry(0).unwrap().owner, FIRST);
            assert_eq!(*stack.top().unwrap().context, 3);
            assert_eq!(stack.budget().used(Resource::Frames), 2);
            assert_eq!(
                stack.budget().used(Resource::MemoryBytes),
                host.state.live.get()
            );
            assert_eq!(host.state.live.get(), before, "resume={resume} view={at}");
        }
    }
}

/// Snapshot import rejects duplicate owners and charges live frames and
/// snapshot work. Removing the middle entry cannot change guest identities.
#[test]
fn restore() {
    let host = Storage::default();
    let mut store = Suspensions::new();
    let mut budget = Budget::new(&Policy::permissive());
    for i in 1..=5 {
        run(store.restore(&host, &mut budget, image(ObjectId::new(i)))).unwrap();
    }
    let bytes = budget.used(Resource::MemoryBytes);
    assert!(matches!(
        run(store.restore(&host, &mut budget, image(FIRST))),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::Frames), 5);
    assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    assert_eq!(budget.used(Resource::Fuel), 0);
    for i in [3, 4, 1, 5, 2] {
        store.discard(&host, &mut budget, ObjectId::new(i)).unwrap();
    }
    assert!(store.is_empty());
    assert_eq!(budget.used(Resource::Frames), 0);
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
    for resource in [
        Resource::SnapshotWork,
        Resource::Frames,
        Resource::MemoryBytes,
        Resource::HostOperations,
    ] {
        let mut policy = Policy::permissive();
        policy.set(resource, Limit::Finite(0));
        let mut budget = Budget::new(&policy);
        assert!(
            matches!(run(store.restore(&host,&mut budget,image(FIRST))),Err(Fault::Exhausted(r)) if r==resource)
        );
        assert!(store.is_empty());
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        assert_eq!(budget.used(Resource::Frames), 0);
    }
}

/// Repeated transfers use constant native stack and release empty storage.
#[test]
fn bounded_stack() {
    thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            let host = Storage::default();
            let mut budget = Budget::new(&Policy::default());
            let mut stack = Stack::new(&mut budget);
            let mut store = Suspensions::new();
            run(stack.push(&host, 1, 1, NONE)).unwrap();
            for i in 0..10_000 {
                stack.top().unwrap().registers[0] = Value::Number(f64::from(i));
                run(store.suspend(&host, &mut stack, FIRST)).unwrap();
                run(store.resume(&host, &mut stack, FIRST)).unwrap();
                assert_eq!(
                    stack.top().unwrap().registers[0],
                    Value::Number(f64::from(i))
                );
            }
            drop(stack);
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        })
        .unwrap()
        .join()
        .unwrap();
}
