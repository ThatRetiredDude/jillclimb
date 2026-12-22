//! Credit and storage failures that cannot be triggered by a valid Wasm program.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::task::{Context, Waker};

use jillclimb_wasm_host::{Damage, Local, Slot, Slots, run};
use willclimb::{
    Allocation, Buffer, Error, FuelPump, GrantError, Host, HostError, Limit, ParseError, Policy,
    PumpError, Request, Resource, Storage, Trap,
};
use willclimb_task::{List, Task};

const STALE_REPLACEMENT: usize = 101;
const FOREIGN_SUFFIX: usize = 100;
const UNWIND_RETIRE: usize = 14;
const SHORT_FILL: usize = 21;
const UNWIND_TRIM: usize = 97;
const UNWIND_RESERVE: usize = 98;
const UNWIND_RESERVED_VIEW: usize = 99;
const UNWIND_FILL: usize = 22;
const LOST_PREFIX: usize = 23;
const REFUSE_WITH_SUFFIX: usize = 3;
const DEFER_WITH_SUFFIX: usize = 4;
const SHIFTED_REPLACEMENT: usize = 5;
const UNWIND_WITH_SUFFIX: usize = 7;
const UNWIND_AFTER_APPEND: usize = 11;
const ROTATE_BEFORE_UNWIND: usize = 12;
const UNWIND_BEFORE_CURSOR: usize = 13;

#[repr(align(16))]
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
    fn vacant(&mut self) -> Result<impl FnOnce(T), Allocation> {
        Ok(|_| ())
    }
    fn grow_vacant(
        &mut self,
        _: usize,
    ) -> Option<Result<willclimb::SuffixWriter<Self, T>, Allocation>>
    where
        T: Copy,
    {
        Some(Ok(willclimb::SuffixWriter::new(|b: &mut Self, _, _| {
            &mut b.0
        })))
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

struct Short;
impl Storage for Short {
    type Buffer<T: Send + Sync> = One<T>;
    fn buffer<T>(&self) -> One<T>
    where
        T: Send + Sync,
    {
        One(Vec::new(), 0, None, None)
    }
    fn cancelled(&self) -> bool {
        false
    }
}
impl Host for Short {}

#[repr(align(64))]
struct One<T>(Vec<T>, usize, Option<Box<T>>, Option<Box<Self>>);
impl<T> Drop for One<T> {
    fn drop(&mut self) {
        assert_ne!(self.1, UNWIND_RETIRE, "interrupted retirement");
    }
}
impl<T> AsRef<[T]> for One<T> {
    fn as_ref(&self) -> &[T] {
        assert_ne!(self.1, UNWIND_RESERVED_VIEW, "interrupted reserve check");
        self.0.as_slice()
    }
}
impl<T> AsMut<[T]> for One<T> {
    fn as_mut(&mut self) -> &mut [T] {
        if self.1 == UNWIND_BEFORE_CURSOR {
            self.1 = UNWIND_AFTER_APPEND - 1;
            panic!("interrupted writable loan");
        }
        if self.1 == STALE_REPLACEMENT {
            let stale = self.3.as_mut().unwrap();
            std::mem::swap(&mut self.0, &mut stale.0);
            return &mut stale.0;
        }
        let skip = usize::from(self.0.len() == SHIFTED_REPLACEMENT);
        &mut self.0[skip..]
    }
}
impl<T: Send + Sync> Buffer<T> for One<T> {
    fn reserve(&mut self, len: usize) -> Result<(), Allocation> {
        if len == UNWIND_RESERVE && !self.0.is_empty() {
            self.0.clear();
            panic!("interrupted resize");
        }
        self.1 = if len >= SHIFTED_REPLACEMENT { len } else { 1 };
        self.0.try_reserve(self.1).map_err(|_| Allocation)
    }
    fn fill(&mut self, n: usize, value: T) -> Result<(), Allocation>
    where
        T: Copy,
    {
        if n == STALE_REPLACEMENT {
            self.3 = Some(Box::new(Self(vec![value; n], 0, None, None)));
        }
        if n == LOST_PREFIX {
            self.0.clear();
            return Ok(());
        }
        for item in std::iter::repeat_n(value, n) {
            self.push(item)?;
            assert_ne!(n, UNWIND_FILL, "interrupted list fill");
            if n == SHORT_FILL {
                break;
            }
        }
        Ok(())
    }
    fn vacant(&mut self) -> Result<impl FnOnce(T), Allocation> {
        if let Some(previous) = self.2.take() {
            self.1 = UNWIND_AFTER_APPEND - 1;
            self.0.insert(0, *previous);
            return Err(Allocation);
        }
        if self.0.len() >= self.1 || self.0.len() == self.0.capacity() {
            return Err(Allocation);
        }
        Ok(|value| {
            self.0.push(value);
            if matches!(self.1, UNWIND_AFTER_APPEND | ROTATE_BEFORE_UNWIND) && self.0.len() == 2 {
                if self.1 == ROTATE_BEFORE_UNWIND {
                    self.0.rotate_left(1);
                } else {
                    self.1 = UNWIND_AFTER_APPEND - 1;
                }
                panic!("interrupted append");
            }
        })
    }
    fn grow_vacant(
        &mut self,
        len: usize,
    ) -> Option<Result<willclimb::SuffixWriter<Self, T>, Allocation>>
    where
        T: Copy,
    {
        if len == FOREIGN_SUFFIX && self.3.is_none() {
            let nested = self.3.insert(Box::new(Self(self.0.clone(), 0, None, None)));
            nested.reserve(len).unwrap();
            return Some(Ok(willclimb::SuffixWriter::new(
                |parent: &mut Self, end, value| {
                    let value = parent.2.as_deref().copied().unwrap_or(value);
                    let buffer = parent.3.as_mut().unwrap();
                    buffer.0.resize(end, value);
                    &mut buffer.0
                },
            )));
        }
        if let Some(value) = self.0.first().copied()
            && len != UNWIND_WITH_SUFFIX
        {
            if matches!(len, REFUSE_WITH_SUFFIX | DEFER_WITH_SUFFIX | UNWIND_TRIM) {
                if self.reserve(len).is_err() {
                    return Some(Err(Allocation));
                }
                self.0.push(value);
            }
            return if len == REFUSE_WITH_SUFFIX {
                Some(Err(Allocation))
            } else {
                None
            };
        }
        if self.reserve(len).is_err() {
            return Some(Err(Allocation));
        }
        Some(Ok(willclimb::SuffixWriter::new(
            |buffer: &mut Self, end, value| {
                buffer.0.push(value);
                assert_ne!(end, UNWIND_WITH_SUFFIX, "interrupted suffix writer");
                &mut buffer.0
            },
        )))
    }
    fn truncate(&mut self, len: usize) {
        if self.1 == ROTATE_BEFORE_UNWIND && len < self.0.len() {
            self.2 = self.0.pop().map(Box::new);
        }
        if self.1 == UNWIND_TRIM {
            self.0.clear();
            panic!("interrupted trim");
        }
        self.0.truncate(len);
    }
}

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
        Ok(request.minimum())
    }
}

/// Cancelling a reservation must not run or charge the suffix writer.
#[test]
fn stopped_growth_reservation() {
    // Stop during either prefix borrow or the intervening reservation.
    enum Stop {
        Before,
        During,
        After,
    }
    for stage in [Stop::Before, Stop::During, Stop::After] {
        let host = Local::default();
        let mut task = Task::new(&host, Policy::default());
        let mut block = run(willclimb_task::Block::reserve(&mut task, 1))
            .unwrap()
            .fill(7_u8)
            .unwrap();
        let before = task.spent();
        let stop = std::sync::Arc::clone(&host.cancelled);
        let reserved = host.reservations();
        match stage {
            Stop::Before => host.faults().cancel_reserved_read = Some((reserved, stop)),
            Stop::During => host.faults().cancel_reserve = Some(stop),
            Stop::After => host.faults().cancel_reserved_read = Some((reserved + 1, stop)),
        }
        assert!(matches!(
            run(block.grow(&mut task, 3, 9)),
            Err(Error::Cancelled)
        ));
        if matches!(stage, Stop::Before) {
            assert_eq!(host.reservations(), reserved);
        }
        assert_eq!((task.live(), task.spent()), (1, before + 1));
        assert_eq!(block.read(&task), Err(Error::Cancelled));
        assert!(host.cancelled.swap(false, SeqCst));
        assert_eq!(block.read(&task).unwrap(), &[7]);
        run(block.grow(&mut task, 3, 8)).unwrap();
        assert_eq!(block.read(&task).unwrap(), &[7, 8, 8]);
        assert_eq!((task.live(), task.spent()), (3, before + 4));
    }
}

/// A reservation authorizes only the remaining suffix ending at its bound.
#[test]
fn reserved_extent() {
    let host = Local::default();
    let mut buffer = host.buffer();
    for (start, end) in [(3, 2), (0, 3), (1, 2)] {
        let suffix = willclimb::VacantSuffix::request(&mut buffer, 2)
            .unwrap()
            .unwrap();
        assert!(suffix.fill(start..end, 7_u8).is_none());
        assert!(buffer.as_ref().is_empty());
    }
    let suffix = willclimb::VacantSuffix::request(&mut buffer, 2)
        .unwrap()
        .unwrap();
    suffix.fill(0..2, 7).unwrap();
    assert_eq!(buffer.as_ref(), &[7, 7]);
    // The writer keeps the same buffer borrowed through validation.
    let suffix = willclimb::VacantSuffix::request(&mut buffer, 3)
        .unwrap()
        .unwrap();
    let written = suffix.writer(2..3).unwrap()(7).unwrap();
    assert!(written.valid());
}

/// A grant for another buffer cannot advance the original extent or charge.
#[test]
fn foreign_atomic_reservation() {
    let host = Short;
    let mut task = Task::new(&host, Policy::default());
    let mut block = run(willclimb_task::Block::reserve(&mut task, 1))
        .unwrap()
        .fill(42_u8)
        .unwrap();
    let before = task.live();
    assert!(matches!(
        run(block.grow(&mut task, FOREIGN_SUFFIX, 0)),
        Err(Error::InvalidState)
    ));
    assert_eq!((task.live(), block.count()), (before, 1));
    assert_eq!(block.read(&task).unwrap(), [42]);
    assert_eq!(task.spent(), FOREIGN_SUFFIX);
    run(block.grow(&mut task, FOREIGN_SUFFIX, 0)).unwrap();
    let bytes = block.read(&task).unwrap();
    assert_eq!(bytes[0], 42);
    assert!(bytes[1..].iter().all(|&b| b == 0));
    assert_eq!(
        (task.live(), task.spent()),
        (FOREIGN_SUFFIX, 2 * FOREIGN_SUFFIX)
    );
}

/// An infallible host writer can lie about the new length. Reject a
/// no-op before publishing any cells or committing their live charge.
#[test]
fn short_atomic_growth() {
    let host = NoServices;
    let mut task = Task::new(&host, Policy::default());
    let mut block = run(willclimb_task::Block::reserve(&mut task, 0))
        .unwrap()
        .fill(0_u8)
        .unwrap();
    assert!(matches!(
        run(block.grow(&mut task, 1, 7_u8)),
        Err(Error::InvalidState)
    ));
    assert_eq!(block.count(), 0);
    assert!(block.read(&task).unwrap().is_empty());
    assert_eq!(task.live(), 0);
}

/// A host that implements only funding must not implicitly authorize imports.
#[test]
fn no_default_imports() {
    let host = CancelOnGrant(AtomicBool::new(false));
    let bytes = jillclimb_wasm_host::wat(include_str!("cases/no_default_imports.wat"));
    let module = willclimb::parse(&host, &bytes, willclimb::Limits::default()).unwrap();
    let mut store = willclimb::Store::new(&host, Policy::default());
    let i = run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
    let f = store.entry(i, "f").unwrap();
    assert_eq!(
        run(store.invoke(f, &[])),
        Err(Error::Host(HostError::Denied))
    );
}

/// The default host withholds credit. Empty slot views cannot be used
/// past capacity even if a faulty host accepts a fill.
#[test]
fn deny_by_default() {
    let host = NoServices;
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(0));
    let mut task = Task::new(&host, policy);
    let mut cx = Context::from_waker(Waker::noop());
    assert!(pin!(task.charge(1)).poll(&mut cx).is_pending());
    let mut list = List::new(&host);
    assert_eq!(
        list.insert_reserved(&mut task, 1_u8),
        Err(Error::InvalidState)
    );
    assert_eq!(run(list.fill(&mut task, 1, 0)), Err(Error::InvalidState));
    assert_eq!(list.count(), 0);
    assert_eq!(
        Error::from(
            willclimb_task::Operands::new(&host)
                .inputs(&task)
                .unwrap()
                .take()
                .unwrap_err()
        ),
        Error::InvalidState
    );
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
    assert_eq!(task.policy().limit(Resource::Fuel), Limit::Finite(0));
}

/// Stale and oversized grants and a second waiter cannot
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
    let request =
        Request::shortfall(willclimb::Refillable::Fuel, usize::MAX - 2, usize::MAX).unwrap();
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
    assert_eq!(
        pump.request().unwrap().grant(NonZeroUsize::MAX),
        Err(GrantError::Overflow)
    );
    assert_ne!(
        GrantError::Stale.to_string(),
        GrantError::Overflow.to_string()
    );
    pump.request().unwrap().grant(two).unwrap();
    assert_eq!(ticket.grant(two), Err(GrantError::Stale));
    assert!(pump.request().is_none());
    assert_eq!(run(task), Ok(two));
}

/// Memory granted to a second scheduler cannot satisfy a fuel wait.
#[test]
fn independent_registrations() {
    let mut cx = Context::from_waker(Waker::noop());
    let fuel = FuelPump::<Slot>::new();
    let request = Request::shortfall(willclimb::Refillable::Fuel, 0, 1).unwrap();
    let mut cpu = pin!(fuel.refill(request));
    assert!(cpu.as_mut().poll(&mut cx).is_pending());
    let memory = FuelPump::<Slot>::new();
    let request = Request::shortfall(willclimb::Refillable::MemoryBytes, 0, usize::MAX).unwrap();
    let mut storage = pin!(memory.refill(request));
    assert!(storage.as_mut().poll(&mut cx).is_pending());
    memory.request().unwrap().grant_minimum().unwrap();
    assert!(cpu.as_mut().poll(&mut cx).is_pending());
    assert_eq!(run(storage), Ok(NonZeroUsize::MAX));
    fuel.request().unwrap().grant_minimum().unwrap();
    assert_eq!(run(cpu), Ok(NonZeroUsize::MIN));
}

/// Verification work never replaces saved debt. Scratch above the saved
/// extent obeys the restore policy without asking the host to refill it.
#[test]
fn restore_resumes_only_the_admitted_balance() {
    let host = NoServices;
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(usize::MAX));
    policy.set(Resource::MemoryBytes, Limit::Finite(2));
    let mut task = Task::restoring(&host, policy, usize::MAX, 1).unwrap();
    assert!(task.end_restore().is_none());
    assert_eq!(
        run(task.charge_scratch(1, 2)),
        Err(Error::Limit(Resource::MemoryBytes))
    );
    run(task.charge_scratch(1, 1)).unwrap();
    run(task.admit_memory(1)).unwrap().commit();
    task.end_restore().unwrap();
    assert_eq!(task.spent(), usize::MAX);
    assert_eq!(run(task.charge(1)), Err(Error::Overflow));
    assert!(task.end_restore().is_none());
}

/// Failed growth preserves the old charge and contents. A successful retry
/// retains only the replacement and charges for each attempted copy.
#[test]
fn replacing_live_storage() {
    let host = Local {
        capacity_bytes: 8,
        ..Local::default()
    };
    let mut task = Task::new(&host, Policy::default());
    let mut list = List::new(&host);
    run(list.reserve(&mut task, 2)).unwrap();
    list.insert_reserved(&mut task, 3_u8).unwrap();
    assert_eq!(run(list.reserve(&mut task, 9)), Err(Error::Allocation));
    assert_eq!((task.live(), task.spent(), list.capacity()), (2, 1, 2));
    run(list.reserve(&mut task, 8)).unwrap();
    assert_eq!((task.live(), task.spent(), list.capacity()), (8, 2, 8));
    assert_eq!(list.read().unwrap(), [3]);
}

