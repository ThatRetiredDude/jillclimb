//! Fault injection at all asynchronous storage services and every codec read.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::error::Error;
use std::fmt;
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::thread;

use jillclimb::{
    Budget, CacheError, CacheReader, CacheRecord, Cancellation, CodeHost, CompileOptions, Fault,
    ImageHost, Limit, PatternHost, PatternSlot, Policy, Program, Resource, VerificationHost,
    VerificationSlot, compile, export_cache, import_cache, live,
};
use jillclimb_cache::import_with_budget;
use jillclimb_host::{Local, run};

const SOURCE: &str = include_str!("storage_cases/source.js");

#[derive(Default)]
struct Storage {
    action: Mutex<Option<(Request, Action)>>,
    cancelled: AtomicBool,
    shift_code: Arc<AtomicBool>,
    rewrite: bool,
    live: Arc<AtomicUsize>,
    calls: AtomicUsize,
    pattern_slots: AtomicUsize,
}

impl Storage {
    async fn request<T>(&self, kind: Request, count: usize) -> Result<Buffer<T>, Injected>
    where
        T: Default,
    {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let action = self.action.lock().unwrap().filter(|&(k, _)| k == kind);
        let count = match action {
            Some((_, Action::Refuse)) => return Err(Injected::Host(kind)),
            Some((_, Action::Short)) => count - 1,
            Some((_, Action::Long)) => count + 1,
            None | Some((_, Action::Pending)) => count,
        };
        let code = kind == Request::Code;
        let slots =
            jillclimb_host::storage(count + usize::from(code)).map_err(|_| Injected::Host(kind))?;
        self.live.fetch_add(1, Ordering::Relaxed);
        let buffer = Buffer {
            slots,
            count,
            shift: code.then(|| Arc::clone(&self.shift_code)),
            written: false,
            rewrite: code && self.rewrite,
            live: Arc::clone(&self.live),
        };
        // A partially fulfilled request must release its allocation even
        // if the importer never receives a completed buffer.
        poll_fn(|_| {
            if *self.action.lock().unwrap() == Some((kind, Action::Pending)) {
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
        Ok(buffer)
    }

    fn check_cleanup(&self, budget: &Budget) {
        assert_eq!(self.live.load(Ordering::Relaxed), 0);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
}

impl Cancellation for Storage {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

impl PatternHost for Storage {
    type Error = Injected;
    type PatternBuffer = Buffer<PatternSlot>;

    async fn regexp_pattern(&self, count: usize) -> Result<Self::PatternBuffer, Self::Error> {
        // Only the image remains live after control-flow verification.
        assert_eq!(self.live.load(Ordering::Relaxed), 1);
        self.pattern_slots.store(count, Ordering::Relaxed);
        self.request(Request::Pattern, count).await
    }
}

impl ImageHost for Storage {
    type Error = Injected;
    type BytecodeBuffer = Buffer<u8>;
    async fn bytecode_buffer(&self, count: usize) -> Result<Self::BytecodeBuffer, Self::Error> {
        self.request(Request::Code, count).await
    }
}

impl VerificationHost for Storage {
    type Error = Injected;
    type VerificationSlots = Buffer<VerificationSlot>;

    async fn verification_slots(
        &self,
        count: usize,
    ) -> Result<Self::VerificationSlots, Self::Error> {
        self.request(Request::Verifier, count).await
    }
}

struct Buffer<T> {
    slots: Vec<T>,
    count: usize,
    shift: Option<Arc<AtomicBool>>,
    written: bool,
    rewrite: bool,
    live: Arc<AtomicUsize>,
}

impl<T> AsRef<[T]> for Buffer<T> {
    fn as_ref(&self) -> &[T] {
        if self.written
            && let Some(shift) = &self.shift
            && shift.load(Ordering::Relaxed)
        {
            return &self.slots[1..];
        }
        &self.slots[..self.count]
    }
}

impl<T: Default> AsMut<[T]> for Buffer<T> {
    fn as_mut(&mut self) -> &mut [T] {
        if self.written && self.rewrite {
            self.slots[0] = T::default();
        }
        self.written = true;
        &mut self.slots[..self.count]
    }
}

impl<T> Drop for Buffer<T> {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Request {
    Code,
    Verifier,
    Pattern,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Action {
    Refuse,
    Short,
    Long,
    Pending,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Stop {
    Cancel,
    Drop,
    Resume,
}

#[derive(Debug, Eq, PartialEq)]
enum Injected {
    Host(Request),
    Codec(usize),
}

impl fmt::Display for Injected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl Error for Injected {}

struct Reader<'a, R> {
    source: R,
    host: &'a Storage,
    reads: usize,
    stop: usize,
    cancel: bool,
}

impl<R: CacheReader<Error = Fault<Infallible>>> CacheReader for Reader<'_, R> {
    type Error = Injected;

    fn next_record(&mut self) -> Result<Option<CacheRecord<'_>>, Self::Error> {
        if self.reads == self.stop {
            self.host.cancelled.store(self.cancel, Ordering::Relaxed);
            return Err(Injected::Codec(self.stop));
        }
        self.reads += 1;
        Ok(self.source.next_record().unwrap())
    }
}

fn program() -> Program<Vec<u8>> {
    run(compile(
        &Local,
        SOURCE,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap()
}

fn retry(host: &Storage, budget: &mut Budget, original: &Program<Vec<u8>>) {
    *host.action.lock().unwrap() = None;
    let before = host.calls.load(Ordering::Relaxed);
    let imported = run(import_with_budget(
        host,
        budget,
        SOURCE,
        original.options(),
        &mut export_cache(original),
    ))
    .unwrap();
    assert_eq!(host.calls.load(Ordering::Relaxed) - before, 3);
    assert_eq!(host.live.load(Ordering::Relaxed), 1);
    assert_eq!(imported.source(), original.source());
    let bytes = imported.byte_len();
    assert_eq!(bytes, original.byte_len());
    assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    drop(imported);
    budget
        .release::<Infallible>(live::MemoryBytes, bytes)
        .unwrap();
    host.check_cleanup(budget);
}

/// Refusal and incorrect lengths at any service release all storage.
/// The same meter can then retry without losing cumulative charges.
#[test]
fn storage_failures() {
    let original = program();
    for policy in [Policy::default(), Policy::permissive()] {
        for kind in [Request::Code, Request::Verifier, Request::Pattern] {
            for action in [Action::Refuse, Action::Short, Action::Long] {
                let host = Storage::default();
                *host.action.lock().unwrap() = Some((kind, action));
                let mut budget = Budget::new(&policy);
                let result = run(import_with_budget(
                    &host,
                    &mut budget,
                    SOURCE,
                    original.options(),
                    &mut export_cache(&original),
                ));
                let expected = if action == Action::Refuse {
                    Fault::Host(Injected::Host(kind))
                } else {
                    Fault::Capacity
                };
                let error = result.err().unwrap();
                let fault = error.source().unwrap();
                assert_eq!(fault.downcast_ref(), Some(&expected));
                if action == Action::Refuse {
                    assert!(
                        !error
                            .to_string()
                            .contains(&Injected::Host(kind).to_string())
                    );
                    assert_eq!(
                        fault.source().unwrap().downcast_ref(),
                        Some(&Injected::Host(kind))
                    );
                }
                assert_eq!(error, CacheError::Fault(expected));
                host.check_cleanup(&budget);
                let charged = budget.used(Resource::VerifyWork);
                retry(&host, &mut budget, &original);
                assert_eq!(
                    budget.used(Resource::VerifyWork),
                    charged + 1 + SOURCE.len() + original.verify_work()
                );
            }
        }
    }
}

/// Import can suspend at any storage request and move to a different thread.
/// Resume preserves the meter. Cancellation and drop release every buffer.
#[test]
fn suspension() {
    let original = program();
    for policy in [Policy::default(), Policy::permissive()] {
        for kind in [Request::Code, Request::Verifier, Request::Pattern] {
            for stop in [Stop::Cancel, Stop::Drop, Stop::Resume] {
                let host = Storage::default();
                *host.action.lock().unwrap() = Some((kind, Action::Pending));
                let mut budget = Budget::new(&policy);
                {
                    let mut reader = export_cache(&original);
                    let mut pending = pin!(import_with_budget(
                        &host,
                        &mut budget,
                        SOURCE,
                        original.options(),
                        &mut reader
                    ));
                    thread::scope(|scope| {
                        scope
                            .spawn(|| {
                                let mut ctx = Context::from_waker(Waker::noop());
                                assert!(pending.as_mut().poll(&mut ctx).is_pending());
                            })
                            .join()
                            .unwrap();
                    });
                    let mut ctx = Context::from_waker(Waker::noop());
                    assert_eq!(
                        host.live.load(Ordering::Relaxed),
                        if kind == Request::Code { 1 } else { 2 }
                    );
                    match stop {
                        Stop::Cancel => {
                            host.cancelled.store(true, Ordering::Relaxed);
                            assert!(matches!(
                                pending.as_mut().poll(&mut ctx),
                                Poll::Ready(Err(CacheError::Fault(Fault::Cancelled)))
                            ));
                        }
                        Stop::Drop => {}
                        Stop::Resume => {
                            *host.action.lock().unwrap() = None;
                            let Poll::Ready(Ok(imported)) = pending.as_mut().poll(&mut ctx) else {
                                panic!("import did not complete");
                            };
                            assert_eq!(imported.byte_len(), original.byte_len());
                        }
                    }
                }
                if stop == Stop::Resume {
                    assert_eq!(
                        budget.used(Resource::VerifyWork),
                        1 + SOURCE.len() + original.verify_work()
                    );
                    budget
                        .release::<Infallible>(live::MemoryBytes, original.byte_len())
                        .unwrap();
                }
                host.check_cleanup(&budget);
                if stop == Stop::Cancel {
                    host.cancelled.store(false, Ordering::Relaxed);
                    assert_eq!(budget.poll(&host), Err(jillclimb::Stop::Cancelled));
                } else {
                    retry(&host, &mut budget, &original);
                }
            }
        }
    }
}

/// A same-length change of backing bytes during either verifier must fail
/// before the importer transfers ownership or the live memory charge.
#[test]
fn shifted_view_after_verification() {
    let original = program();
    for policy in [Policy::default(), Policy::permissive()] {
        for kind in [Request::Verifier, Request::Pattern] {
            let host = Storage::default();
            *host.action.lock().unwrap() = Some((kind, Action::Pending));
            let mut budget = Budget::new(&policy);
            {
                let mut reader = export_cache(&original);
                let mut pending = pin!(import_with_budget(
                    &host,
                    &mut budget,
                    SOURCE,
                    original.options(),
                    &mut reader
                ));
                let mut ctx = Context::from_waker(Waker::noop());
                assert!(pending.as_mut().poll(&mut ctx).is_pending());
                assert_eq!(host.live.load(Ordering::Relaxed), 2);
                host.shift_code.store(true, Ordering::Relaxed);
                *host.action.lock().unwrap() = None;
                assert!(matches!(
                    pending.poll(&mut ctx),
                    Poll::Ready(Err(CacheError::Fault(Fault::Capacity)))
                ));
            }
            host.check_cleanup(&budget);
            host.shift_code.store(false, Ordering::Relaxed);
            retry(&host, &mut budget, &original);
        }
    }
}

/// Retained code must expose exactly the bytes copied into its reservation.
/// Refusal releases live memory without refunding fuel or changing the source.
#[test]
fn shifted_retained_view() {
    let original = program();
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        host.shift_code.store(true, Ordering::Relaxed);
        assert!(matches!(
            run(original.duplicate(&host, &mut budget)),
            Err(Fault::Capacity)
        ));
        host.check_cleanup(&budget);
        assert_eq!(budget.used(Resource::Fuel), original.byte_len());
        host.shift_code.store(false, Ordering::Relaxed);
        let copy = run(original.duplicate(&host, &mut budget)).unwrap();
        assert_eq!(copy.program().source(), Some(SOURCE));
        assert_eq!(copy.program().verify_work(), original.verify_work());
        drop(copy);
        host.check_cleanup(&budget);
        assert_eq!(budget.used(Resource::Fuel), 2 * original.byte_len());
    }
}

/// Interrupt every reader step, including EOF. A codec error is preserved,
/// while simultaneous cancellation is terminal and takes precedence.
#[test]
fn interrupted_reader() {
    let original = program();
    let mut total = 0;
    let mut original_reader = export_cache(&original);
    while original_reader.next_record().unwrap().is_some() {
        total += 1;
    }
    for policy in [Policy::default(), Policy::permissive()] {
        for stop in 0..=total {
            for cancel in [true, false] {
                let host = Storage::default();
                let mut reader = Reader {
                    source: export_cache(&original),
                    host: &host,
                    reads: 0,
                    stop,
                    cancel,
                };
                let mut budget = Budget::new(&policy);
                let error = run(import_with_budget(
                    &host,
                    &mut budget,
                    SOURCE,
                    original.options(),
                    &mut reader,
                ))
                .err()
                .unwrap();
                assert_eq!(reader.reads, stop);
                assert_eq!(host.calls.load(Ordering::Relaxed), usize::from(stop > 1));
                host.check_cleanup(&budget);
                if cancel {
                    assert_eq!(error, CacheError::Fault(Fault::Cancelled));
                    host.cancelled.store(false, Ordering::Relaxed);
                    assert_eq!(budget.poll(&host), Err(jillclimb::Stop::Cancelled));
                } else {
                    let cause = error.source().unwrap().downcast_ref::<Injected>();
                    assert_eq!(cause, Some(&Injected::Codec(stop)));
                    assert_eq!(error.to_string(), "cache codec failed");
                    retry(&host, &mut budget, &original);
                }
            }
        }
    }
}

/// The program stays live through both checks. The two temporary buffers
/// do not overlap, and literals share one pattern buffer.
#[test]
fn verification_peak() {
    let original = program();
    let count = usize::try_from(original.layout().instructions).unwrap();
    let probe = Storage::default();
    retry(&probe, &mut Budget::new(&Policy::default()), &original);
    let flow = count * size_of::<VerificationSlot>();
    let patterns = probe.pattern_slots.load(Ordering::Relaxed) * size_of::<PatternSlot>();
    assert!(patterns > flow);
    let peak = original.byte_len() + patterns;
    let work = 1 + SOURCE.len() + original.verify_work();
    for base in [Policy::default(), Policy::permissive()] {
        for (resource, required) in [(Resource::MemoryBytes, peak), (Resource::VerifyWork, work)] {
            for amount in [required - 1, required] {
                let host = Storage::default();
                let mut policy = base.clone();
                policy.set(resource, Limit::Finite(amount));
                let mut budget = Budget::new(&policy);
                if amount == required {
                    retry(&host, &mut budget, &original);
                    assert_eq!(budget.used(Resource::VerifyWork), work);
                } else {
                    let result = run(import_with_budget(
                        &host,
                        &mut budget,
                        SOURCE,
                        original.options(),
                        &mut export_cache(&original),
                    ));
                    assert_eq!(
                        result.err(),
                        Some(CacheError::Fault(Fault::Exhausted(resource)))
                    );
                    host.check_cleanup(&budget);
                }
            }
        }
    }
}

/// Import, flow and pattern verification run on a small host stack.
#[test]
fn small_stack() {
    let original = program();
    thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(move || {
            let restored = run(import_cache(
                &Storage::default(),
                SOURCE,
                original.options(),
                &Policy::default(),
                &mut export_cache(&original),
            ))
            .unwrap();
            assert_eq!(restored.source(), Some(SOURCE));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Both generic entry points are Send. Abandoning them on another worker
/// before the first poll cannot consume input, allocate or spend budget.
#[test]
fn unpolled_imports() {
    fn abandon(future: impl Future + Send) {
        thread::scope(|scope| {
            scope.spawn(move || drop(future));
        });
    }

    fn check(
        host: &impl CodeHost,
        policy: &Policy,
        budget: &mut Budget,
        reader: &mut impl CacheReader,
    ) {
        let options = CompileOptions::default();
        abandon(import_cache(host, SOURCE, options, policy, reader));
        abandon(import_with_budget(host, budget, SOURCE, options, reader));
    }

    let original = program();
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Storage::default();
        let mut budget = Budget::new(&policy);
        let mut reader = Reader {
            source: export_cache(&original),
            host: &host,
            reads: 0,
            stop: usize::MAX,
            cancel: false,
        };
        check(&host, &policy, &mut budget, &mut reader);
        assert_eq!(reader.reads, 0);
        assert_eq!(host.calls.load(Ordering::Relaxed), 0);
        assert_eq!(budget.used(Resource::VerifyWork), 0);
        host.check_cleanup(&budget);
        retry(&host, &mut budget, &original);
    }
}

/// Reopening the writable image would let a faulty provider replace the
/// authenticated source without changing the address or length of the view.
#[test]
fn writes_and_verification_borrow_one_image() {
    let original = program();
    let host = Storage {
        rewrite: true,
        ..Storage::default()
    };
    let mut budget = Budget::new(&Policy::default());
    retry(&host, &mut budget, &original);
    assert_eq!(
        budget.used(Resource::VerifyWork),
        1 + SOURCE.len() + original.verify_work()
    );
}
