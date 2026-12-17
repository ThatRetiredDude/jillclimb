//! Credit and storage failures that cannot be triggered by a valid Wasm program.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::task::{Context, Waker};

use jillclimb_wasm_host::{Local, Slot, Slots, run};
use willclimb::{
    Allocation, Buffer, Error, FuelLock, FuelPump, FuelState, GrantError, Host, HostError, Limit,
    ParseError, Policy, PumpError, Request, Resource, Storage, Trap,
};
use willclimb_task::{List, Task};

static STATE: Mutex<Option<FuelState>> = Mutex::new(None);

struct Empty<T>([T; 0]);

impl<T> AsRef<[T]> for Empty<T> {
    fn as_ref(&self) -> &[T] {
        &self.0
    }
}
impl<T> AsMut<[T]> for Empty<T> {
    fn as_mut(&mut self) -> &mut [T] {
        &mut self.0
    }
}
impl<T: Send + Sync> Buffer<T> for Empty<T> {
    fn reserve(&mut self, _: usize) -> Result<(), Allocation> {
        Ok(())
    }
    fn push(&mut self, _: T) -> Result<(), Allocation> {
        Ok(())
    }
    fn pop(&mut self) -> Option<T> {
        None
    }
    fn truncate(&mut self, _: usize) {}
}

struct NoServices;
impl Storage for NoServices {
    type Buffer<T: Send + Sync> = Empty<T>;

    fn buffer<T>(&self) -> Empty<T>
    where
        T: Send + Sync,
    {
        Empty([])
    }
    fn cancelled(&self) -> bool {
        false
    }
}
impl Host for NoServices {}

struct CancelOnGrant(AtomicBool);
impl Storage for CancelOnGrant {
    type Buffer<T: Send + Sync> = Slots<T>;
    fn buffer<T>(&self) -> Slots<T>
    where
        T: Send + Sync,
    {
        Local::default().buffer()
    }
    fn cancelled(&self) -> bool {
        self.0.load(SeqCst)
    }
}
impl Host for CancelOnGrant {
    async fn refill(&self, request: Request) -> Result<NonZeroUsize, PumpError> {
        self.0.store(true, SeqCst);
        Ok(request.minimum)
    }
}

// An incorrect host that shares one slot across independent schedulers.
struct AliasedSlot;
impl FuelLock for AliasedSlot {
    fn new(state: FuelState) -> Self {
        *STATE.lock().unwrap() = Some(state);
        Self
    }
    fn with<T>(&self, f: impl FnOnce(&mut FuelState) -> T) -> T {
        f(STATE.lock().unwrap().as_mut().unwrap())
    }
}

/// The default services deny host calls and withhold credit. Empty slot
/// views cannot be used past capacity even if a faulty host accepts a fill.
#[test]
fn deny_by_default() {
    let host = NoServices;
    assert_eq!(run(host.call(0, &[], &mut [])), Err(HostError::Denied));
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(0));
    let mut task = Task::new(&host, policy);
    let mut cx = Context::from_waker(Waker::noop());
    assert!(pin!(task.charge(1)).poll(&mut cx).is_pending());
    let mut list = List::new(&host);
    assert_eq!(list.put(1_u8), Err(Error::InvalidState));
    assert_eq!(run(list.fill(&mut task, 1, 0)), Err(Error::InvalidState));
    assert_eq!(list.count(), 0);
    assert_eq!(Error::from(list.take().unwrap_err()), Error::InvalidState);
    assert_eq!(Error::from(Allocation), Error::Allocation);
    assert_eq!(Error::from(ParseError::Capacity), Error::InvalidState);
    assert_eq!(Error::from(Trap::Null), Error::Trap(Trap::Null));
}

/// A grant racing with host cancellation never changes spendable credit.
#[test]
fn cancelled_grant() {
    let host = CancelOnGrant(AtomicBool::new(false));
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(0));
    let mut task = Task::new(&host, policy);
    // Schedulers must be able to handle all live errors without a snapshot codec.
    match run(task.charge(1)).unwrap_err() {
        Error::Cancelled => {}
        error @ (Error::Unlinkable
        | Error::Trap(_)
        | Error::Exception(_)
        | Error::Exhaustion
        | Error::Allocation
        | Error::Overflow
        | Error::Limit(_)
        | Error::Pump(_)
        | Error::InvalidState
        | Error::Argument
        | Error::Host(_)) => panic!("expected cancellation, got {error:?}"),
    }
    assert_eq!(task.spent(), 0);
    assert_eq!(task.policy.limit(Resource::Fuel), Limit::Finite(0));
}

/// Stale and oversized grants, a second waiter, and invalid ranges cannot
/// change the active wait. Refunded resources exclude cumulative CPU fuel.
#[test]
fn invalid_grants() {
    for resource in Resource::ALL {
        assert_eq!(
            resource.is_live(),
            matches!(
                resource,
                Resource::MemoryBytes | Resource::Jobs | Resource::Frames | Resource::Modules
            )
        );
    }
    let pump = FuelPump::<Slot>::default();
    pump.wake();
    let two = NonZeroUsize::new(2).unwrap();
    let request = Request {
        minimum: two,
        maximum: two,
        resource: Resource::Fuel,
    };
    assert_eq!(
        run(pump.refill(Request {
            maximum: NonZeroUsize::MIN,
            ..request
        })),
        Err(PumpError::InvalidState)
    );
    let mut cx = Context::from_waker(Waker::noop());
    let stale = {
        let task = pin!(pump.refill(request));
        assert!(task.poll(&mut cx).is_pending());
        pump.request().unwrap()
    };
    let mut task = pin!(pump.refill(request));
    assert!(task.as_mut().poll(&mut cx).is_pending());
    let ticket = pump.request().unwrap();
    assert_eq!(run(pump.refill(request)), Err(PumpError::Busy));
    assert_eq!(stale.grant(two), Err(GrantError::Stale));
    assert_eq!(ticket.grant(NonZeroUsize::MAX), Err(GrantError::Overflow));
    assert_ne!(
        GrantError::Stale.to_string(),
        GrantError::Overflow.to_string()
    );
    ticket.grant(two).unwrap();
    assert_eq!(ticket.grant(two), Err(GrantError::Stale));
    assert!(pump.request().is_none());
    assert_eq!(run(task), Ok(two));
}

/// A lost registration is a host scheduling fault. It must not grant credit.
#[test]
fn lost_registration() {
    let pump = FuelPump::<AliasedSlot>::new();
    let request = Request {
        minimum: NonZeroUsize::MIN,
        maximum: NonZeroUsize::MAX,
        resource: Resource::Fuel,
    };
    let mut task = pin!(pump.refill(request));
    assert!(
        task.as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    let other = FuelPump::<AliasedSlot>::new();
    assert!(other.request().is_none());
    assert_eq!(run(task), Err(PumpError::InvalidState));
}