/// A faulty host can run out of vacant cells partway through the default
/// fill. Neither those cells nor their charge may escape into the block.
#[test]
fn partial_replacement() {
    let host = Short;
    let mut task = Task::new(&host, Policy::default());
    let mut block = run(willclimb_task::Block::reserve(&mut task, 1))
        .unwrap()
        .fill(7_u8)
        .unwrap();
    for attempt in 1..=2 {
        assert!(matches!(
            run(block.grow(&mut task, 2, 5)),
            Err(Error::Allocation)
        ));
        assert_eq!(block.read(&task).unwrap(), &[7]);
        assert_eq!((task.live(), task.spent()), (1, 2 * attempt));
    }
}

/// A host claiming a two-cell extension but publishing only one must
/// leave the original extent visible and allow a correctly sized retry.
#[test]
fn short_extension() {
    let host = Short;
    let mut task = Task::new(&host, Policy::default());
    let mut block = run(willclimb_task::Block::reserve(&mut task, 0))
        .unwrap()
        .fill(0_u8)
        .unwrap();
    assert!(matches!(
        run(block.grow(&mut task, 2, 5_u8)),
        Err(Error::InvalidState)
    ));
    assert!(block.read(&task).unwrap().is_empty());
    assert_eq!((block.count(), task.live(), task.spent()), (0, 0, 2));
    run(block.grow(&mut task, 1, 7)).unwrap();
    assert_eq!(block.read(&task).unwrap(), &[7]);
    assert_eq!((block.count(), task.live(), task.spent()), (1, 1, 3));
}

/// Even unsupported or refused growth must preserve the original extent.
/// Report a partially appended suffix as a host fault.
#[test]
fn malformed_refusal() {
    let host = Short;
    let mut task = Task::new(&host, Policy::default());
    let mut block = run(willclimb_task::Block::reserve(&mut task, 1))
        .unwrap()
        .fill(7_u8)
        .unwrap();
    for len in [REFUSE_WITH_SUFFIX, DEFER_WITH_SUFFIX] {
        let before = task.spent();
        assert!(matches!(
            run(block.grow(&mut task, len, 5)),
            Err(Error::InvalidState)
        ));
        assert_eq!(block.read(&task).unwrap(), &[7]);
        assert_eq!((task.spent() - before, task.live()), (len, 1));
    }
}

/// An unwinding host writer cannot strand cells past the published extent.
#[cfg(panic = "unwind")]
#[test]
fn unwind_growth() {
    let host = Short;
    let mut task = Task::new(&host, Policy::default());
    let mut block = run(willclimb_task::Block::reserve(&mut task, 1))
        .unwrap()
        .fill(7_u8)
        .unwrap();
    let before = task.spent();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run(block.grow(&mut task, UNWIND_WITH_SUFFIX, 9))
    }));
    assert!(result.is_err());
    assert_eq!(block.read(&task).unwrap(), &[7]);
    assert_eq!(
        (task.spent() - before, task.live()),
        (UNWIND_WITH_SUFFIX, 1)
    );
    run(block.grow(&mut task, 6, 3)).unwrap();
    assert_eq!(block.read(&task).unwrap(), &[7, 3, 3, 3, 3, 3]);
    assert_eq!(
        (task.spent() - before, task.live()),
        (UNWIND_WITH_SUFFIX + 6, 6)
    );
}

/// A fresh host buffer can have the right extent but contain a stale seed.
#[test]
fn blocks_own_the_initializer() {
    #[derive(Copy, Debug, Eq, PartialEq)]
    struct Cell(u8);

    #[expect(
        clippy::non_canonical_clone_impl,
        reason = "simulate an allocator replaying a stale seed in safe Rust"
    )]
    impl Clone for Cell {
        fn clone(&self) -> Self {
            Self(7)
        }
    }

    let host = Short;
    let mut task = Task::new(&host, Policy::default());
    let mut block = run(willclimb_task::Block::reserve(&mut task, 6))
        .unwrap()
        .fill(Cell(2))
        .unwrap();
    run(block.grow(&mut task, 8, Cell(9))).unwrap();
    let cells = block.read(&task).unwrap();
    assert_eq!(cells[..6], [Cell(2); 6]);
    assert_eq!(cells[6..], [Cell(9); 2]);
    assert_eq!((block.count(), task.live(), task.spent()), (8, 8, 8));
    let block = run(willclimb_task::Block::reserve(&mut task, 6))
        .unwrap()
        .initialize(Cell(2))
        .unwrap()
        .decode(|| Ok::<_, Error>(Cell(9)))
        .unwrap();
    assert_eq!(block.read(&task).unwrap(), &[Cell(9); 6]);

    // In-place growth must copy the admitted seed without invoking Clone.
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut block = run(willclimb_task::Block::reserve(&mut task, 1))
        .unwrap()
        .fill(Cell(2))
        .unwrap();
    run(block.grow(&mut task, 3, Cell(9))).unwrap();
    assert_eq!(block.read(&task).unwrap(), &[Cell(2), Cell(9), Cell(9)]);
    assert_eq!((task.live(), task.spent()), (3, 3));
}

/// A shifted writable extent can fit the old prefix at the wrong offset.
/// Reject the replacement without publishing it or charging it as live.
#[test]
fn shifted_replacement() {
    let host = Short;
    let mut task = Task::new(&host, Policy::default());
    let mut block = run(willclimb_task::Block::reserve(&mut task, 1))
        .unwrap()
        .fill(7_u8)
        .unwrap();
    let result = run(block.grow(&mut task, SHIFTED_REPLACEMENT, 5));
    assert_eq!(block.read(&task).unwrap(), &[7]);
    assert!(matches!(result, Err(Error::InvalidState)));
    assert_eq!((block.count(), task.live(), task.spent()), (1, 1, 5));
    run(block.grow(&mut task, 6, 9)).unwrap();
    assert_eq!(block.read(&task).unwrap(), &[7, 9, 9, 9, 9, 9]);
    assert_eq!((block.count(), task.live(), task.spent()), (6, 6, 11));
}

/// Catching a failed rollback cannot authorize another append on this payer.
#[cfg(panic = "unwind")]
#[test]
fn interrupted_trim() {
    let host = Short;
    let mut task = Task::new(&host, Policy::default());
    let mut list = List::new(&host);
    run(list.reserve(&mut task, UNWIND_TRIM)).unwrap();
    list.insert_reserved(&mut task, 7_u8).unwrap();
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run(list.fill(&mut task, SHORT_FILL, 9))
    }));
    failed.unwrap_err();
    assert_eq!(task.check(), Err(Error::InvalidState));
}

/// A host trim interrupted during failed growth must leave its payer retired.
#[cfg(panic = "unwind")]
#[test]
fn interrupted_growth_trim() {
    let host = Short;
    let mut task = Task::new(&host, Policy::default());
    let mut block = run(willclimb_task::Block::reserve(&mut task, 1))
        .unwrap()
        .fill(7_u8)
        .unwrap();
    let spent = task.spent();
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run(block.grow(&mut task, UNWIND_TRIM, 9)).map(|_| ())
    }));
    failed.unwrap_err();
    assert_eq!(task.check(), Err(Error::InvalidState));
    assert_eq!((task.spent() - spent, task.live()), (UNWIND_TRIM, 1));
}

/// An unwinding writer cannot strand a row in an already paid extent.
#[cfg(panic = "unwind")]
#[test]
fn unwinding_list_writer() {
    for fill in [false, true] {
        let host = Short;
        let mut task = Task::new(&host, Policy::default());
        let mut list = List::new(&host);
        run(list.reserve(&mut task, UNWIND_AFTER_APPEND)).unwrap();
        list.insert_reserved(&mut task, 7_u8).unwrap();
        let balance = (task.live(), task.spent());
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if fill {
                run(list.fill(&mut task, 2, 9))
            } else {
                list.insert_reserved(&mut task, 9).map(|_| ())
            }
        }));
        failed.unwrap_err();
        assert_eq!(list.read().unwrap(), &[7]);
        assert_eq!(list.insert_reserved(&mut task, 3), Ok(1));
        assert_eq!(list.read().unwrap(), &[7, 3]);
        assert_eq!((task.live(), task.spent()), balance);
    }
}

/// An unwinding writer must not retire a displaced field or header with its vacancy.
#[cfg(panic = "unwind")]
#[test]
fn unwinding_record_writer() {
    use willclimb::Value;
    use willclimb_task::{RecordCell, RecordExtent, RecordHeader, Records};

    struct Row;
    impl RecordHeader for Row {
        type Metadata = ();
        type Cell = RecordCell;

        fn from_parts(_: (), _: willclimb::module::Span) -> Self {
            Self
        }
    }

    for (rows, cells) in [
        (ROTATE_BEFORE_UNWIND, UNWIND_AFTER_APPEND - 1),
        (UNWIND_AFTER_APPEND - 1, ROTATE_BEFORE_UNWIND),
    ] {
        let host = Short;
        let mut task = Task::new(&host, Policy::default());
        let mut records = Records::<_, Row>::new(&host);
        run(records.reserve(&mut task, rows, RecordExtent::Rows)).unwrap();
        run(records.reserve(&mut task, cells, RecordExtent::Cells)).unwrap();
        let balance = (task.live(), task.spent());
        let append = |records: &mut Records<Short, Row>, task: &mut Task<'_, Short>, value| {
            task.record(
                records,
                1,
                |_, _| Ok::<_, Error>(RecordCell::Immutable(Value::I32(value))),
                (),
            )
            .map(|(id, _)| id)
        };
        assert_eq!(append(&mut records, &mut task, 7), Ok(0));
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            append(&mut records, &mut task, 9)
        }));
        failed.unwrap_err();
        assert_eq!(records.cells(&task).unwrap(), [Value::I32(7)]);
        // A refused vacancy can recycle the rejected placeholder and
        // displace the first live row again. Repair before truncation.
        assert_eq!(append(&mut records, &mut task, 9), Err(Error::InvalidState));
        assert_eq!(records.cells(&task).unwrap(), [Value::I32(7)]);
        assert_eq!(append(&mut records, &mut task, 3), Ok(1));
        assert_eq!(
            records.cells(&task).unwrap(),
            [Value::I32(7), Value::I32(3)]
        );
        assert_eq!((task.live(), task.spent()), balance);
    }
}

/// A branch out of a nested block must not mark its reachable parent
/// unreachable even if the host hides the top label from mutable borrows.
#[test]
fn shortened_validation_labels() {
    use jillclimb_wasm_host::wat;

    let host = Local::default();
    let bytes = wat(include_str!("cases/shortened_validation_labels.wat"));
    let parse = || willclimb::parse(&host, &bytes, willclimb::Limits::default()).err();
    assert_eq!(parse(), Some(ParseError::Invalid));
    host.faults().hide_last = Some(2);
    assert_eq!(parse(), Some(ParseError::Capacity));
    assert_eq!(host.faults().hide_last.take(), None);
}

/// Bridge version 8 restores the actual module header charge, including
/// padding required by the host's aligned storage.
#[cfg(target_pointer_width = "64")]
#[test]
fn retained_header_charge() {
    const VERSION_EIGHT_HEADER: usize = 2_240;
    // Moving a word outside the binary changes its charge for this
    // 16-byte alignment even when 64-byte alignment masks the change.
    const EMPTY_HEADER: usize = 448;
    assert_eq!(
        std::mem::size_of::<willclimb::Module<NoServices>>(),
        EMPTY_HEADER
    );
    assert_eq!(
        std::mem::size_of::<willclimb::Module<Short>>(),
        VERSION_EIGHT_HEADER
    );
}

/// Losing one source byte or one operand during validation must never
/// admit a function that leaves too many results on its stack.
#[test]
fn omitted_validation_append() {
    use jillclimb_wasm_host::wat;

    let host = Local::default();
    let bytes = wat(include_str!("cases/omitted_validation_append.wat"));
    for successes in 0.. {
        host.faults().skip_after = Some(successes);
        let result = willclimb::parse(&host, &bytes, willclimb::Limits::default());
        if host.faults().skip_after.take().is_some() {
            assert_eq!(result.err(), Some(ParseError::Invalid));
            assert!(successes > bytes.len());
            break;
        }
        assert_eq!(result.err(), Some(ParseError::Capacity));
    }
}

/// Losing the first stack operand during reservation must not hide an extra result.
#[test]
fn validation_reservation_preserves_extent() {
    use jillclimb_wasm_host::wat;

    let host = Local::default();
    let bytes = wat(include_str!("cases/omitted_validation_append.wat"));
    let check = || willclimb::parse(&host, &bytes, willclimb::Limits::default()).err();
    host.faults().clear_prefix = Some(0);
    assert_eq!(check(), Some(ParseError::Invalid));
    // Only a new, empty buffer may be reserved.
    assert_eq!(host.faults().clear_prefix.take(), Some(0));
    assert_eq!(check(), Some(ParseError::Invalid));
}

/// Losing the earlier operand during drop must never hide the extra result.
#[test]
fn excessive_validation_drop() {
    use jillclimb_wasm_host::wat;

    let host = Local::default();
    let bytes = wat(include_str!("cases/excessive_validation_drop.wat"));
    host.faults().next = Some(Damage::ExtraDrop);
    let result = willclimb::parse(&host, &bytes, willclimb::Limits::default());
    assert_eq!(result.err(), Some(ParseError::Invalid));
    // Only the private cursor, never a truncate callback, can pop an operand.
    assert_eq!(host.faults().next.take(), Some(Damage::ExtraDrop));
    let result = willclimb::parse(&host, &bytes, willclimb::Limits::default());
    assert_eq!(result.err(), Some(ParseError::Invalid));
}

/// Losing a live row must retire the store before an old address can alias a new global.
#[test]
fn reservation_preserves_live_addresses() {
    use jillclimb_wasm_host::wat;
    use willclimb::{Store, Value};

    let host = Local::default();
    let bytes = wat(include_str!(
        "cases/reservation_preserves_live_addresses.wat"
    ));
    let module = willclimb::parse(&host, &bytes, willclimb::Limits::default()).unwrap();
    for successes in 0.. {
        let mut store = Store::new(&host, Policy::default());
        let first = run(store.new_global(&module, Value::I32(7))).unwrap();
        host.faults().clear_prefix = Some(successes);
        let second = run(store.new_global(&module, Value::I32(8)));
        if host.faults().clear_prefix.take().is_some() {
            assert!(successes > 0);
            assert_eq!(store.global(first), Ok(Value::I32(7)));
            assert_eq!(store.global(second.unwrap()), Ok(Value::I32(8)));
            break;
        }
        assert_eq!(second, Err(Error::InvalidState));
        assert_eq!(store.global(first), Err(Error::InvalidState));
        let retry = run(store.new_global(&module, Value::I32(9)));
        assert_eq!(retry, Err(Error::InvalidState));
    }
}

/// A lost exception or payload row must not be reused by a later host call.
#[test]
fn reservation_preserves_exception_ids() {
    use jillclimb_wasm_host::wat;
    use willclimb::{Store, Value};

    let host = Local::default();
    let bytes = wat(include_str!(
        "cases/reservation_preserves_exception_ids.wat"
    ));
    let module = willclimb::parse(&host, &bytes, willclimb::Limits::default()).unwrap();
    for successes in 0.. {
        let mut store = Store::new(&host, Policy::default());
        let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
        let tag = store.tag_entry(instance, "t").unwrap();
        let first = run(store.exception(tag, &[Value::I32(7)])).unwrap();
        host.faults().clear_prefix = Some(successes);
        let second = run(store.exception(tag, &[Value::I32(8)]));
        if host.faults().clear_prefix.take().is_some() {
            assert!(successes > 0);
            assert_eq!(
                store
                    .exception_payload(first)
                    .unwrap()
                    .1
                    .iter()
                    .collect::<Vec<_>>(),
                [Value::I32(7)]
            );
            assert_ne!(second.unwrap(), first);
            break;
        }
        assert_eq!(second, Err(Error::InvalidState));
        let retry = run(store.exception(tag, &[Value::I32(9)]));
        assert_eq!(retry, Err(Error::InvalidState));
        assert_eq!(store.exception_payload(first), Err(Error::InvalidState));
    }
}

