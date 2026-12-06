//! Fault injection at all asynchronous storage services and every codec read.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::cell::Cell;
use std::convert::Infallible;
use std::error::Error;
use std::fmt;
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};
use std::thread;

use cache::import_with_budget;
use host::{Local, run};
use jillclimb::{
    Budget, CacheError, CacheReader, CacheRecord, CodeHost, CompileOptions, Fault, Host, Limit,
    PatternHost, PatternSlot, Policy, Program, Resource, VerificationSlot, compile, export_cache,
    import_cache,
};

const SOURCE: &str = "{ let x = '🪁'; /abc/; /(🪁)+/du; x; }";

#[derive(Default)]
struct Storage {
    action: Cell<Option<(Request, Action)>>,
    cancelled: Cell<bool>,
    live: Rc<Cell<usize>>,
    calls: Cell<usize>,
    pattern_slots: Cell<usize>,
}

impl Storage {
    async fn request<T>(&self, kind: Request, count: usize) -> Result<Buffer<T>, Injected>
    where
        T: Default,
    {
        self.calls.set(self.calls.get() + 1);
        let action = self.action.get().filter(|&(k, _)| k == kind);
        let count = match action {
            Some((_, Action::Refuse)) => return Err(Injected::Host(kind)),
            Some((_, Action::Short)) => count - 1,
            Some((_, Action::Long)) => count + 1,
            None | Some((_, Action::Pending)) => count,
        };
        let slots = host::storage(count).map_err(|_| Injected::Host(kind))?;
        self.live.set(self.live.get() + 1);
        let buffer = Buffer {
            slots,
            live: Rc::clone(&self.live),
        };
        // A partially fulfilled request must release its allocation even
        // if the importer never receives a completed buffer.
        poll_fn(|_| {
            if self.action.get() == Some((kind, Action::Pending)) {
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
        Ok(buffer)
    }

    fn check_cleanup(&self, budget: &Budget) {
        assert_eq!(self.live.get(), 0);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        assert_eq!(budget.used(Resource::HostOperations), 0);
    }
}

impl Host for Storage {
    type Error = Injected;

    fn cancelled(&self) -> bool {
        self.cancelled.get()
    }
}

impl PatternHost for Storage {
    type PatternBuffer = Buffer<PatternSlot>;

    async fn regexp_pattern(&self, count: usize) -> Result<Self::PatternBuffer, Self::Error> {
        // Only the image remains live after control-flow verification.
        assert_eq!(self.live.get(), 1);
        self.pattern_slots.set(count);
        self.request(Request::Pattern, count).await
    }
}

impl CodeHost for Storage {
    type BytecodeBuffer = Buffer<u8>;
    type VerificationSlots = Buffer<VerificationSlot>;

    async fn bytecode_buffer(&self, count: usize) -> Result<Self::BytecodeBuffer, Self::Error> {
        self.request(Request::Code, count).await
    }

    async fn verification_slots(
        &self,
        count: usize,
    ) -> Result<Self::VerificationSlots, Self::Error> {
        self.request(Request::Verifier, count).await
    }
}

struct Buffer<T> {
    slots: Vec<T>,
    live: Rc<Cell<usize>>,
}

impl<T> AsRef<[T]> for Buffer<T> {
    fn as_ref(&self) -> &[T] {
        &self.slots
    }
}

impl<T> AsMut<[T]> for Buffer<T> {
    fn as_mut(&mut self) -> &mut [T] {
        &mut self.slots
    }
}

impl<T> Drop for Buffer<T> {
    fn drop(&mut self) {
        self.live.set(self.live.get() - 1);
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
            self.host.cancelled.set(self.cancel);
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
    host.action.set(None);
    let before = host.calls.get();
    let imported = run(import_with_budget(
        host,
        budget,
        SOURCE,
        original.options(),
        &mut export_cache(original),
    ))
    .unwrap();
    assert_eq!(host.calls.get() - before, 3);
    assert_eq!(host.live.get(), 1);
    let bytes = imported.byte_len();
    assert_eq!(bytes, original.byte_len());
    assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    drop(imported);
    budget
        .release::<Infallible>(Resource::MemoryBytes, bytes)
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
                host.action.set(Some((kind, action)));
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
                let charged = budget.used(Resource::ImportBytes);
                retry(&host, &mut budget, &original);
                assert_eq!(budget.used(Resource::ImportBytes), 2 * charged);
            }
        }
    }
}

/// Dropping a suspended import releases both pending and completed buffers.
/// A resumed import shares its meter and polls for cancellation.
#[test]
fn suspension() {
    let original = program();
    for policy in [Policy::default(), Policy::permissive()] {
        for kind in [Request::Code, Request::Verifier, Request::Pattern] {
            for stop in [Stop::Cancel, Stop::Drop, Stop::Resume] {
                let host = Storage::default();
                host.action.set(Some((kind, Action::Pending)));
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
                    assert_eq!(host.live.get(), if kind == Request::Code { 1 } else { 2 });
                    match stop {
                        Stop::Cancel => {
                            host.cancelled.set(true);
                            assert!(matches!(
                                pending.as_mut().poll(&mut ctx),
                                Poll::Ready(Err(CacheError::Fault(Fault::Cancelled)))
                            ));
                        }
                        Stop::Drop => {}
                        Stop::Resume => {
                            host.action.set(None);
                            let Poll::Ready(Ok(imported)) = pending.as_mut().poll(&mut ctx) else {
                                panic!("import did not complete");
                            };
                            assert_eq!(imported.byte_len(), original.byte_len());
                        }
                    }
                }
                assert_eq!(budget.used(Resource::ImportBytes), 38 + original.byte_len());
                if stop == Stop::Resume {
                    assert_eq!(
                        budget.used(Resource::VerifyWork),
                        1 + SOURCE.len() + original.verify_work()
                    );
                    budget
                        .release::<Infallible>(Resource::MemoryBytes, original.byte_len())
                        .unwrap();
                }
                host.check_cleanup(&budget);
                if stop == Stop::Cancel {
                    host.cancelled.set(false);
                    assert_eq!(budget.check(&host), Err(Fault::Cancelled));
                } else {
                    retry(&host, &mut budget, &original);
                }
            }
        }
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
                assert_eq!(host.calls.get(), usize::from(stop > 1));
                host.check_cleanup(&budget);
                if cancel {
                    assert_eq!(error, CacheError::Fault(Fault::Cancelled));
                    host.cancelled.set(false);
                    assert_eq!(budget.check(&host), Err(Fault::Cancelled));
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
    let patterns = probe.pattern_slots.get() * size_of::<PatternSlot>();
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