/// A failed exception append cannot rebind an older payload through rollback.
#[test]
fn rollback_preserves_exception_payload() {
    use jillclimb_wasm_host::wat;
    use willclimb::{Store, Value};

    let host = Local::default();
    let bytes = wat(include_str!(
        "cases/reservation_preserves_exception_ids.wat"
    ));
    let module = willclimb::parse(&host, &bytes, willclimb::Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let tag = store.tag_entry(instance, "t").unwrap();
    let first = run(store.exception(tag, &[Value::I32(7)])).unwrap();
    host.faults().refuse_after = Some(1);
    host.faults().next = Some(Damage::ExtraDrop);
    let refused = run(store.exception(tag, &[Value::I32(8)]));
    assert!(host.faults().next.is_none());
    let retry = run(store.exception(tag, &[Value::I32(9)]));
    assert_eq!(store.exception_payload(first), Err(Error::InvalidState));
    assert_eq!(refused, Err(Error::InvalidState));
    assert_eq!(retry, Err(Error::InvalidState));
}

/// Refusing an append must never redirect an externref retained by the guest.
#[test]
fn refusal_preserves_wrapped_references() {
    use jillclimb_wasm_host::{Reader, Stream, wat};
    use willclimb::{HostRef, I31, SnapshotError, Store, Value};

    let host = Local::default();
    let bytes = wat(include_str!(
        "cases/refusal_preserves_wrapped_references.wat"
    ));
    let module = willclimb::parse(&host, &bytes, willclimb::Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let global = store.global_entry(instance, "g").unwrap();
    let read = store.entry(instance, "read").unwrap();
    let wrap = |n| HostRef::i31(I31::from_i32(n));
    let first = run(store.wrap_extern(wrap(7))).unwrap();
    run(store.global_set(global, Value::Ref(first.reference()))).unwrap();

    host.faults().refuse_after = Some(0);
    assert_eq!(run(store.wrap_extern(wrap(8))), Err(Error::Allocation));
    assert_eq!(run(store.invoke(read, &[])).unwrap().raw(), [Value::I32(7)]);
    let mut stream = Stream::default();
    let checkpoint = store.snapshot(&mut stream).unwrap();
    let spent = store.spent();
    let live = store.live();

    host.faults().erase_after = Some(0);
    assert_eq!(run(store.wrap_extern(wrap(8))), Err(Error::InvalidState));
    assert_eq!(store.spent(), spent + 1);
    assert_eq!(store.live(), live);
    let retry = run(store.wrap_extern(wrap(9)));
    assert_eq!(run(store.invoke(read, &[])), Err(Error::InvalidState));
    assert_eq!(retry, Err(Error::InvalidState));
    assert_eq!(
        store.snapshot(&mut Stream::default()),
        Err(SnapshotError::Runtime(Error::InvalidState))
    );

    let mut restored = run(Store::restore(
        &host,
        Policy::default(),
        &checkpoint,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(restored.spent(), spent);
    assert_eq!(restored.live(), live);
    assert_ne!(
        run(restored.wrap_extern(wrap(9))).unwrap().raw(),
        first.raw()
    );
    let instance = restored.instance(instance.index()).unwrap();
    let read = restored.entry(instance, "read").unwrap();
    assert_eq!(
        run(restored.invoke(read, &[])).unwrap().raw(),
        [Value::I32(7)]
    );
}

/// A refused wrapper vacancy cannot hide a stop or change an exported global.
#[test]
fn stopped_refusal_of_wrapper() {
    use std::sync::Arc;

    use jillclimb_wasm_host::{AppendStop, wat};
    use willclimb::{HostRef, I31, Limits, Store, Value};

    let host = Local::default();
    let bytes = wat(include_str!(
        "cases/refusal_preserves_wrapped_references.wat"
    ));
    let module = willclimb::parse(&host, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let global = store.global_entry(instance, "g").unwrap();
    let read = store.entry(instance, "read").unwrap();
    let wrap = |n| HostRef::i31(I31::from_i32(n));
    let first = run(store.wrap_extern(wrap(19))).unwrap();
    run(store.global_set(global, Value::Ref(first.reference()))).unwrap();

    for transient in [true, false] {
        host.faults().resume_read = transient.then(|| Arc::clone(&host.cancelled));
        host.faults().refuse_after = Some(0);
        host.faults().cancel_append = Some((0, AppendStop::Vacancy, Arc::clone(&host.cancelled)));
        assert_eq!(run(store.wrap_extern(wrap(29))), Err(Error::Cancelled));
        host.faults().resume_read = None;
        assert_eq!(host.cancelled.swap(false, SeqCst), !transient);
        assert_eq!(
            run(store.invoke(read, &[])).unwrap().raw(),
            [Value::I32(19)]
        );
    }
    let next = run(store.wrap_extern(wrap(29))).unwrap();
    run(store.global_set(global, Value::Ref(next.reference()))).unwrap();
    assert_eq!(
        run(store.invoke(read, &[])).unwrap().raw(),
        [Value::I32(29)]
    );
}

/// Compilation must also preserve a stop when a refused loan leaves storage intact.
#[test]
fn stopped_refusal_of_module_storage() {
    use std::sync::Arc;

    use jillclimb_wasm_host::{AppendStop, wat};

    let host = Local::default();
    let bytes = wat(include_str!(
        "cases/refusal_preserves_wrapped_references.wat"
    ));
    let parse = || willclimb::parse(&host, &bytes, willclimb::Limits::default());
    host.faults().refuse_after = Some(0);
    assert_eq!(parse().err(), Some(ParseError::Allocation));
    for transient in [true, false] {
        host.faults().resume_read = transient.then(|| Arc::clone(&host.cancelled));
        host.faults().refuse_after = Some(0);
        host.faults().cancel_append = Some((0, AppendStop::Vacancy, Arc::clone(&host.cancelled)));
        assert_eq!(parse().err(), Some(ParseError::Cancelled));
        host.faults().resume_read = None;
        assert_eq!(host.cancelled.swap(false, SeqCst), !transient);
        parse().unwrap();
    }
}

/// An interrupted first operand fill retains its charge and accepts a retry.
#[cfg(panic = "unwind")]
#[test]
fn interrupted_empty_operands() {
    use willclimb::Value;
    use willclimb_task::Operands;

    let host = Short;
    let mut task = Task::new(&host, Policy::default());
    let mut values = Operands::new(&host);
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run(values.reserve(&mut task, UNWIND_AFTER_APPEND))
    }));
    failed.unwrap_err();
    assert_eq!(values.count(), 0);
    let live = Operands::<Short>::SLOT_BYTES * UNWIND_AFTER_APPEND;
    assert_eq!((task.live(), task.spent()), (live, 0));
    run(values.push(&mut task, Value::I32(7))).unwrap();
    assert_eq!(values.pop(&task), Ok(Value::I32(7)));
    assert_eq!((task.live(), task.spent()), (live, 0));
}

/// Retiring a replaced stack cannot split storage, positions and live depth.
#[cfg(panic = "unwind")]
#[test]
fn interrupted_operand_retirement() {
    use willclimb::Value;
    use willclimb_task::Operands;

    for depth in [0, 1, 2] {
        let host = Short;
        let mut task = Task::new(&host, Policy::default());
        let mut values = Operands::new(&host);
        run(values.reserve(&mut task, UNWIND_RETIRE)).unwrap();
        values.put(&task, Value::I32(7)).unwrap();
        values.put(&task, Value::I32(9)).unwrap();
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run(values.truncate_with_room(&mut task, depth, UNWIND_RETIRE + 1))
        }));
        failed.unwrap_err();
        assert_eq!(values.count(), depth);
        assert!(values.capacity() > UNWIND_RETIRE);
        assert_eq!(
            task.live(),
            values.capacity() * Operands::<Short>::SLOT_BYTES
        );
        assert_eq!(task.spent(), if depth == 0 { UNWIND_RETIRE } else { depth });
        values.put(&task, Value::I32(3)).unwrap();
        assert_eq!(values.pop(&task), Ok(Value::I32(3)));
        if depth == 2 {
            assert_eq!(values.pop(&task), Ok(Value::I32(9)));
        }
        if depth != 0 {
            assert_eq!(values.pop(&task), Ok(Value::I32(7)));
        }
        assert_eq!(values.count(), 0);
    }
}

/// Refusing part of the locals leaves the reserved, charged stack reusable.
#[test]
fn partial_locals() {
    use willclimb::Value;
    use willclimb_task::Operands;

    let host = Short;
    let mut task = Task::new(&host, Policy::default());
    let mut values = Operands::new(&host);
    assert_eq!(
        run(values.fill(&mut task, 2, Value::I32(0))),
        Err(Error::Allocation)
    );
    assert_eq!(values.count(), 0);
    assert!(values.read_from(&task, 0).unwrap().is_empty());
    run(values.fill(&mut task, 1, Value::I32(0))).unwrap();
    assert_eq!(values.pop(&task), Ok(Value::I32(0)));
    assert_eq!(task.live(), 2 * Operands::<Short>::SLOT_BYTES);
    assert_eq!(task.spent(), 0);
}

#[test]
fn refused_label_append_preserves_the_issued_prefix() {
    use willclimb_task::{BranchLabel, Labels};

    #[derive(Clone, Copy)]
    struct Label(u32);
    impl BranchLabel for Label {}

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut labels = Labels::new(&host);
    run(labels.reserve(&mut task, 2)).unwrap();
    labels.put_label(&mut task, Label(7)).unwrap();

    host.faults().short_after_read = Some(1);
    host.faults().refuse_after = Some(0);
    let refused = labels.put_label(&mut task, Label(8));
    host.faults().short_after_read = None;
    host.faults().hide_last = None;
    host.faults().refuse_after = None;

    assert!(refused.is_err());
    assert_eq!(labels.count(), 1);
    assert_eq!(labels.target(0).unwrap().1.0, 7);

    host.faults().short_once = Some(2);
    let hidden = labels.put_label(&mut task, Label(8));
    host.faults().short_once = None;
    assert!(hidden.is_err());
    assert_eq!(labels.count(), 1);
    assert_eq!(labels.target(0).unwrap().1.0, 7);

    // A stop during issuance preserves the old target through rollback.
    stop_vacancy(&host, 2);
    assert_eq!(labels.put_label(&mut task, Label(8)), Err(Error::Cancelled));
    assert_eq!(labels.count(), 1);
    assert_eq!(labels.target(0).unwrap().1.0, 7);

    labels.put_label(&mut task, Label(8)).unwrap();
    assert_eq!(labels.pop(&task).unwrap().0, 8);
    assert_eq!(labels.pop(&task).unwrap().0, 7);
}

/// An already retired row cannot stand in for a live target on retirement.
#[test]
fn cannot_retire_a_control_twice() {
    use willclimb_task::{BranchLabel, Labels};

    #[derive(Clone, Copy)]
    struct Label;
    impl BranchLabel for Label {}

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut labels = Labels::new(&host);
    run(labels.reserve(&mut task, 4)).unwrap();
    for _ in 0..3 {
        labels.put_label(&mut task, Label).unwrap();
    }
    host.faults().next = Some(Damage::SwapFirst);
    assert_eq!(labels.retire(&task, 1), Err(Error::InvalidState));
    host.faults().next = Some(Damage::SwapFirst);
    host.faults().stale_third = true;
    host.faults().late_replay = true;
    labels.retire(&task, 2).unwrap();
    labels.put_label(&mut task, Label).unwrap();
    // Reveal the retired row only after publishing its replacement.
    labels.put_label(&mut task, Label).unwrap();
    assert_eq!(labels.retire(&task, 0), Err(Error::InvalidState));
    assert_eq!(labels.count(), 4);
    labels.at(0).unwrap();
    labels.at(1).unwrap();
}

/// A transient short view cannot strand revoked labels above the live prefix.
#[test]
fn label_retirement_checks_extent_before_revoking() {
    use willclimb_task::{BranchLabel, Labels};

    #[derive(Clone, Copy)]
    struct Label(u8);
    impl BranchLabel for Label {}

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut labels = Labels::new(&host);
    run(labels.reserve(&mut task, 3)).unwrap();
    for i in 0..3 {
        labels.put_label(&mut task, Label(i)).unwrap();
    }
    // A peer cannot consume the host loan or retire these paid labels.
    let peer = Task::new(&host, Policy::default());
    host.faults().short_read = Some((3, 0));
    assert_eq!(labels.retire(&peer, 1), Err(Error::InvalidState));
    assert_eq!(labels.pop(&peer).err(), Some(Error::InvalidState));
    assert!(host.faults().short_read.is_some());
    assert_eq!(labels.retire(&task, 1), Err(Error::InvalidState));
    assert_eq!(labels.at(2).unwrap().0, 2);

    host.faults().short_read = Some((3, 1));
    labels.retire(&task, 1).unwrap();
    host.faults().short_read = None;
    assert_eq!(labels.count(), 1);
    labels.put_label(&mut task, Label(9)).unwrap();
    assert_eq!(labels.pop(&task).unwrap().0, 9);
    assert_eq!(labels.pop(&task).unwrap().0, 0);
}

/// Reject a misplaced later callback without revoking earlier tickets.
#[test]
fn partial_revocation_keeps_earlier_callbacks() {
    use willclimb_task::{Interruptible, PendingCallbacks, RevocationError};

    #[derive(Clone, Copy)]
    struct Callback(usize);
    impl Interruptible for Callback {
        type Request = usize;
        type Ticket = usize;
        fn prepare(_index: usize, id: usize) -> Result<(Self, usize), Error> {
            Ok((Self(id), id))
        }
        fn matches(&self, _index: usize, id: &usize) -> bool {
            self.0 == *id
        }
    }

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut calls = PendingCallbacks::<_, Callback>::new(&host);
    run(calls.reserve(&mut task, 3)).unwrap();
    // The host can retain even an unacknowledged ticket at this position.
    host.faults().next = Some(Damage::HideAppend);
    assert_eq!(run(calls.issue(&mut task, 9)), Err(Error::InvalidState));
    for i in 0..3 {
        assert_eq!(run(calls.issue(&mut task, i)).unwrap(), i);
    }
    assert!(!calls.matches(&task, 0, &9).unwrap());
    host.faults().next = Some(Damage::SwapPair);
    run(calls.reserve(&mut task, 4)).unwrap();
    assert_eq!(
        calls.retire(&task, 0),
        Err(RevocationError::Stopped(Error::InvalidState))
    );
    assert!(calls.matches(&task, 0, &0).unwrap());
    assert!(!calls.matches(&task, 1, &2).unwrap());
    assert!(matches!(calls.last(&task), Err(Error::InvalidState)));

    host.faults().next = Some(Damage::SwapPair);
    run(calls.reserve(&mut task, 5)).unwrap();
    // Another task on the same host owns none of these tickets.
    let other = Task::new(&host, Policy::default());
    assert_eq!(calls.matches(&other, 1, &1), Err(Error::InvalidState));
    assert!(matches!(calls.last(&other), Err(Error::InvalidState)));
    assert_eq!(
        calls.retire(&other, 1),
        Err(RevocationError::Stopped(Error::InvalidState))
    );
    assert!(matches!(calls.last(&other), Err(Error::InvalidState)));
    // A cancelled probe cannot exchange two resumable tickets.
    cancelled_loan(&host, calls.count(), || {
        calls.retire(&task, 1).map_err(|error| {
            assert_eq!(error, RevocationError::Retry);
            Error::Cancelled
        })
    });
    assert!(calls.matches(&task, 1, &1).unwrap());
    calls.retire(&task, 1).unwrap();
    assert_eq!(calls.last(&task).unwrap().unwrap().0, 0);
    assert!(!calls.matches(&task, 1, &1).unwrap());
    calls.retire(&task, 0).unwrap();
    assert!(calls.last(&task).unwrap().is_none());
}

/// A hidden physical suffix cannot advance the issued stack depth.
#[test]
fn hidden_operand_append_remains_retryable() {
    use willclimb::Value;
    use willclimb_task::Operands;

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Operands::new(&host);
    run(stack.reserve(&mut task, 2)).unwrap();
    stack.put(&task, Value::I32(7)).unwrap();

    host.faults().short_once = Some(2);
    let hidden = stack.put(&task, Value::I32(8));
    host.faults().short_once = None;
    assert!(hidden.is_err());
    assert_eq!(stack.read_from(&task, 0).unwrap(), [Value::I32(7)]);
    stack.put(&task, Value::I32(9)).unwrap();
    assert_eq!(
        stack.read_from(&task, 0).unwrap(),
        [Value::I32(7), Value::I32(9)]
    );
}

/// The issued rows determine how much a host reservation could copy.
#[test]
fn short_registry_reservation() {
    use willclimb_task::Registry;

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut rows = Registry::new(&host);
    let first = run(rows.insert(&mut task, 7_u32)).unwrap();
    let live = task.live();
    host.faults().shift_on_length = Some(1);
    let growth = run(rows.reserve(&mut task, 2));
    host.faults().shift_on_length = None;
    assert_eq!(growth, Err(Error::InvalidState));
    host.faults().short_once = Some(1);
    assert_eq!(run(rows.reserve(&mut task, 2)), Err(Error::InvalidState));
    assert_eq!(rows.get(first), Ok(7));
    host.faults().short_once = Some(1);
    assert_eq!(run(rows.insert(&mut task, 9)), Err(Error::InvalidState));
    task.check().unwrap();
    assert_eq!(rows.capacity(), 1);
    assert_eq!(task.live(), live);
    assert_eq!(task.spent(), 0);
    assert_eq!(run(rows.insert(&mut task, 9)), Ok(1));
    assert_eq!(task.spent(), 1);
    assert_eq!(task.live(), 2 * live);
}

/// A changing view before allocation does not mean the allocation destroyed rows.
#[test]
fn short_payload_growth() {
    use jillclimb_wasm_host::wat;
    use willclimb::{Store, Value};

    const ARITY: usize = 7;
    let host = Local::default();
    let bytes = wat(include_str!("cases/short_payload_growth.wat"));
    let module = willclimb::parse(&host, &bytes, willclimb::Limits::default()).unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let tag = store.tag_entry(instance, "t").unwrap();
    let payload = [Value::I32(7); ARITY];
    let first = run(store.exception(tag, &payload)).unwrap();
    let live = store.live();
    host.faults().shift_on_length = Some(ARITY);
    let hidden = run(store.exception(tag, &payload));
    host.faults().shift_on_length = None;
    assert_eq!(hidden, Err(Error::InvalidState));
    assert_eq!(store.live(), live);
    host.faults().short_once = Some(ARITY);
    let second = run(store.exception(tag, &payload));
    assert_eq!(second, Err(Error::InvalidState));
    assert_ne!(run(store.exception(tag, &payload)).unwrap(), first);
    assert_eq!(
        store
            .exception_payload(first)
            .unwrap()
            .1
            .iter()
            .collect::<Vec<_>>(),
        payload
    );
}

/// Moving the return label over a block must not skip the following trap.
#[test]
fn moved_return_label() {
    use jillclimb_wasm_host::wat;
    use willclimb::{Limits, Store, parse};

    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/moved_return_label.wat")),
        Limits::default(),
    )
    .unwrap();
    let mut store = Store::new(&host, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let f = store.entry(instance, "f").unwrap();
    assert_eq!(
        run(store.invoke(f, &[])),
        Err(Error::Trap(Trap::Unreachable))
    );
    host.faults().next = Some(Damage::SwapPrefix);
    assert_eq!(run(store.invoke(f, &[])), Err(Error::InvalidState));
    assert!(host.faults().next.is_none());
    assert_eq!(run(store.invoke(f, &[])), Err(Error::InvalidState));
}

// Replacing a funded allocation must keep its entire charge on one task.
#[test]
fn list_growth_requires_the_funding_task() {
    let host = Local::default();
    let mut owner = Task::new(&host, Policy::default());
    let mut other = Task::new(&host, Policy::default());
    let mut rows = List::new(&host);
    run(rows.reserve(&mut owner, 3)).unwrap();
    assert_eq!(
        rows.insert_reserved(&mut other, 7_u8),
        Err(Error::InvalidState)
    );
    rows.insert_reserved(&mut owner, 7_u8).unwrap();
    assert_eq!(run(rows.reserve(&mut other, 5)), Err(Error::InvalidState));
    assert_eq!((owner.live(), other.live(), other.spent()), (3, 0, 0));
    assert_eq!(rows.capacity(), 3);
    let mut moved = owner;
    run(rows.reserve(&mut moved, 5)).unwrap();
    assert_eq!(moved.live(), 5);
    assert_eq!(rows.read().unwrap(), &[7]);
}

// Neither a relocated block nor a relocated catch may skip a guest trap.
#[test]
fn moved_inner_label() {
    use jillclimb_wasm_host::wat;
    use willclimb::{Limits, Store, parse};

    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/moved_inner_label.wat")),
        Limits::default(),
    )
    .unwrap();
    for name in ["branch", "handler"] {
        for damaged in [false, true] {
            let mut store = Store::new(&host, Policy::default());
            let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
            let warm = store.entry(instance, "warm").unwrap();
            let f = store.entry(instance, name).unwrap();
            // Grow after the two targets are live, on entry to the innermost block.
            run(store.invoke(warm, &[])).unwrap();
            if damaged {
                host.faults().next = Some(Damage::SwapPair);
                assert_eq!(run(store.invoke(f, &[])), Err(Error::InvalidState));
                assert_eq!(run(store.invoke(warm, &[])), Err(Error::InvalidState));
            } else {
                assert_eq!(
                    run(store.invoke(f, &[])),
                    Err(Error::Trap(Trap::Unreachable))
                );
                run(store.invoke(warm, &[])).unwrap();
            }
            assert!(host.faults().next.is_none());
        }
    }
}

// Exchanging parked callers cannot skip a trap and issue a host callback.
#[test]
fn moved_parked_frame() {
    use jillclimb_wasm_host::wat;
    use willclimb::{Limits, Store, parse};

    let host = Local::default();
    let module = parse(
        &host,
        &wat(include_str!("cases/moved_parked_frame.wat")),
        Limits::default(),
    )
    .unwrap();
    for damaged in [false, true] {
        let mut store = Store::new(&host, Policy::default());
        let instance = run(store.instantiate(&module, |s, _, _| s.grant_host(1))).unwrap();
        let warm = store.entry(instance, "warm").unwrap();
        let f = store.entry(instance, "f").unwrap();
        run(store.invoke(warm, &[])).unwrap();
        let expected = if damaged {
            host.faults().next = Some(Damage::SwapPair);
            Error::InvalidState
        } else {
            Error::Trap(Trap::Unreachable)
        };
        assert_eq!(run(store.begin_invoke(f, &[])).unwrap_err(), expected);
        assert!(host.faults().next.is_none());
        assert_eq!(store.suspension_depth(), 0);
    }
}

fn cancelled_loan(host: &Local, len: usize, edit: impl FnOnce() -> Result<(), Error>) {
    host.faults().cancel_read = Some((len, 0, std::sync::Arc::clone(&host.cancelled)));
    host.faults().next = Some(Damage::SwapFirst);
    assert_eq!(edit(), Err(Error::Cancelled));
    assert!(host.faults().next.take().is_some());
    host.cancelled.store(false, SeqCst);
}

// A writable frame view cannot redirect an already decoded jump.
#[test]
fn moved_writable_frame() {
    use willclimb_task::{Frame, Frames};

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut frames = Frames::new(&host);
    let first = Frame {
        pc: NonZeroUsize::MIN,
        base: 0,
        labels: 0,
        owner: 0,
    };
    let second = Frame {
        pc: NonZeroUsize::new(2).unwrap(),
        labels: 1,
        ..first
    };
    run(frames.push(&mut task, first)).unwrap();
    run(frames.push(&mut task, second)).unwrap();
    // Revocation fits in the offset forbidden by the module preamble.
    assert_eq!(size_of::<Option<Frame>>(), size_of::<Frame>());
    assert_eq!(
        frames.cursor(&mut task, second).unwrap().jump(0),
        Err(Error::InvalidState)
    );
    assert!(frames.current().unwrap() == second);
    // Cancellation during the shared probe must leave both activations in place.
    cancelled_loan(&host, 2, || frames.pop(&task, second));
    cancelled_loan(&host, 2, || frames.cursor(&mut task, second)?.jump(3));
    assert!(frames.current().unwrap() == second);

    host.faults().next = Some(Damage::SwapFirst);
    assert_eq!(
        frames.cursor(&mut task, second).unwrap().jump(3),
        Err(Error::InvalidState)
    );
    assert!(frames.current().unwrap() == first);
    host.faults().next = Some(Damage::SwapFirst);
    frames.cursor(&mut task, second).unwrap().jump(3).unwrap();
    assert_eq!(frames.current().unwrap().pc.get(), 3);
    let decoded = frames.current().unwrap();
    // Knowledge of the exact activation cannot authorize a foreign payer.
    let peer = Task::new(&host, Policy::default());
    assert_eq!(frames.pop(&peer, decoded), Err(Error::InvalidState));
    assert_eq!(frames.rewind(&task, 1, 2), Err(Error::InvalidState));
    host.faults().next = Some(Damage::SwapFirst);
    assert_eq!(frames.pop(&task, decoded), Err(Error::InvalidState));
    assert_eq!(frames.count(), 2);
    host.faults().next = Some(Damage::SwapFirst);
    frames.pop(&task, decoded).unwrap();
    assert!(frames.current().unwrap() == first);
}

/// Extending the operand stack must not let storage exchange earlier
/// constants or function arguments while preserving the current depth.
#[test]
fn moved_earlier_operand() {
    use jillclimb_wasm_host::wat;
    use willclimb::{HostValue, Store, Value};

    for (program, args) in [
        (include_str!("cases/moved_constant.wat"), &[][..]),
        (
            include_str!("cases/moved_parameter.wat"),
            &[HostValue::I32(7), HostValue::I32(9)][..],
        ),
    ] {
        let bytes = wat(program);
        for damage in [Damage::SwapPair, Damage::SwapPrefix, Damage::ReversePair] {
            let host = Local::default();
            let module = willclimb::parse(&host, &bytes, willclimb::Limits::default()).unwrap();
            let mut store = Store::new(&host, Policy::default());
            let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
            let f = store.entry(instance, "f").unwrap();
            host.faults().next = Some(damage);
            let result = run(store.invoke(f, args)).unwrap();
            assert_eq!(result.raw(), [Value::I32(7)], "{program}, {damage:?}");
            host.faults().next = None;
            assert_eq!(run(store.invoke(f, args)).unwrap().raw(), [Value::I32(7)]);
        }
    }
}

/// Empty stack growth transfers slots individually. Refusal rolls back the
/// initialized suffix while retaining the capacity already paid for.
#[test]
fn partial_operand_initialization() {
    use willclimb::Value;
    use willclimb_task::Operands;

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Operands::new(&host);
    run(stack.push(&mut task, Value::I32(99))).unwrap();
    assert_eq!(stack.pop(&task), Ok(Value::I32(99)));
    host.faults().refuse_after = Some(1);
    assert_eq!(run(stack.reserve(&mut task, 3)), Err(Error::Allocation));
    assert_eq!(stack.count(), 0);
    let paid = 3 * Operands::<Local>::SLOT_BYTES;
    assert_eq!(task.live(), paid);
    host.faults().refuse_after = None;
    let spent = task.spent();
    run(stack.reserve(&mut task, 3)).unwrap();
    assert_eq!((task.live(), task.spent()), (paid, spent));
    stack.put(&task, Value::I32(7)).unwrap();
    assert_eq!(stack.pop(&task), Ok(Value::I32(7)));
}

/// A fault in a live growth cannot retire the old stack's credit or a local.
/// A successful retry pays only the new extent, not both allocations.
#[test]
fn replace_live_operands() {
    use willclimb::Value;
    use willclimb_task::Operands;

    let unit = Operands::<Local>::SLOT_BYTES;
    let host = Local {
        capacity_bytes: unit * 4,
        ..Local::default()
    };
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Operands::new(&host);
    run(stack.push(&mut task, Value::I32(7))).unwrap();
    assert_eq!(run(stack.reserve(&mut task, 5)), Err(Error::Allocation));
    assert_eq!(
        (stack.count(), stack.capacity(), task.live(), task.spent()),
        (1, 1, unit, 1)
    );

    host.faults().hide_last = Some(4);
    assert_eq!(run(stack.reserve(&mut task, 4)), Err(Error::InvalidState));
    assert_eq!(host.faults().hide_last, None);
    assert_eq!(task.live(), unit);
    assert_eq!(stack.get(&task, 0), Ok(Value::I32(7)));

    run(stack.reserve(&mut task, 4)).unwrap();
    assert_eq!(
        (stack.count(), stack.capacity(), task.live(), task.spent()),
        (1, 4, 4 * unit, 3)
    );
    assert_eq!(stack.get(&task, 1), Err(Error::InvalidState));
    assert_eq!(stack.truncate(&task, 2), Err(Error::Argument));
    stack.put(&task, Value::I32(9)).unwrap();
    host.faults().next = Some(Damage::SwapFirst);
    assert_eq!(
        stack.set(&task, 0, Value::I32(99)),
        Err(Error::InvalidState)
    );
    assert_eq!(stack.read_from(&task, 0), Err(Error::InvalidState));
    assert_eq!(stack.pop(&task), Err(Error::InvalidState));
    assert_eq!(stack.count(), 2);
    host.faults().next = Some(Damage::SwapFirst);
    stack.set(&task, 1, Value::I32(9)).unwrap();
    assert_eq!(
        stack.read_from(&task, 0).unwrap(),
        [Value::I32(7), Value::I32(9)]
    );
}

/// Only the active payer can replace operands or move overlapping results.
#[test]
fn operand_updates_require_the_active_payer() {
    use willclimb::Value;
    use willclimb_task::Operands;

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut peer = Task::new(&host, Policy::default());
    let mut stack = Operands::new(&host);
    let values = [Value::I32(1), Value::I32(2), Value::I32(3)];
    for value in values {
        run(stack.push(&mut task, value)).unwrap();
    }
    let credit = (task.live(), task.spent());
    assert_eq!(stack.set(&peer, 0, Value::I32(0)), Err(Error::InvalidState));
    assert_eq!(run(stack.keep(&mut peer, 0, 2)), Err(Error::InvalidState));
    assert_eq!(peer.spent(), 0);
    host.cancelled.store(true, SeqCst);
    assert_eq!(stack.set(&task, 0, Value::I32(0)), Err(Error::Cancelled));
    assert_eq!(run(stack.keep(&mut task, 0, 2)), Err(Error::Cancelled));
    host.cancelled.store(false, SeqCst);
    assert_eq!((task.live(), task.spent()), credit);
    assert_eq!(stack.read_from(&task, 0).unwrap(), values);

    host.faults().next = Some(Damage::SwapFirst);
    assert_eq!(run(stack.keep(&mut task, 0, 2)), Err(Error::InvalidState));
    host.faults().next = Some(Damage::SwapFirst);
    run(stack.keep(&mut task, 0, 2)).unwrap();
    assert_eq!(
        stack.read_from(&task, 0).unwrap(),
        [Value::I32(2), Value::I32(3)]
    );
    assert_eq!(stack.put(&peer, values[0]), Err(Error::InvalidState));
    host.cancelled.store(true, SeqCst);
    assert_eq!(stack.put(&task, values[0]), Err(Error::Cancelled));
    host.cancelled.store(false, SeqCst);
    stack.put(&task, values[0]).unwrap();
    // A different task cannot inspect, pop or receive a decoder for this live prefix.
    assert_eq!(stack.get(&peer, 0), Err(Error::InvalidState));
    // A raw aggregate or exception input must pass the same checks as one operand.
    host.faults().cancel_read = Some((stack.capacity(), 0, std::sync::Arc::clone(&host.cancelled)));
    assert_eq!(stack.read_from(&peer, 0), Err(Error::InvalidState));
    assert_eq!(stack.truncate(&peer, 0), Err(Error::InvalidState));
    assert!(host.faults().cancel_read.is_some());
    assert_eq!(stack.read_from(&task, 0), Err(Error::Cancelled));
    assert!(host.faults().cancel_read.is_none());
    host.cancelled.store(false, SeqCst);
    // Normal retirement observes a stop on its extent loan before changing depth.
    host.faults().cancel_read = Some((stack.capacity(), 0, std::sync::Arc::clone(&host.cancelled)));
    assert_eq!(stack.truncate(&task, 0), Err(Error::Cancelled));
    host.cancelled.store(false, SeqCst);
    assert_eq!(stack.read_from(&task, 1).unwrap(), [values[2], values[0]]);
    assert_eq!(stack.pop(&peer), Err(Error::InvalidState));
    assert_eq!(stack.inputs(&peer).err(), Some(Error::InvalidState));
    assert_eq!(stack.pop(&task), Ok(values[0]));
    let mut inputs = stack.inputs(&task).unwrap();
    assert_eq!(inputs.take(), Ok(Value::I32(3)));
    assert_eq!(inputs.take(), Ok(Value::I32(2)));
    assert_eq!(inputs.take(), Err(Trap::InvalidState));
    assert_eq!(stack.count(), 0);
    assert_eq!((task.live(), task.spent()), (credit.0, credit.1 + 4));
}

/// Initializing a restored stack uses verification work, not saved guest fuel.
#[test]
fn restore_operand_extent() {
    use willclimb_task::Operands;

    let host = Local::default();
    let bytes = 2 * Operands::<Local>::SLOT_BYTES;
    for work in [0, 1, 2, usize::MAX] {
        let mut policy = Policy::default();
        policy.set(Resource::VerifyWork, Limit::Finite(work));
        let mut task = Task::restoring(&host, policy, 99, bytes).unwrap();
        let mut stack = Operands::new(&host);
        let result = run(stack.reserve(&mut task, 2));
        if work < 2 {
            assert_eq!(result, Err(Error::Limit(Resource::VerifyWork)));
            assert_eq!((task.live(), stack.capacity()), (0, 0));
            continue;
        }
        result.unwrap();
        assert_eq!((stack.count(), stack.capacity()), (0, 2));
        task.end_restore().unwrap();
        assert_eq!((task.live(), task.spent()), (bytes, 99));
    }
}

// A shared borrow that stops the payer cannot admit a mutable block view.
#[test]
fn stopped_block_probe() {
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut block = run(willclimb_task::Block::reserve(&mut task, 2))
        .unwrap()
        .fill(7_u8)
        .unwrap();
    block.write(&task.blocks()).unwrap()[1] = 9;
    let before = (task.live(), task.spent());
    host.faults().cancel_read = Some((2, 0, std::sync::Arc::clone(&host.cancelled)));
    host.faults().next = Some(Damage::SwapFirst);
    assert_eq!(block.write(&task.blocks()).err(), Some(Error::Cancelled));
    host.cancelled.store(false, SeqCst);
    assert_eq!(block.read(&task).unwrap(), [7, 9]);
    assert_eq!(host.faults().next.take(), Some(Damage::SwapFirst));
    block.write(&task.blocks()).unwrap()[1] = 42;
    assert_eq!(block.read(&task).unwrap(), [7, 42]);
    assert_eq!(before, (task.live(), task.spent()));
}

// Sealing a funded list cannot split a live block's charge between tasks.
#[test]
fn growth_keeps_one_payer() {
    let host = Local::default();
    for initial in [1, 0] {
        let mut owner = Task::new(&host, Policy::default());
        let mut other = Task::new(&host, Policy::default());
        let mut block = run(willclimb_task::Block::reserve(&mut owner, initial))
            .unwrap()
            .fill(7_u8)
            .unwrap()
            .publish(0_usize);
        assert!(matches!(
            block.write(&other.blocks()),
            Err(Error::InvalidState)
        ));
        assert_eq!(block.read(&other), Err(Error::InvalidState));
        let _peer = run(willclimb_task::Block::reserve(&mut other, 0))
            .unwrap()
            .fill(0_u8)
            .unwrap();
        assert!(matches!(
            block.write(&other.blocks()),
            Err(Error::InvalidState)
        ));
        host.cancelled.store(true, SeqCst);
        assert!(matches!(
            block.write(&owner.blocks()),
            Err(Error::Cancelled)
        ));
        host.cancelled.store(false, SeqCst);
        assert_eq!(block.read(&other), Err(Error::InvalidState));
        assert_eq!(block.write(&owner.blocks()).unwrap().len(), initial);
        if initial == 0 {
            let claim = run(block.grow(&mut other, 1, 9));
            assert_eq!(
                (block.count(), owner.live(), other.live(), other.spent()),
                (0, 0, 0, 0)
            );
            assert!(matches!(claim, Err(Error::InvalidState)));
            run(block.grow(&mut owner, 1, 7)).unwrap();
        }
        let foreign = run(block.grow(&mut other, 2, 9));
        assert_eq!(
            (block.count(), owner.live(), other.live(), other.spent()),
            (1, 1, 0, 0)
        );
        assert!(matches!(foreign, Err(Error::InvalidState)));
        let mut moved = owner;
        run(block.grow(&mut moved, 2, 8)).unwrap();
        assert_eq!(block.read(&moved).unwrap(), &[7, 8]);
        assert_eq!(moved.live(), 2);
    }
}

/// A displaced dead operand cannot return as a newly issued local at the
/// same depth. Reject before writing and retry after repairing the view.
#[test]
fn displaced_operand() {
    use willclimb::Value;
    use willclimb_task::Operands;

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    for fill in [false, true] {
        let mut stack = Operands::new(&host);
        run(stack.reserve(&mut task, 2)).unwrap();
        stack.put(&task, Value::I32(99)).unwrap();
        if fill {
            stack.truncate(&task, 0).unwrap();
        } else {
            assert_eq!(stack.pop(&task), Ok(Value::I32(99)));
        }
        let usage = (task.live(), task.spent());
        for expected in [Err(Error::InvalidState), Ok(())] {
            host.faults().next = Some(Damage::SwapFirst);
            let actual = if fill {
                run(stack.fill(&mut task, 1, Value::I32(7)))
            } else {
                stack.put(&task, Value::I32(7))
            };
            assert_eq!(actual, expected);
            assert_eq!(stack.count(), usize::from(expected.is_ok()));
            assert_eq!((task.live(), task.spent()), usage);
        }
        assert_eq!(stack.pop(&task), Ok(Value::I32(7)));
        run(stack.reserve(&mut task, 3)).unwrap();
        assert_eq!(task.live(), usage.0 + Operands::<Local>::SLOT_BYTES);
        assert_eq!(task.spent(), usage.1 + 2);
        stack.put(&task, Value::I32(11)).unwrap();
        assert_eq!(stack.get(&task, 0), Ok(Value::I32(11)));
    }
}

/// A replacement must not copy a displaced spare slot into the live prefix
/// and issue a second copy of its position in the new suffix.
#[test]
fn replace_only_live_positions() {
    use willclimb::Value;
    use willclimb_task::Operands;

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Operands::new(&host);
    run(stack.fill(&mut task, 2, Value::I32(99))).unwrap();
    stack.pop(&task).unwrap();
    host.faults().next = Some(Damage::SwapFirst);
    assert_eq!(stack.put(&task, Value::I32(7)), Err(Error::InvalidState));
    let usage = task.live();
    assert_eq!(run(stack.reserve(&mut task, 3)), Err(Error::InvalidState));
    assert_eq!(
        (stack.count(), stack.capacity(), task.live()),
        (1, 2, usage)
    );
    host.faults().next = Some(Damage::SwapFirst);
    stack.put(&task, Value::I32(7)).unwrap();
    run(stack.reserve(&mut task, 3)).unwrap();
    assert_eq!(stack.pop(&task), Ok(Value::I32(7)));
}

/// A resumed host view must not hide a stopped replacement or retire a live operand.
#[test]
fn stopped_operand_replacement() {
    use willclimb::Value;
    use willclimb_task::Operands;

    const TARGET: usize = 4;
    let unit = Operands::<Local>::SLOT_BYTES;
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Operands::new(&host);
    run(stack.push(&mut task, Value::I32(7))).unwrap();
    // Stop the reservation, either view of the staged slots, or the final read.
    for cut in 0..4 {
        let stop = std::sync::Arc::clone(&host.cancelled);
        host.faults().resume_read = Some(std::sync::Arc::clone(&stop));
        match cut {
            0 => host.faults().cancel_reserve = Some(stop),
            1 => host.faults().cancel_read = Some((TARGET, 0, stop)),
            2 => host.faults().cancel_write = Some((TARGET, stop)),
            _ => host.faults().cancel_read = Some((TARGET, 1, stop)),
        }
        assert_eq!(run(stack.reserve(&mut task, TARGET)), Err(Error::Cancelled));
        host.faults().resume_read = None;
        assert!(host.cancelled.swap(false, SeqCst));
        assert_eq!((stack.count(), stack.capacity(), task.live()), (1, 1, unit));
        assert_eq!(task.spent(), cut + 1);
        assert_eq!(stack.get(&task, 0), Ok(Value::I32(7)));
    }
    // Reject a replacement whose final readable view hides a slot.
    host.faults().short_read = Some((TARGET, 1));
    assert_eq!(
        run(stack.reserve(&mut task, TARGET)),
        Err(Error::InvalidState)
    );
    assert_eq!((stack.count(), stack.capacity(), task.live()), (1, 1, unit));
    assert_eq!(stack.get(&task, 0), Ok(Value::I32(7)));
    run(stack.reserve(&mut task, TARGET)).unwrap();
    assert_eq!((task.spent(), task.live()), (6, TARGET * unit));
    assert_eq!(stack.get(&task, 0), Ok(Value::I32(7)));
}

/// A bulk operation consumes its complete triple on one paid operand loan.
#[test]
fn stopped_bulk_operands() {
    use std::sync::Arc;
    use willclimb::Value;
    use willclimb_task::Operands;

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let peer = Task::new(&host, Policy::default());
    let mut stack = Operands::new(&host);
    let triple = [Value::I32(9), Value::I32(0), Value::I32(3)];
    run(stack.push(&mut task, Value::I32(42))).unwrap();
    for value in triple {
        run(stack.push(&mut task, value)).unwrap();
    }
    let before = (task.spent(), task.live());
    host.faults().resume_read = Some(Arc::clone(&host.cancelled));
    host.faults().cancel_read = Some((stack.capacity(), 0, Arc::clone(&host.cancelled)));
    assert_eq!(stack.pop_bulk(&peer), Err(Error::InvalidState));
    assert_eq!(stack.pop_bulk(&task), Err(Error::Cancelled));
    assert!(host.cancelled.swap(false, SeqCst));
    host.faults().resume_read = None;
    assert_eq!(stack.count(), 1 + triple.len());
    assert_eq!(stack.pop_bulk(&task), Ok(triple));
    assert_eq!(stack.pop_bulk(&task), Err(Error::InvalidState));
    assert_eq!(stack.pop(&task), Ok(Value::I32(42)));
    assert_eq!((task.spent(), task.live()), before);
}

/// A stopped read must not request a second, destructive operand loan.
#[test]
fn stopped_operand_probe() {
    use willclimb::Value;
    use willclimb_task::Operands;

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Operands::new(&host);
    run(stack.fill(&mut task, 2, Value::I32(7))).unwrap();
    stack.set(&task, 1, Value::I32(9)).unwrap();
    let usage = (task.spent(), task.live());
    cancelled_loan(&host, 2, || stack.set(&task, 0, Value::I32(3)));
    assert_eq!(stack.get(&task, 0), Ok(Value::I32(7)));
    assert_eq!(stack.get(&task, 1), Ok(Value::I32(9)));
    stack.set(&task, 0, Value::I32(3)).unwrap();
    assert_eq!(stack.get(&task, 0), Ok(Value::I32(3)));
    assert_eq!((task.spent(), task.live()), usage);
}

/// Cancellation by the host stops initial and replacement writes. Only
/// capacity retained by the stack stays charged and either path can retry.
#[test]
fn interrupted_operand_reservation() {
    use willclimb::Value;
    use willclimb_task::Operands;

    struct Interrupt(Local);

    impl Storage for Interrupt {
        type Buffer<T: Send + Sync> = Slots<T>;

        fn buffer<T>(&self) -> Slots<T>
        where
            T: Send + Sync,
        {
            self.0.buffer()
        }

        fn cancelled(&self) -> bool {
            self.0.faults().refuse_after == Some(0)
        }
    }

    impl Host for Interrupt {}

    for live in [false, true] {
        for writes in [1, 3] {
            let host = Interrupt(Local::default());
            let mut task = Task::new(&host, Policy::default());
            let mut stack = Operands::new(&host);
            if live {
                run(stack.push(&mut task, Value::I32(7))).unwrap();
            }
            host.0.faults().refuse_after = Some(writes);
            assert_eq!(run(stack.reserve(&mut task, 3)), Err(Error::Cancelled));
            assert_eq!(host.0.faults().refuse_after.take(), Some(0));
            assert_eq!(stack.count(), usize::from(live));
            assert_eq!(stack.capacity(), if live { 1 } else { 3 });
            assert_eq!(
                task.live(),
                stack.capacity() * Operands::<Interrupt>::SLOT_BYTES
            );
            run(stack.reserve(&mut task, 3)).unwrap();
            assert_eq!(task.live(), 3 * Operands::<Interrupt>::SLOT_BYTES);
            stack.put(&task, Value::I32(9)).unwrap();
            assert_eq!(stack.pop(&task), Ok(Value::I32(9)));
            if live {
                assert_eq!(stack.pop(&task), Ok(Value::I32(7)));
            }
        }
    }
}

/// An operand vacancy can cancel before its writer clears the stop.
#[test]
fn cancelled_operand_vacancy() {
    use willclimb::Value;
    use willclimb_task::Operands;

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Operands::new(&host);
    for capacity in [1, 2] {
        host.faults().cancel_append = Some((
            0,
            jillclimb_wasm_host::AppendStop::Vacancy,
            std::sync::Arc::clone(&host.cancelled),
        ));
        assert_eq!(
            run(stack.reserve(&mut task, capacity)),
            Err(Error::Cancelled)
        );
        assert!(host.cancelled.swap(false, SeqCst));
        assert_eq!(task.live(), Operands::<Local>::SLOT_BYTES);
        run(stack.reserve(&mut task, capacity)).unwrap();
        stack.put(&task, Value::I32(7)).unwrap();
    }
    assert_eq!(task.live(), 2 * Operands::<Local>::SLOT_BYTES);
    assert_eq!(stack.pop(&task), Ok(Value::I32(7)));
    assert_eq!(stack.pop(&task), Ok(Value::I32(7)));
}

/// Prepaid segment slots still require their active payer for publication and drop.
#[test]
fn segment_payer() {
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let peer = Task::new(&host, Policy::default());
    let mut data = willclimb_task::Registry::new(&host);
    let mut elements = willclimb_task::Registry::new(&host);
    run(data.reserve(&mut task, 2)).unwrap();
    run(elements.reserve(&mut task, 2)).unwrap();
    data.publish_data(&mut task, false).unwrap();
    elements.publish_element(&mut task, 0, false).unwrap();
    let credit = (task.live(), task.spent());
    assert_eq!(data.drop_data(&peer, 0), Err(Error::InvalidState));
    assert_eq!(elements.drop_segment(&peer, 0), Err(Error::InvalidState));
    host.cancelled.store(true, SeqCst);
    assert_eq!(data.publish_data(&mut task, false), Err(Error::Cancelled));
    assert_eq!(
        elements.publish_element(&mut task, 0, false),
        Err(Error::Cancelled)
    );
    assert_eq!(data.drop_data(&task, 0), Err(Error::Cancelled));
    assert_eq!(elements.drop_segment(&task, 0), Err(Error::Cancelled));
    assert_eq!((data.count(), elements.count()), (1, 1));
    assert_eq!(data.dropped(&task, 0), Err(Error::Cancelled));
    host.cancelled.store(false, SeqCst);
    assert!(!data.dropped(&task, 0).unwrap());
    assert_eq!(data.dropped(&peer, 0), Err(Error::InvalidState));
    // Cancellation may first become visible on the actual writable row.
    host.faults().cancel_write = Some((1, std::sync::Arc::clone(&host.cancelled)));
    let drop_data = data.drop_data(&task, 0);
    host.cancelled.store(false, SeqCst);
    host.faults().cancel_write = Some((1, std::sync::Arc::clone(&host.cancelled)));
    let drop_element = elements.drop_segment(&task, 0);
    host.cancelled.store(false, SeqCst);
    assert_eq!(
        (drop_data, drop_element),
        (Err(Error::Cancelled), Err(Error::Cancelled))
    );
    assert!(!data.dropped(&task, 0).unwrap());
    let module = willclimb::parse(
        &host,
        &jillclimb_wasm_host::wat(include_str!("cases/segment_payer.wat")),
        willclimb::Limits::default(),
    )
    .unwrap();
    let metadata = module.metadata().unwrap();
    let element = &metadata.view().elements[0];
    assert_eq!(elements.element(&task, 0, element).unwrap().len, 1);
    data.drop_data(&task, 0).unwrap();
    elements.drop_segment(&task, 0).unwrap();
    assert_eq!(elements.element(&task, 0, element).unwrap().len, 0);
    data.publish_data(&mut task, false).unwrap();
    elements.publish_element(&mut task, 0, false).unwrap();
    // A cancelled probe cannot permute the live and dropped segments.
    cancelled_loan(&host, 2, || data.drop_data(&task, 1));
    cancelled_loan(&host, 2, || elements.drop_segment(&task, 1));
    assert_eq!(elements.element(&task, 1, element).unwrap().len, 1);
    assert!(data.dropped(&task, 0).unwrap());
    assert!(!data.dropped(&task, 1).unwrap());
    assert_eq!((task.live(), task.spent()), credit);
}

/// A subsequent loan must not erase a stop selecting a passive segment.
#[test]
fn stopped_segment_selection() {
    use jillclimb_wasm_host::{Reader, Stream, wat};
    use willclimb::{Limits, Store, parse};

    const ELEMENTS: usize = 7;
    const ITEMS: usize = 8;
    const DATA: usize = 9;
    let host = Local::default();
    let source = wat(include_str!("cases/stopped_segment_selection.wat"));
    let module = parse(&host, &source, Limits::default()).unwrap();
    for (size, op) in [(ELEMENTS, "element"), (ITEMS, "element"), (DATA, "data")] {
        let mut store = Store::new(&host, Policy::default());
        let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
        let init = store.entry(instance, op).unwrap();
        let mut stream = Stream::default();
        let checkpoint = store.snapshot(&mut stream).unwrap();
        let credit = (store.spent(), store.live());
        host.faults().resume_read = Some(std::sync::Arc::clone(&host.cancelled));
        host.faults().cancel_read = Some((size, 0, std::sync::Arc::clone(&host.cancelled)));
        let stopped = run(store.invoke(init, &[])).err();
        assert!(host.faults().cancel_read.is_none());
        host.faults().resume_read = None;
        host.cancelled.store(false, SeqCst);
        assert_eq!(stopped, Some(Error::Cancelled));
        assert_eq!(
            run(store.invoke(init, &[])).err(),
            Some(Error::InvalidState)
        );

        // Cancellation is terminal for this invocation. Retry from its checkpoint.
        let mut store = run(Store::restore(
            &host,
            Policy::default(),
            &checkpoint,
            &[&module],
            &mut Reader(&stream.0),
            |_, _, _, _| None,
        ))
        .unwrap();
        assert_eq!((store.spent(), store.live()), credit);
        let instance = store.instance(instance.index()).unwrap();
        let init = store.entry(instance, op).unwrap();
        let table = store.table_entry(instance, "t").unwrap();
        let mem = store.memory_entry(instance, "m").unwrap();
        let before = store.table_get(table, 0).unwrap();
        run(store.invoke(init, &[])).unwrap();
        if size == DATA {
            assert_eq!(store.memory(mem).unwrap()[0], b'x');
        } else {
            assert_ne!(store.table_get(table, 0).unwrap(), before);
        }
    }
}

/// Cancellation while replacing every argument preserves the old caller.
#[test]
fn stopped_caller_during_growth() {
    use willclimb::Value;
    use willclimb_task::Operands;

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut values = Operands::new(&host);
    run(values.reserve(&mut task, 1)).unwrap();
    values.put(&task, Value::I32(13)).unwrap();
    let live = task.live();
    host.faults().cancel_append = Some((
        0,
        jillclimb_wasm_host::AppendStop::Vacancy,
        std::sync::Arc::clone(&host.cancelled),
    ));
    assert_eq!(
        run(values.truncate_with_room(&mut task, 0, 2)),
        Err(Error::Cancelled)
    );
    assert!(host.cancelled.swap(false, SeqCst));
    assert_eq!(values.get(&task, 0), Ok(Value::I32(13)));
    assert_eq!(task.live(), live);
    run(values.truncate_with_room(&mut task, 0, 2)).unwrap();
    values.put(&task, Value::I32(19)).unwrap();
    values.put(&task, Value::I32(21)).unwrap();
    assert_eq!(values.get(&task, 1), Ok(Value::I32(21)));
}

/// Retiring arguments into funded spare slots does not charge growth twice.
#[test]
fn funded_caller_after_refused_vacancy() {
    use willclimb::Value;
    use willclimb_task::Operands;

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut stack = Operands::new(&host);
    host.faults().cancel_append = Some((
        0,
        jillclimb_wasm_host::AppendStop::Vacancy,
        std::sync::Arc::clone(&host.cancelled),
    ));
    assert_eq!(run(stack.reserve(&mut task, 8)), Err(Error::Cancelled));
    assert!(host.cancelled.swap(false, SeqCst));
    run(stack.reserve(&mut task, 1)).unwrap();
    stack.put(&task, Value::I32(13)).unwrap();
    let before = (task.spent(), task.live());
    run(stack.truncate_with_room(&mut task, 0, 2)).unwrap();
    assert_eq!(stack.capacity(), 8);
    assert_eq!((task.spent(), task.live()), before);
}

/// Reusing funded argument slots cannot retire a stopped caller's result.
#[test]
fn stopped_caller_with_room() {
    use willclimb::Value;
    use willclimb_task::Operands;

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut values = Operands::new(&host);
    run(values.push(&mut task, Value::I32(13))).unwrap();
    let before = (task.spent(), task.live());
    host.cancelled.store(true, SeqCst);
    let result = run(values.truncate_with_room(&mut task, 0, 1));
    host.cancelled.store(false, SeqCst);
    assert_eq!(result, Err(Error::Cancelled));
    assert_eq!(values.get(&task, 0), Ok(Value::I32(13)));
    run(values.truncate_with_room(&mut task, 0, 1)).unwrap();
    values.put(&task, Value::I32(19)).unwrap();
    assert_eq!(values.get(&task, 0), Ok(Value::I32(19)));
    assert_eq!(before, (task.spent(), task.live()));
}

/// Spare capacity cannot let a cancelled task publish another entry.
#[test]
fn stopped_list_with_room() {
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut list = List::new(&host);
    run(list.reserve(&mut task, 3)).unwrap();
    run(list.push(&mut task, 17_u8)).unwrap();
    let before = (task.spent(), task.live());
    host.cancelled.store(true, SeqCst);
    // Neither cancellation nor a fresh payer may expose existing rows.
    let other = Task::new(&host, Policy::default());
    assert_eq!(list.truncate(&other, 0), Err(Error::InvalidState));
    assert_eq!(list.truncate(&task, 0), Err(Error::Cancelled));
    assert_eq!(list.edit(&other, 0), Err(Error::InvalidState));
    assert_eq!(list.write(&task), Err(Error::Cancelled));
    let push = run(list.push(&mut task, 23));
    let fill = run(list.fill(&mut task, 1, 29));
    host.cancelled.store(false, SeqCst);
    assert_eq!((push, fill), (Err(Error::Cancelled), Err(Error::Cancelled)));
    assert_eq!(list.read().unwrap(), [17]);
    assert_eq!(before, (task.spent(), task.live()));
    host.faults().cancel_fill = Some(std::sync::Arc::clone(&host.cancelled));
    let interrupted = run(list.fill(&mut task, 2, 29));
    assert!(host.cancelled.swap(false, SeqCst));
    assert_eq!(interrupted, Err(Error::Cancelled));
    assert_eq!(list.read().unwrap(), [17]);
    assert_eq!(before, (task.spent(), task.live()));
    run(list.push(&mut task, 31)).unwrap();
    run(list.fill(&mut task, 1, 37)).unwrap();
    assert_eq!(list.read().unwrap(), [17, 31, 37]);
}

/// Repair displaced labels before a cancelled append releases the last slot.
#[test]
fn control_writer_preserves_displaced_chain() {
    use jillclimb_wasm_host::AppendStop;
    use willclimb_task::{BranchLabel, Labels};

    #[derive(Clone, Copy)]
    struct Label(u32);
    impl BranchLabel for Label {}

    for (cancel, short) in [
        (true, None),
        (false, None),
        (false, Some(0)),
        (false, Some(1)),
        (false, Some(2)),
        (false, Some(3)),
    ] {
        let host = Local::default();
        let mut task = Task::new(&host, Policy::default());
        let mut labels = Labels::new(&host);
        run(labels.reserve(&mut task, 3)).unwrap();
        labels.put_label(&mut task, Label(1)).unwrap();
        labels.put_label(&mut task, Label(2)).unwrap();
        let balance = (task.live(), task.spent());
        host.faults().next = Some(Damage::RotateAppend);
        // A transient short acknowledgement must not strand the first label.
        host.faults().short_read = short.map(|skip| (3, skip));
        let expected = if cancel {
            host.faults().cancel_append =
                Some((0, AppendStop::Write, std::sync::Arc::clone(&host.cancelled)));
            Error::Cancelled
        } else {
            Error::InvalidState
        };
        assert_eq!(labels.put_label(&mut task, Label(3)), Err(expected));
        assert_eq!(host.cancelled.swap(false, SeqCst), cancel);
        host.faults().short_read = None;
        assert_eq!(labels.count(), 2);
        labels.put_label(&mut task, Label(4)).unwrap();
        for expected in [4, 2, 1] {
            assert_eq!(labels.pop(&task).unwrap().0, expected);
        }
        assert_eq!((task.live(), task.spent()), balance);
    }
    // Two short views can hide the issued suffix even from rollback.
    // Refuse reuse when the subsequent extent check discovers it.
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut labels = Labels::new(&host);
    run(labels.reserve(&mut task, 3)).unwrap();
    labels.put_label(&mut task, Label(1)).unwrap();
    labels.put_label(&mut task, Label(2)).unwrap();
    host.faults().next = Some(Damage::RotateAppend);
    host.faults().short_once = Some(3);
    host.faults().short_read = Some((3, 0));
    assert_eq!(
        labels.put_label(&mut task, Label(3)),
        Err(Error::InvalidState)
    );
    assert_eq!(task.check(), Err(Error::InvalidState));
}

/// A caught frame-writer unwind cannot publish an orphan function label.
#[cfg(panic = "unwind")]
#[test]
fn interrupted_activation() {
    use willclimb_task::{Activation, BranchLabel, Frame, Frames, Labels, Operands};

    #[derive(Clone, Copy)]
    struct Label(u32);
    impl BranchLabel for Label {}

    let host = Short;
    let mut task = Task::new(&host, Policy::default());
    let mut values = Operands::new(&host);
    let mut frames = Frames::new(&host);
    let mut labels = Labels::new(&host);
    run(labels.reserve(&mut task, UNWIND_AFTER_APPEND - 1)).unwrap();
    run(frames.reserve(&mut task, UNWIND_AFTER_APPEND)).unwrap();
    let frame = Frame {
        pc: NonZeroUsize::MIN,
        base: 0,
        labels: 0,
        owner: 0,
    };
    let entry = Activation::new(&mut task, &mut values, &mut labels, &mut frames).unwrap();
    run(entry.enter(frame, Label(7))).unwrap();
    let balance = (task.live(), task.spent());
    let next = Frame { labels: 1, ..frame };
    let entry = Activation::new(&mut task, &mut values, &mut labels, &mut frames).unwrap();
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run(entry.enter(next, Label(9)))
    }));
    failed.unwrap_err();
    assert_eq!((frames.count(), labels.count(), values.count()), (1, 1, 0));
    assert!(frames.current().unwrap() == frame);
    assert_eq!(labels.at(0).unwrap().0, 7);
    let entry = Activation::new(&mut task, &mut values, &mut labels, &mut frames).unwrap();
    run(entry.enter(next, Label(3))).unwrap();
    assert!(frames.current().unwrap() == next);
    assert_eq!(labels.at(1).unwrap().0, 3);
    assert_eq!((task.live(), task.spent()), balance);
}

/// An interrupted branch opener preserves its condition and both control positions.
#[cfg(panic = "unwind")]
#[test]
fn interrupted_opener() {
    use willclimb::Value;
    use willclimb_task::{Activation, BranchLabel, Frame, Frames, Labels, Operands};

    #[derive(Clone, Copy)]
    struct Label;
    impl BranchLabel for Label {}

    let host = Short;
    let mut task = Task::new(&host, Policy::default());
    let mut values = Operands::new(&host);
    let mut frames = Frames::new(&host);
    let mut labels = Labels::new(&host);
    run(labels.reserve(&mut task, UNWIND_AFTER_APPEND - 1)).unwrap();
    let frame = Frame {
        pc: NonZeroUsize::MIN,
        base: 0,
        labels: 0,
        owner: 0,
    };
    let entry = Activation::new(&mut task, &mut values, &mut labels, &mut frames).unwrap();
    run(entry.enter(frame, Label)).unwrap();
    run(values.fill(&mut task, 1, Value::I32(0))).unwrap();
    run(frames.reserve(&mut task, UNWIND_BEFORE_CURSOR)).unwrap();
    let balance = (task.live(), task.spent());
    let cursor = frames.cursor(&mut task, frame).unwrap();
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run(cursor.open(&mut labels, Label, 2, Some((&mut values, 3))))
    }));
    failed.unwrap_err();
    assert_eq!((frames.count(), labels.count(), values.count()), (1, 1, 1));
    assert!(frames.current().unwrap() == frame);
    let cursor = frames.cursor(&mut task, frame).unwrap();
    run(cursor.open(&mut labels, Label, 2, Some((&mut values, 3)))).unwrap();
    assert_eq!((frames.count(), labels.count(), values.count()), (1, 2, 0));
    assert_eq!(frames.current().unwrap().pc.get(), 3);
    assert_eq!((task.live(), task.spent()), balance);
}

/// A hidden failed append cannot reinstall a rejected label or program counter.
#[test]
fn control_append_retry() {
    use willclimb_task::{BranchLabel, Frame, Frames, Labels};

    #[derive(Clone, Copy)]
    struct Label(u32);
    impl BranchLabel for Label {}

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut labels = Labels::new(&host);
    run(labels.reserve(&mut task, 2)).unwrap();
    labels.put_label(&mut task, Label(1)).unwrap();
    let balance = (task.live(), task.spent());
    // Restore the displaced first label even when the writable loan cancels.
    host.faults().next = Some(Damage::SwapFirst);
    host.faults().cancel_write = Some((2, std::sync::Arc::clone(&host.cancelled)));
    assert_eq!(labels.put_label(&mut task, Label(2)), Err(Error::Cancelled));
    assert!(host.cancelled.swap(false, SeqCst));
    assert_eq!(labels.count(), 1);
    host.faults().next = Some(Damage::HideAppend);
    assert_eq!(
        labels.put_label(&mut task, Label(2)),
        Err(Error::InvalidState)
    );
    assert_eq!(labels.count(), 1);
    labels.put_label(&mut task, Label(3)).unwrap();
    assert_eq!(labels.pop(&task).unwrap().0, 3);
    assert_eq!(labels.pop(&task).unwrap().0, 1);
    assert_eq!((task.live(), task.spent()), balance);

    let mut frames = Frames::new(&host);
    let first = Frame {
        pc: NonZeroUsize::MIN,
        base: 0,
        labels: 0,
        owner: 0,
    };
    let next = Frame {
        pc: NonZeroUsize::new(2).unwrap(),
        ..first
    };
    run(frames.reserve(&mut task, 1)).unwrap();
    let balance = (task.live(), task.spent());
    host.faults().next = Some(Damage::HideAppend);
    assert_eq!(run(frames.push(&mut task, first)), Err(Error::InvalidState));
    assert_eq!(frames.count(), 0);
    run(frames.push(&mut task, next)).unwrap();
    assert!(frames.current().unwrap() == next);
    frames.pop(&task, next).unwrap();
    assert_eq!((task.live(), task.spent()), balance);

    // Frame depth belongs to the return label. A displaced bare
    // activation cannot authorize recovery at an arbitrary position.
    run(frames.reserve(&mut task, 2)).unwrap();
    run(frames.push(&mut task, first)).unwrap();
    host.faults().next = Some(Damage::SwapFirst);
    assert_eq!(run(frames.push(&mut task, next)), Err(Error::InvalidState));
    assert_eq!(task.check(), Err(Error::InvalidState));
}

/// A malformed or interrupted fill retires only its unpublished suffix.
#[test]
fn incomplete_list_fill() {
    let host = Short;
    for count in [
        SHORT_FILL,
        #[cfg(panic = "unwind")]
        UNWIND_FILL,
        LOST_PREFIX,
    ] {
        let mut task = Task::new(&host, Policy::default());
        let mut list = List::new(&host);
        run(list.reserve(&mut task, count + 1)).unwrap();
        run(list.fill(&mut task, 1, 7_u8)).unwrap();
        let paid = (task.spent(), task.live());
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run(list.fill(&mut task, count, 9))
        }));
        if count == UNWIND_FILL {
            assert!(result.is_err());
        } else {
            assert_eq!(result.unwrap(), Err(Error::InvalidState));
        }
        assert_eq!((task.spent(), task.live()), paid);
        if count == LOST_PREFIX {
            assert_eq!(task.check(), Err(Error::InvalidState));
            continue;
        }
        assert_eq!(list.read().unwrap(), &[7]);
        run(list.fill(&mut task, 1, 3)).unwrap();
        assert_eq!(list.read().unwrap(), &[7, 3]);
        assert_eq!((task.spent(), task.live()), paid);
    }
}

/// An accepted first allocation or resize keeps its owner and charge
/// even when the host interrupts the final view.
#[cfg(panic = "unwind")]
#[test]
fn interrupted_reserved_view() {
    for initialized in [0, 1] {
        let host = Short;
        let mut task = Task::new(&host, Policy::default());
        let mut list = List::new(&host);
        if initialized != 0 {
            run(list.push(&mut task, 7_u8)).unwrap();
        }
        let spent = task.spent();
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run(list.reserve(&mut task, UNWIND_RESERVED_VIEW))
        }));
        failed.unwrap_err();
        assert_eq!(task.live(), UNWIND_RESERVED_VIEW);
        assert_eq!(list.capacity(), UNWIND_RESERVED_VIEW);
        assert_eq!(task.spent(), spent + initialized);
        assert_eq!(task.check(), Err(Error::InvalidState));
        let mut fresh = Task::new(&host, Policy::default());
        assert_eq!(run(list.reserve(&mut fresh, 1)), Err(Error::InvalidState));
        assert_eq!(fresh.live(), 0);
    }
}

/// Losing a live prefix during reservation cannot leave its payer usable.
#[cfg(panic = "unwind")]
#[test]
fn interrupted_reserve() {
    let host = Short;
    let mut task = Task::new(&host, Policy::default());
    let mut list = List::new(&host);
    run(list.reserve(&mut task, 1)).unwrap();
    list.insert_reserved(&mut task, 9_u8).unwrap();
    let spent = task.spent();
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run(list.reserve(&mut task, UNWIND_RESERVE))
    }));
    failed.unwrap_err();
    assert_eq!((task.live(), task.spent() - spent), (1, 1));
    assert_eq!(task.check(), Err(Error::InvalidState));
    let mut fresh = Task::new(&host, Policy::default());
    let mut peer = List::new(&host);
    run(peer.reserve(&mut fresh, 1)).unwrap();
    assert_eq!(peer.insert_reserved(&mut fresh, 7_u8), Ok(0));
}

/// A peer cannot reorder issued wrappers during verification. Even a
/// duplicate in the inspected prefix leaves every original index intact.
#[test]
fn issued_wrapper_positions_survive_duplicate_checks() {
    use willclimb::{EqRef, WrappedId};
    use willclimb_task::{WrapperRow, Wrappers};

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut other = Task::new(&host, Policy::default());
    let mut rows = Wrappers::new(&host);
    let values = [EqRef::Array(1), EqRef::Struct(0), EqRef::Array(1)];
    run(rows.reserve(&mut task, values.len())).unwrap();
    // A stopped header cannot consume an address during suffix repair.
    stop_vacancy(&host, 1);
    assert_eq!(
        rows.insert_wrapper(&mut task, values[0]),
        Err(Error::Cancelled)
    );
    assert_eq!(rows.count(), 0);
    for (id, value) in values.into_iter().enumerate() {
        assert_eq!(rows.insert_wrapper(&mut task, value), Ok(WrappedId(id)));
    }
    let mut peer = List::<_, u8>::new(&host);
    run(peer.reserve(&mut other, 1)).unwrap();
    let balance = (task.live(), task.spent());
    // The issued wrapper order survives cancellation before duplicate checking.
    cancelled_loan(&host, values.len(), || {
        rows.distinct_prefix(&task, values.len(), |_, _| Ok(()))
            .map(|_| ())
    });
    let mut inspected = false;
    assert_eq!(
        rows.distinct_prefix(&other, values.len(), |_, _| {
            inspected = true;
            Ok(())
        }),
        Err(Error::InvalidState)
    );
    assert!(!inspected);
    assert_eq!(rows.distinct_prefix(&task, 2, |_, _| Ok(())), Ok(true));
    assert_eq!(
        rows.distinct_prefix(&task, values.len(), |_, _| Ok(())),
        Ok(false)
    );
    // An invalid prefix cannot trigger the inspector.
    assert_eq!(
        rows.distinct_prefix(&task, values.len() + 1, |_, _| {
            inspected = true;
            Ok(())
        }),
        Err(Error::InvalidState)
    );
    assert!(!inspected);
    // Lending the slice or inspecting a row can stop the issuing payer.
    host.faults().cancel_write = Some((values.len(), std::sync::Arc::clone(&host.cancelled)));
    let mut calls = 0;
    let mut inspect = |_, _| {
        calls += 1;
        host.cancelled.store(true, SeqCst);
        Ok(())
    };
    assert_eq!(
        rows.distinct_prefix(&task, values.len(), &mut inspect),
        Err(Error::Cancelled)
    );
    host.cancelled.store(false, SeqCst);
    assert_eq!(
        rows.distinct_prefix(&task, values.len(), inspect),
        Err(Error::Cancelled)
    );
    assert_eq!(calls, 1);
    host.cancelled.store(false, SeqCst);
    assert_eq!(rows.distinct_prefix(&task, 2, |_, _| Ok(())), Ok(true));
    assert!(matches!(rows.read(&other), Err(Error::InvalidState)));
    for (id, row) in rows.read(&task).unwrap().iter().enumerate() {
        assert_eq!(WrapperRow::at(row.value(), id), Ok(values[id]));
    }
    assert_eq!((task.live(), task.spent()), balance);
}

/// A retained rejected wrapper can occupy the same address as its replacement.
#[test]
fn rejected_wrapper() {
    use willclimb::{EqRef, I31, WrappedId};
    use willclimb_task::{WrapperRow, Wrappers};

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut rows = Wrappers::new(&host);
    run(rows.reserve(&mut task, 1)).unwrap();
    let first = EqRef::I31(I31::from_i32(17));
    assert_eq!(rows.insert_wrapper(&mut task, first), Ok(WrappedId(0)));
    let balance = (task.spent(), task.live());
    host.faults().capture = 1;
    rows.reject_imports(&task, 0).unwrap();
    let value = EqRef::I31(I31::from_i32(23));
    assert_eq!(rows.insert_wrapper(&mut task, value), Ok(WrappedId(0)));
    let read = || WrapperRow::at(rows.read(&task)?.first().unwrap().value(), 0);
    assert_eq!(read(), Ok(value));
    host.faults().show_revoked = true;
    assert_eq!(read(), Err(Error::InvalidState));
    host.faults().show_revoked = false;
    assert_eq!(read(), Ok(value));
    assert_eq!((task.spent(), task.live()), balance);
}

/// A read can stop cleanup before the cut or while confirming its extent.
/// Every counted position must remain live and the remaining cut retryable.
#[test]
fn stopped_wrapper_cut() {
    use willclimb::{EqRef, I31};
    use willclimb_task::{WrapperRow, Wrappers};

    for (extent, skip) in [(2, 0), (2, 1), (1, 0)] {
        let host = Local::default();
        let mut task = Task::new(&host, Policy::default());
        let mut rows = Wrappers::new(&host);
        let refs = [17, 23].map(|n| EqRef::I31(I31::from_i32(n)));
        run(rows.reserve(&mut task, refs.len())).unwrap();
        for value in refs {
            rows.insert_wrapper(&mut task, value).unwrap();
        }
        host.faults().cancel_read = Some((extent, skip, std::sync::Arc::clone(&host.cancelled)));
        let result = rows.reject_imports(&task, 1);
        let stopped = host.faults().cancel_read.take().is_none();
        assert!(stopped || skip > 0);
        assert_eq!(host.cancelled.swap(false, SeqCst), stopped);
        assert_eq!(
            result,
            if stopped {
                Err(Error::Cancelled)
            } else {
                Ok(())
            }
        );
        assert!((1..=2).contains(&rows.count()));
        for (id, row) in rows.read(&task).unwrap().iter().enumerate() {
            assert_eq!(WrapperRow::at(row.value(), id), Ok(refs[id]));
        }
        rows.reject_imports(&task, 1).unwrap();
        assert_eq!(rows.count(), 1);
    }
}

/// Every order of these five rows, including duplicates, must agree with
/// pairwise identity checks and leave all issued positions unchanged.
#[test]
fn wrapper_prefix_permutations() {
    use willclimb::{EqRef, I31, WrappedId};
    use willclimb_task::{WrapperRow, Wrappers};

    let keys = [
        EqRef::Array(0),
        EqRef::Array(1),
        EqRef::Struct(0),
        EqRef::Struct(1),
        EqRef::I31(I31::from_i32(0)),
    ];
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut rows = Wrappers::new(&host);
    run(rows.reserve(&mut task, keys.len())).unwrap();
    for mut code in 0..keys.len().pow(u32::try_from(keys.len()).unwrap()) {
        let values = keys.map(|_| {
            let key = keys[code % keys.len()];
            code /= keys.len();
            key
        });
        for (id, value) in values.into_iter().enumerate() {
            assert_eq!(rows.insert_wrapper(&mut task, value), Ok(WrappedId(id)));
        }
        for len in 0..=values.len() {
            let distinct = (0..len).all(|i| !values[..i].contains(&values[i]));
            assert_eq!(
                rows.distinct_prefix(&task, len, |_, _| Ok(())),
                Ok(distinct)
            );
            for (id, row) in rows.read(&task).unwrap().iter().enumerate() {
                assert_eq!(WrapperRow::at(row.value(), id), Ok(values[id]));
            }
        }
        rows.reject_imports(&task, 0).unwrap();
    }
}

/// Replacing the readable extent during a write cannot discard the old prefix.
#[test]
fn staged_growth_publishes_the_written_allocation() {
    let host = Short;
    let mut task = Task::new(&host, Policy::default());
    let mut block = run(willclimb_task::Block::reserve(&mut task, 1))
        .unwrap()
        .fill(7_u8)
        .unwrap();
    let outcome = run(block.grow(&mut task, STALE_REPLACEMENT, 9));
    assert_eq!(block.read(&task).unwrap()[0], 7);
    assert!(matches!(outcome, Err(Error::InvalidState)));
    assert_eq!((task.live(), task.spent()), (1, STALE_REPLACEMENT));
    run(block.grow(&mut task, 6, 9)).unwrap();
    assert_eq!(block.read(&task).unwrap(), &[7, 9, 9, 9, 9, 9]);
}

/// Decoded bytes must remain readable before the initial balance commits.
#[test]
fn decode_publishes_the_written_allocation() {
    let host = Short;
    let mut task = Task::new(&host, Policy::default());
    let block = run(willclimb_task::Block::reserve(&mut task, STALE_REPLACEMENT))
        .unwrap()
        .initialize(0_u8)
        .unwrap();
    let outcome = block.decode(|| Ok::<_, Error>(7));
    assert!(matches!(outcome, Err(Error::InvalidState)));
    assert_eq!(task.live(), 0);
}

#[test]
fn incomplete_initial_block_leaves_no_charge() {
    let host = Short;
    let mut task = Task::new(&host, Policy::default());
    let outcome = run(willclimb_task::Block::reserve(
        &mut task,
        SHIFTED_REPLACEMENT,
    ))
    .unwrap()
    .fill(7_u8);
    assert!(matches!(outcome, Err(Error::InvalidState)));
    assert_eq!(task.live(), 0);
}

#[test]
fn committing_initial_block_requires_complete_decode() {
    use willclimb_task::Block;
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let pending = run(Block::reserve(&mut task, 1))
        .unwrap()
        .initialize(7_u8)
        .unwrap();
    drop(pending);
    assert_eq!(task.live(), 0);
    // One decoded slot cannot commit a two-slot allocation.
    let staged = run(Block::reserve(&mut task, 2))
        .unwrap()
        .initialize(7_u8)
        .unwrap();
    let mut first = Some(8);
    let result = staged.decode(|| first.take().ok_or(Error::InvalidState));
    assert!(first.is_none());
    assert!(matches!(result, Err(Error::InvalidState)));
    assert_eq!(task.live(), 0);
    // The next decoder call must not clear an earlier stop.
    let staged = run(Block::reserve(&mut task, 2))
        .unwrap()
        .initialize(7_u8)
        .unwrap();
    let result = staged.decode(|| {
        host.cancelled.fetch_xor(true, SeqCst);
        Ok::<_, Error>(7)
    });
    assert!(matches!(result, Err(Error::Cancelled)));
    assert_eq!(task.live(), 0);
    host.cancelled.store(false, SeqCst);
    let block = run(Block::reserve(&mut task, 1))
        .unwrap()
        .fill(7_u8)
        .unwrap();
    assert_eq!(block.read(&task).unwrap(), &[7]);
    assert_eq!((task.live(), task.spent()), (1, 0));
}

/// Decoder cleanup must finish before the block charge becomes permanent.
#[test]
fn decoder_cleanup_precedes_publication() {
    use willclimb_task::Block;

    struct Stop<'a>(&'a AtomicBool, bool);

    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            assert!(!self.1, "interrupted decoder cleanup");
            self.0.store(true, SeqCst);
        }
    }

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    for unwind in [false, true] {
        let staged = run(Block::reserve(&mut task, 2))
            .unwrap()
            .initialize(7_u8)
            .unwrap();
        let stop = Stop(&host.cancelled, unwind);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            staged.decode(move || {
                let _guard = &stop;
                Ok::<_, Error>(3)
            })
        }));
        if unwind {
            assert!(result.is_err());
        } else {
            assert!(matches!(result, Ok(Err(Error::Cancelled))));
        }
        assert_eq!((task.live(), task.spent()), (0, 0));
        host.cancelled.store(false, SeqCst);
    }
    let block = run(Block::reserve(&mut task, 2))
        .unwrap()
        .fill(8_u8)
        .unwrap();
    assert_eq!(block.read(&task).unwrap(), &[8, 8]);
    assert_eq!(task.live(), 2);
}

/// A short or long source cannot leave provisional cells or commit a charge.
#[test]
fn saved_blocks_require_an_exact_extent() {
    use willclimb_task::Block;

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    for source in [&[1][..], &[1, 2, 3]] {
        let pending = run(Block::reserve(&mut task, 2))
            .unwrap()
            .initialize(0_u8)
            .unwrap();
        assert!(matches!(pending.copy(source), Err(Error::InvalidState)));
        assert_eq!((task.live(), task.spent()), (0, 0));
    }
    let block = run(Block::reserve(&mut task, 2))
        .unwrap()
        .initialize(0_u8)
        .unwrap()
        .copy(&[2, 1])
        .unwrap();
    assert_eq!(block.read(&task).unwrap(), &[2, 1]);
    assert_eq!((task.live(), task.spent()), (2, 0));
}

/// A request to stage must not resume growth after a cancelled reservation.
#[test]
fn stopped_growth_fallback() {
    stopped_reservation(|host| {
        host.faults().resume_read = Some(std::sync::Arc::clone(&host.cancelled));
        host.faults().cancel_reserve = Some(std::sync::Arc::clone(&host.cancelled));
    });
}

/// Refusal cannot hide a stop behind the required prefix integrity probe.
#[test]
fn stopped_growth_refusal() {
    stopped_reservation(|host| {
        host.faults().resume_read = Some(std::sync::Arc::clone(&host.cancelled));
        host.faults().reject_reserve = Some((false, std::sync::Arc::clone(&host.cancelled)));
    });
}

/// Retiring a refused replacement may clear the reservation's stop.
#[test]
fn stopped_replacement_refusal() {
    stopped_reservation(|host| {
        host.tracking
            .resume_drop
            .set(std::sync::Arc::clone(&host.cancelled))
            .unwrap();
        host.faults().reject_reserve = Some((true, std::sync::Arc::clone(&host.cancelled)));
    });
}

fn stopped_reservation(arm: impl FnOnce(&Local)) {
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut block = run(willclimb_task::Block::reserve(&mut task, 1))
        .unwrap()
        .fill(42_u8)
        .unwrap();
    arm(&host);
    let result = run(block.grow(&mut task, 2, 0));
    assert_eq!(result.map(|_| block.count()), Err(Error::Cancelled));
    host.cancelled.store(false, SeqCst);
    assert_eq!(block.read(&task).unwrap(), &[42]);
    assert_eq!((block.count(), task.live(), task.spent()), (1, 1, 1));
    run(block.grow(&mut task, 2, 0)).unwrap();
    assert_eq!(block.read(&task).unwrap(), &[42, 0]);
    assert_eq!((block.count(), task.live(), task.spent()), (2, 2, 3));
}

/// After a cancelled replacement fill, no prefix probe may clear the stop.
#[test]
fn stopped_replacement_fill() {
    use std::sync::Arc;

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut block = run(willclimb_task::Block::reserve(&mut task, 1))
        .unwrap()
        .fill(42_u8)
        .unwrap();
    host.faults().resume_read = Some(Arc::clone(&host.cancelled));
    host.faults().cancel_fill = Some(Arc::clone(&host.cancelled));
    let result = run(block.grow(&mut task, 2, 0));
    assert_eq!(result.map(|_| block.count()), Err(Error::Cancelled));
    assert!(host.cancelled.swap(false, SeqCst));
    assert_eq!(block.read(&task).unwrap(), &[42]);
    assert_eq!((block.count(), task.live(), task.spent()), (1, 1, 2));
    run(block.grow(&mut task, 2, 0)).unwrap();
    assert_eq!(block.read(&task).unwrap(), &[42, 0]);
    assert_eq!((block.count(), task.live(), task.spent()), (2, 2, 4));
}

/// A short view after in-place growth must not lend the paid prefix to
/// a host writer that could exchange it with the about-to-be-removed suffix.
#[test]
fn short_growth_preserves_prefix() {
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut block = run(willclimb_task::Block::reserve(&mut task, 1))
        .unwrap()
        .fill(42_u8)
        .unwrap();
    host.faults().short_once = Some(2);
    host.faults().next = Some(Damage::SwapFirst);
    assert!(matches!(
        run(block.grow(&mut task, 2, 0)),
        Err(Error::InvalidState)
    ));
    assert_eq!(block.read(&task).unwrap(), &[42]);
    assert_eq!(host.faults().next.take(), Some(Damage::SwapFirst));
    assert_eq!((block.count(), task.live(), task.spent()), (1, 1, 2));
    // A full but cancelled view cannot authorize a prefix/suffix swap.
    cancelled_loan(&host, 2, || run(block.grow(&mut task, 2, 0)).map(|_| ()));
    assert_eq!(block.read(&task).unwrap(), &[42]);
    assert_eq!((block.count(), task.live(), task.spent()), (1, 1, 4));
    // A successful suffix writer also needs no mutable borrow of the prefix.
    host.faults().next = Some(Damage::SwapFirst);
    run(block.grow(&mut task, 2, 0)).unwrap();
    assert_eq!(block.read(&task).unwrap(), &[42, 0]);
    assert_eq!((block.count(), task.live(), task.spent()), (2, 2, 6));
}

/// A cancelled staged loan cannot call a second host writer or the decoder.
#[test]
fn stopped_staged_probe() {
    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let pending = run(willclimb_task::Block::reserve(&mut task, 2))
        .unwrap()
        .initialize(17_u8)
        .unwrap();
    host.faults().cancel_read = Some((2, 0, std::sync::Arc::clone(&host.cancelled)));
    host.faults().hide_last = Some(2);
    let mut decoded = false;
    let result = pending.decode(|| {
        decoded = true;
        Ok::<_, Error>(17)
    });
    assert!(host.cancelled.swap(false, SeqCst));
    assert!(matches!(result, Err(Error::Cancelled)));
    assert!(!decoded);
    assert_eq!(host.faults().hide_last.take(), Some(2));
    assert_eq!((task.spent(), task.live()), (0, 0));
    let retry = run(willclimb_task::Block::reserve(&mut task, 2))
        .unwrap()
        .fill(19_u8)
        .unwrap();
    assert_eq!(retry.read(&task).unwrap(), [19, 19]);
}

// Skip the writer acknowledgement and stop on the following loan.
fn stop_vacancy(host: &Local, len: usize) {
    host.faults().cancel_read = Some((len, 1, std::sync::Arc::clone(&host.cancelled)));
    host.faults().resume_write = Some(std::sync::Arc::clone(&host.cancelled));
}

/// Repair may clear a shared view's stop, but cannot issue a new record.
#[test]
fn stopped_record_vacancy() {
    use willclimb::Value;
    use willclimb_task::{RecordExtent, RecordHeader, Records};

    struct Row;
    impl RecordHeader for Row {
        type Metadata = ();
        type Cell = Value;

        fn from_parts(_: (), _: willclimb::module::Span) -> Self {
            Self
        }
    }

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut records = Records::<_, Row>::new(&host);
    run(records.reserve(&mut task, 2, RecordExtent::Rows)).unwrap();
    run(records.reserve(&mut task, 3, RecordExtent::Cells)).unwrap();
    let balance = (task.live(), task.spent());
    let append = |rows: &mut Records<Local, Row>, payer: &mut Task<'_, Local>, n, value| {
        payer
            .record(rows, n, |_, _| Ok::<_, Error>(Value::I32(value)), ())
            .map(|(id, _)| id)
    };
    assert_eq!(append(&mut records, &mut task, 2, 7), Ok(0));
    stop_vacancy(&host, 3);
    assert_eq!(append(&mut records, &mut task, 1, 9), Err(Error::Cancelled));
    assert_eq!(records.rows().count(), 1);
    assert_eq!(records.cells(&task).unwrap(), [Value::I32(7); 2]);
    assert_eq!(append(&mut records, &mut task, 1, 13), Ok(1));
    assert_eq!(records.cell(&task, 2), Ok(Value::I32(13)));
    assert_eq!((task.live(), task.spent()), balance);
}

/// The initial extent probe cannot clear a stop and publish cancelled storage.
#[test]
fn stopped_initial_reservation() {
    use std::sync::Arc;
    use willclimb_task::Block;

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    host.faults().resume_read = Some(Arc::clone(&host.cancelled));
    host.faults().cancel_reserve = Some(Arc::clone(&host.cancelled));
    let result = run(Block::reserve(&mut task, 1)).and_then(|b| b.fill(7_u8));
    assert_eq!(result.err(), Some(Error::Cancelled));
    assert_eq!((task.live(), task.spent()), (0, 0));
    assert!(host.cancelled.swap(false, SeqCst));
    let block = run(Block::reserve(&mut task, 1))
        .unwrap()
        .fill(7_u8)
        .unwrap();
    assert_eq!(block.read(&task).unwrap(), &[7]);
    assert_eq!((task.live(), task.spent()), (1, 0));
}

/// A stopped fill must not hand a caller a block it can finish after reset.
#[test]
fn stopped_initial_fill() {
    use std::sync::Arc;
    use willclimb_task::Block;

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    host.faults().cancel_fill = Some(Arc::clone(&host.cancelled));
    let initial = run(Block::reserve(&mut task, 1)).unwrap();
    let filled = initial.initialize(42_u8);
    assert!(host.cancelled.swap(false, SeqCst));
    assert_eq!(filled.err(), Some(Error::Cancelled));
    assert_eq!((task.live(), task.spent()), (0, 0));
}

/// A later extent probe cannot clear cancellation of a reservation or bulk fill.
#[test]
fn interrupted_list_extent() {
    use std::sync::Arc;

    let host = Local::default();
    let mut task = Task::new(&host, Policy::default());
    let mut list = List::new(&host);
    run(list.reserve(&mut task, 3)).unwrap();
    run(list.push(&mut task, 17_u8)).unwrap();
    let before = (task.spent(), task.live());
    host.faults().resume_read = Some(Arc::clone(&host.cancelled));

    host.faults().cancel_fill = Some(Arc::clone(&host.cancelled));
    assert_eq!(run(list.fill(&mut task, 2, 29)), Err(Error::Cancelled));
    host.faults().cancel_read = Some((1, 0, Arc::clone(&host.cancelled)));
    assert_eq!(run(list.room(&mut task, 3)), Err(Error::Cancelled));
    host.cancelled.store(true, SeqCst);
    assert_eq!(run(list.reserve(&mut task, 4)), Err(Error::Cancelled));
    host.cancelled.store(false, SeqCst);

    assert_eq!(before, (task.spent(), task.live()));
    assert_eq!(list.read().unwrap(), [17]);
    run(list.fill(&mut task, 3, 31)).unwrap();
    assert_eq!(list.read().unwrap(), [17, 31, 31, 31]);
}

/// An accepted reservation stays charged even when its host stops the payer.
#[test]
fn interrupted_capacity_change() {
    use std::sync::Arc;

    for accepted in [false, true] {
        let host = Local::default();
        let mut task = Task::new(&host, Policy::default());
        let mut list = List::new(&host);
        run(list.push(&mut task, 17_u8)).unwrap();
        host.faults().resume_read = Some(Arc::clone(&host.cancelled));
        if accepted {
            host.faults().cancel_reserve = Some(Arc::clone(&host.cancelled));
        } else {
            host.faults().reject_reserve = Some((false, Arc::clone(&host.cancelled)));
        }
        assert_eq!(run(list.push(&mut task, 29)), Err(Error::Cancelled));
        let capacity = if accepted { 2 } else { 1 };
        assert_eq!((task.live(), list.capacity()), (capacity, capacity));
        assert_eq!(task.spent(), 1);
        assert_eq!(list.read().unwrap(), [17]);
        run(list.push(&mut task, 31)).unwrap();
        assert_eq!(task.spent(), if accepted { 1 } else { 2 });
        assert_eq!(list.read().unwrap(), [17, 31]);
    }
}

/// An empty prefix cannot authorize writing a different reserved allocation.
#[test]
fn rejected_suffix_stays_untouched() {
    let mut buffer = One(Vec::new(), 0, Some(Box::new(42_u8)), None);
    let grant = willclimb::VacantSuffix::request(&mut buffer, FOREIGN_SUFFIX)
        .unwrap()
        .unwrap();
    assert!(grant.fill(0..FOREIGN_SUFFIX, 0).is_none());
    assert!(buffer.0.is_empty());
    assert_eq!(buffer.3.as_ref().unwrap().0, [42; FOREIGN_SUFFIX]);
}

/// Identical wrapper ordinals and values in different stores still belong
/// to different payers. A stopped writer may undo only its own insertion.
#[test]
fn abort_issuing_wrapper() {
    let host = Local::default();
    let mut first = Task::new(&host, Policy::default());
    let mut second = Task::new(&host, Policy::default());
    let mut one = willclimb_task::Wrappers::new(&host);
    let mut two = willclimb_task::Wrappers::new(&host);
    run(one.reserve(&mut first, 1)).unwrap();
    run(two.reserve(&mut second, 1)).unwrap();
    let value = willclimb::EqRef::Array(0);
    let old = one.issue_wrapper(&mut first, value).unwrap();
    let issued = two.issue_wrapper(&mut second, value).unwrap();
    assert_eq!(old.id(), issued.id());
    host.cancelled.store(true, SeqCst);
    assert_eq!(
        two.abort_wrapper(&mut second, old),
        Err(Error::InvalidState)
    );
    assert_eq!(two.count(), 1);
    two.abort_wrapper(&mut second, issued).unwrap();
    assert_eq!(one.count(), 1);
    assert_eq!(two.count(), 0);
    host.cancelled.store(false, SeqCst);
    assert_eq!(
        two.insert_wrapper(&mut second, value),
        Ok(willclimb::WrappedId(0))
    );
    // Even one ledger can pay for two histories with the same last row.
    let mut same = willclimb_task::Wrappers::new(&host);
    run(same.reserve(&mut first, 1)).unwrap();
    let wrong = same.issue_wrapper(&mut first, value).unwrap();
    assert_eq!(
        one.abort_wrapper(&mut first, wrong),
        Err(Error::InvalidState)
    );
    same.reject_imports(&first, 0).unwrap();
    let stale = same.issue_wrapper(&mut first, value).unwrap();
    same.reject_imports(&first, 0).unwrap();
    let fresh = same.issue_wrapper(&mut first, value).unwrap();
    assert_eq!(stale.id(), fresh.id());
    assert_eq!(
        same.abort_wrapper(&mut first, stale),
        Err(Error::InvalidState)
    );
    same.abort_wrapper(&mut first, fresh).unwrap();
    assert_eq!((one.count(), same.count()), (1, 0));
}
