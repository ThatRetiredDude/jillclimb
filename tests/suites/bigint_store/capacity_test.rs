//! Integer storage views that change length or backing after admission.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::convert::Infallible;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use jillclimb_bigint::{BigInt, Error};
use jillclimb_bigint_ops::{Operand, compare, from_string, truncate, truncate_string};
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_policy::{Budget, Fault, Host, Policy, Resource};
use jillclimb_snapshot::{Atom, Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::BigIntId;

#[derive(Clone, Copy)]
enum Change {
    Read,
    Write,
    Commit,
    CancelOnRelease,
    InterruptRestore,
    CancelOnWrite,
    ShortAppend,
    RedirectOnRelease,
}

#[derive(Default)]
struct Services {
    redirect_on_request: AtomicBool,
    restore_scratch: Option<usize>,
    next: Mutex<Option<(Change, isize)>>,
    stop: Arc<AtomicBool>,
    pulse: Arc<AtomicUsize>,
    retained: Arc<AtomicIsize>,
    redirect: Arc<AtomicUsize>,
    fail_retire: Arc<AtomicBool>,
}

impl Host for Services {
    type Error = Infallible;

    fn cancelled(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

impl BigIntHost for Services {
    type BigIntBuffer = Buffer;

    async fn bigint_buffer(&self, count: usize) -> Result<Buffer, Infallible> {
        if self.redirect_on_request.swap(false, Ordering::Relaxed) {
            self.redirect.store(2, Ordering::Relaxed);
        }
        Ok(Buffer {
            words: vec![0; count + 1],
            count,
            change: if self.restore_scratch == Some(count) {
                Some((Change::InterruptRestore, 0))
            } else {
                self.next.lock().unwrap().take()
            },
            stop: Arc::clone(&self.stop),
            pulse: Arc::clone(&self.pulse),
            retained: Arc::clone(&self.retained),
            redirect: Arc::clone(&self.redirect),
            fail_retire: Arc::clone(&self.fail_retire),
            writes: 0,
            prepared: AtomicBool::new(false),
        })
    }
}

struct Buffer {
    words: Vec<u32>,
    count: usize,
    change: Option<(Change, isize)>,
    stop: Arc<AtomicBool>,
    pulse: Arc<AtomicUsize>,
    retained: Arc<AtomicIsize>,
    redirect: Arc<AtomicUsize>,
    fail_retire: Arc<AtomicBool>,
    writes: usize,
    prepared: AtomicBool,
}

impl Buffer {
    fn lend(&self) {
        let remaining = self
            .pulse
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1));
        if let Ok(n) = remaining {
            self.stop.store(n > 1, Ordering::Relaxed);
        }
    }
}

impl AsRef<[u32]> for Buffer {
    fn as_ref(&self) -> &[u32] {
        self.lend();
        // Switch a single allocation to a plausible table after the fill.
        if self.writes > 1 && self.redirect.load(Ordering::Relaxed) == self.count {
            match self.count {
                2 => return &[2, 19],
                4 => return &[2, 4, 7, 19],
                _ => {}
            }
        }
        let delta = match self.change {
            Some((Change::Read, n)) if self.writes > 1 => n,
            Some((Change::Commit, n))
                if self.writes > 1 && self.prepared.swap(true, Ordering::Relaxed) =>
            {
                n
            }
            _ => self.retained.load(Ordering::Relaxed),
        };
        &self.words[..self.count.checked_add_signed(delta).unwrap()]
    }
}

impl AsMut<[u32]> for Buffer {
    fn as_mut(&mut self) -> &mut [u32] {
        self.writes += 1;
        if self.writes == 3 && matches!(self.change, Some((Change::ShortAppend, _))) {
            self.pulse.store(2, Ordering::Relaxed);
            self.lend();
            return &mut self.words[..self.count - 1];
        }
        self.lend();
        if self.writes > 1 && matches!(self.change, Some((Change::CancelOnWrite, _))) {
            self.stop.store(true, Ordering::Relaxed);
        }
        let delta = match self.change {
            Some((Change::Write | Change::CancelOnWrite, n)) if self.writes > 1 => n,
            _ => 0,
        };
        &mut self.words[..self.count.checked_add_signed(delta).unwrap()]
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        assert!(!self.fail_retire.swap(false, Ordering::Relaxed));
        if matches!(self.change, Some((Change::RedirectOnRelease, _))) {
            self.redirect.store(4, Ordering::Relaxed);
        }
        if matches!(self.change, Some((Change::InterruptRestore, _))) {
            self.stop.store(true, Ordering::Relaxed);
            self.pulse.store(1, Ordering::Relaxed);
        }
        if matches!(self.change, Some((Change::CancelOnRelease, _))) {
            self.stop.store(true, Ordering::Relaxed);
        }
    }
}

#[derive(Clone, Default)]
struct Stream(VecDeque<Atom>);
impl Writer for Stream {
    type Error = Infallible;
    fn write(&mut self, atom: Atom) -> Result<(), Infallible> {
        self.0.push_back(atom);
        Ok(())
    }
}
impl Reader for Stream {
    type Error = Infallible;
    fn read(&mut self) -> Result<Option<Atom>, Infallible> {
        Ok(self.0.pop_front())
    }
}

struct Inline;

impl Host for Inline {
    type Error = Infallible;

    fn cancelled(&self) -> bool {
        false
    }
}

impl BigIntHost for Inline {
    type BigIntBuffer = [u32; 2];

    async fn bigint_buffer(&self, count: usize) -> Result<[u32; 2], Infallible> {
        assert_eq!(count, 2);
        Ok([0; 2])
    }
}

fn ready<F>(future: F) -> F::Output
where
    F: Future,
{
    let Poll::Ready(value) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("unexpected suspension")
    };
    value
}

/// Arithmetic and parsing must check the actual writable extent even
/// when the value would fit or syntax would otherwise stop work early.
#[test]
fn temporary_views() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let mut budget = Budget::new(&policy);
        let mut store = BigInts::new();
        let digits = b"0000000000000123".map(u16::from);
        for delta in [-1, 1] {
            let change = Some((Change::Write, delta));
            *host.next.lock().unwrap() = change;
            let result = ready(store.create(&host, &mut budget, 2, |_, _, _| Ok(BigInt::ZERO)));
            assert_eq!(result, Err(Error::Interrupted(Fault::Capacity)));
            *host.next.lock().unwrap() = change;
            assert_eq!(
                ready(from_string(&host, &mut budget, &mut store, &[0xd800])),
                Err(Fault::Capacity)
            );
            *host.next.lock().unwrap() = change;
            assert_eq!(
                ready(truncate_string(
                    &host,
                    &mut budget,
                    &mut store,
                    &digits,
                    64,
                    false
                )),
                Err(Fault::Capacity)
            );
            *host.next.lock().unwrap() = change;
            let zero = BigIntId::ZERO;
            assert_eq!(
                ready(compare(
                    &host,
                    &mut budget,
                    &store,
                    zero,
                    Operand::String(&digits)
                )),
                Err(Fault::Capacity)
            );
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
            assert!(store.id_at(1).is_none());
        }
        let n = ready(from_string(&host, &mut budget, &mut store, &digits))
            .unwrap()
            .unwrap();
        assert_eq!(store.bits64(n), Ok(123));
    }
}

/// Scratch admission can redirect later reads to a plausible table of the
/// same size. The admitted operation still uses the original borrowed limbs.
#[test]
fn operand_view_survives_scratch_request() {
    let host = Services::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut store = BigInts::new();
    let eight = ready(store.intern64(&host, &mut budget, 8, false)).unwrap();
    host.redirect_on_request.store(true, Ordering::Relaxed);
    let truncated = ready(truncate(&host, &mut budget, &mut store, eight, 3, false));
    assert_eq!(truncated, Ok(Ok(BigIntId::ZERO)));
    assert_eq!(store.bits64(eight), Err(Fault::Capacity));
}

/// Growth and single-entry restore must reject changed writable or
/// readable extents before transferring ownership of the reservation.
#[test]
fn retained_views() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let mut budget = Budget::new(&policy);
        let mut store = BigInts::new();
        let id = ready(store.intern64(&host, &mut budget, 7, false)).unwrap();
        let used = budget.used(Resource::MemoryBytes);
        let mut stream = Stream::default();
        let mut out = Encoder::new(&host, &mut stream, &budget, 1).unwrap();
        store.write_snapshot(&mut out).unwrap();
        let checkpoint = out.finish().unwrap();
        for change in [Change::Write, Change::Read] {
            for delta in [-1, 1] {
                *host.next.lock().unwrap() = Some((change, delta));
                assert_eq!(
                    ready(store.intern64(&host, &mut budget, 8, false)),
                    Err(Fault::Capacity)
                );
                assert_eq!(store.bits64(id), Ok(7));
                assert!(store.id_at(2).is_none());
                assert_eq!(budget.used(Resource::MemoryBytes), used);
                *host.next.lock().unwrap() = Some((change, delta));
                let mut copy = stream.clone();
                let (mut input, mut target) =
                    Decoder::new(&host, &mut copy, &checkpoint, &policy, 1).unwrap();
                let result = ready(BigInts::read_snapshot(&host, &mut target, &mut input));
                assert!(matches!(result, Err(SnapshotError::Fault(Fault::Capacity))));
                assert_eq!(target.used(Resource::MemoryBytes), 0);
            }
        }
        assert_eq!(
            ready(store.intern64(&host, &mut budget, 8, false)),
            Ok(store.id_at(2).unwrap())
        );
        let (mut input, mut target) =
            Decoder::new(&host, &mut stream, &checkpoint, &policy, 1).unwrap();
        let restored = ready(BigInts::read_snapshot(&host, &mut target, &mut input)).unwrap();
        input.finish().unwrap();
        assert!(!restored.contains(id));
        let id = restored.id_at(id.index()).unwrap();
        assert_eq!(restored.bits64(id), Ok(7));
        assert_eq!(target.used(Resource::MemoryBytes), used);
    }
}

/// An integer buffer whose read view changes after preparation cannot
/// publish a dependent write. A retry reuses the uncommitted identity.
#[test]
fn provisional_views() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let mut budget = Budget::new(&policy);
        let mut store = BigInts::new();
        let id = ready(store.intern64(&host, &mut budget, 7, false)).unwrap();
        for delta in [-1, 1] {
            *host.next.lock().unwrap() = Some((Change::Commit, delta));
            let staged = ready(store.prepare64(&host, &mut budget, 8, false)).unwrap();
            assert_eq!(
                staged.commit_if(|| panic!("unexpected publication")),
                Err(Fault::Capacity)
            );
            assert_eq!(store.bits64(id), Ok(7));
            assert!(store.id_at(2).is_none());
            assert_eq!(budget.used(Resource::MemoryBytes), 8);
        }
        let staged = ready(store.prepare64(&host, &mut budget, 8, false)).unwrap();
        assert_eq!(staged.commit_if(|| true), Ok(Some(store.id_at(2).unwrap())));
        assert_eq!(budget.used(Resource::MemoryBytes), 16);
    }
}

/// Reusing a stored integer still requires a valid read view at commit.
/// A failed staging attempt preserves both the identity and the destination.
#[test]
fn changed_retained_extent_prevents_publication() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let mut budget = Budget::new(&policy);
        let mut store = BigInts::new();
        let id = ready(store.intern64(&host, &mut budget, 7, false)).unwrap();
        for delta in [-1, 1] {
            let mut destination = 7;
            let prepared = ready(store.prepare64(&host, &mut budget, 7, false)).unwrap();
            host.retained.store(delta, Ordering::Relaxed);
            let result = prepared.commit(|| destination = 8);
            assert_eq!(destination, 7);
            assert_eq!(result, Err(Fault::Capacity));
            host.retained.store(0, Ordering::Relaxed);
            let retry = ready(store.prepare64(&host, &mut budget, 7, false)).unwrap();
            assert_eq!(retry.commit(|| destination = 8), Ok(id));
            assert_eq!(destination, 8);
            assert_eq!(store.bits64(id), Ok(7));
            assert!(store.id_at(2).is_none());
            assert_eq!(budget.used(Resource::MemoryBytes), 8);
        }
    }
}

/// Neither growth nor restore can accept a different, correctly sized
/// table in place of the one that received the words.
#[test]
fn bind_appended_and_restored_words() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let mut budget = Budget::new(&policy);
        let mut store = BigInts::new();
        host.redirect.store(2, Ordering::Relaxed);
        assert_eq!(
            ready(store.intern64(&host, &mut budget, 7, false)),
            Err(Fault::Capacity)
        );
        assert!(store.id_at(1).is_none());
        assert_eq!(budget.used(Resource::MemoryBytes), 0);

        host.redirect.store(0, Ordering::Relaxed);
        let id = ready(store.intern64(&host, &mut budget, 7, false)).unwrap();
        let mut stream = Stream::default();
        let mut out = Encoder::new(&host, &mut stream, &budget, 1).unwrap();
        store.write_snapshot(&mut out).unwrap();
        let checkpoint = out.finish().unwrap();
        let mut copy = stream.clone();
        host.redirect.store(2, Ordering::Relaxed);
        let (mut input, mut target) =
            Decoder::new(&host, &mut copy, &checkpoint, &policy, 1).unwrap();
        assert!(matches!(
            ready(BigInts::read_snapshot(&host, &mut target, &mut input)),
            Err(SnapshotError::Fault(Fault::Capacity))
        ));
        assert_eq!(target.used(Resource::MemoryBytes), 0);

        host.redirect.store(0, Ordering::Relaxed);
        let (mut input, mut target) =
            Decoder::new(&host, &mut stream, &checkpoint, &policy, 1).unwrap();
        let restored = ready(BigInts::read_snapshot(&host, &mut target, &mut input)).unwrap();
        input.finish().unwrap();
        assert!(!restored.contains(id));
        let id = restored.id_at(id.index()).unwrap();
        assert_eq!(restored.bits64(id), Ok(7));
        host.redirect.store(2, Ordering::Relaxed);
        assert_eq!(restored.bits64(id), Err(Fault::Capacity));
    }
}

/// Recheck the reused ID or both sides of a storage transfer immediately
/// before publication. A refused transfer keeps the old charge and ID.
#[test]
fn staged_writes_require_both_backings() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let mut budget = Budget::new(&policy);
        let mut store = BigInts::new();
        let id = ready(store.intern64(&host, &mut budget, 7, false)).unwrap();
        for (value, size) in [(7, 2), (8, 2), (8, 4)] {
            let staged = ready(store.prepare64(&host, &mut budget, value, false)).unwrap();
            let mut published = false;
            host.redirect.store(size, Ordering::Relaxed);
            let result = staged.commit_if(|| {
                published = true;
                true
            });
            assert_eq!(result, Err(Fault::Capacity));
            assert!(!published);
            assert_eq!(budget.used(Resource::MemoryBytes), 8);

            host.redirect.store(0, Ordering::Relaxed);
            assert!(store.id_at(2).is_none());
            assert_eq!(store.bits64(id), Ok(7));
        }
        assert_eq!(ready(store.intern64(&host, &mut budget, 7, false)), Ok(id));
        let next = ready(store.intern64(&host, &mut budget, 8, false)).unwrap();
        assert_eq!(next, store.id_at(2).unwrap());
        assert_eq!(store.bits64(next), Ok(8));
    }
}

/// Inline storage moves with a provisional result and again when its owner
/// changes threads. The move preserves the interned identity and charge.
#[test]
fn moved_inline_table_reuses_its_id() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut store = BigInts::new();
        let staged = ready(store.prepare64(&Inline, &mut budget, 7, false)).unwrap();
        let id = std::thread::scope(|s| s.spawn(|| staged.commit(|| {})).join().unwrap()).unwrap();
        let mut moved = Box::new(store);
        assert_eq!(moved.bits64(id), Ok(7));
        assert_eq!(
            ready(moved.intern64(&Inline, &mut budget, 7, false)),
            Ok(id)
        );
        assert_eq!(budget.used(Resource::MemoryBytes), 8);
    }
}

/// Release the number conversion workspace before assigning a durable integer ID.
#[test]
fn cancelled_number_conversion() {
    let host = Services::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut store = BigInts::new();
    let old = ready(store.intern_i128(&host, &mut budget, 19)).unwrap();
    let charged = budget.used(Resource::MemoryBytes);
    *host.next.lock().unwrap() = Some((Change::CancelOnRelease, 0));
    let result = ready(jillclimb_bigint_ops::from_number(
        &host,
        &mut budget,
        &mut store,
        47.0,
    ));
    assert_eq!(result, Err(Fault::Cancelled));
    assert_eq!(budget.used(Resource::MemoryBytes), charged);
    assert_eq!(store.bits64(old).unwrap(), 19);
    assert!(store.id_at(2).is_none());
    host.stop.store(false, Ordering::Relaxed);
    assert_eq!(budget.check(&host), Err(Fault::Cancelled));
}

/// Reject a replacement redirected during scratch release. Retrying after
/// the service recovers publishes the original value at the same slot.
#[test]
fn redirected_number_conversion() {
    let host = Services::default();
    let mut budget = Budget::new(&Policy::default());
    let mut store = BigInts::new();
    let old = ready(store.intern_i128(&host, &mut budget, 7)).unwrap();
    let charged = budget.used(Resource::MemoryBytes);
    *host.next.lock().unwrap() = Some((Change::RedirectOnRelease, 0));
    let result = ready(jillclimb_bigint_ops::from_number(
        &host,
        &mut budget,
        &mut store,
        47.0,
    ));
    assert_eq!(result, Err(Fault::Capacity));
    assert_eq!(budget.used(Resource::MemoryBytes), charged);
    assert_eq!(store.bits64(old).unwrap(), 7);
    host.redirect.store(0, Ordering::Relaxed);

    assert!(store.id_at(2).is_none());
    let retry = ready(jillclimb_bigint_ops::from_number(
        &host,
        &mut budget,
        &mut store,
        47.0,
    ));
    let next = store.id_at(2).unwrap();
    assert_eq!(retry, Ok(Some(next)));
    assert_eq!(store.bits64(next).unwrap(), 47);
}

/// A dependent write such as Atomics.store cannot commit through a
/// cancellation signalled while releasing string conversion scratch.
#[test]
fn cancelled_dependent_write() {
    let host = Services::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut store = BigInts::new();
    let mut destination = 0;
    let mut called = false;
    *host.next.lock().unwrap() = Some((Change::CancelOnRelease, 0));
    let result = ready(jillclimb_bigint_ops::from_string_with(
        &host,
        &mut budget,
        &mut store,
        &b"47".map(u16::from),
        |integer| {
            called = true;
            integer.commit(|| destination = 47)
        },
    ));
    assert_eq!(destination, 0);
    assert!(!called);
    assert_eq!(result, Err(Fault::Cancelled));
    assert!(store.id_at(1).is_none());
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
}

/// Width conversion retires both the arithmetic result workspace and
/// the optional string operand before publishing the truncated value.
#[test]
fn cancelled_width_conversion() {
    for text in [false, true] {
        let host = Services::default();
        let mut budget = Budget::new(&Policy::permissive());
        let mut store = BigInts::new();
        let old = ready(store.intern_i128(&host, &mut budget, 47)).unwrap();
        let charged = budget.used(Resource::MemoryBytes);
        *host.next.lock().unwrap() = Some((Change::CancelOnRelease, 0));
        let result = if text {
            ready(truncate_string(
                &host,
                &mut budget,
                &mut store,
                &b"47".map(u16::from),
                3,
                false,
            ))
        } else {
            ready(truncate(&host, &mut budget, &mut store, old, 3, false))
        };
        assert_eq!(result, Err(Fault::Cancelled));
        assert_eq!(budget.used(Resource::MemoryBytes), charged);
        assert_eq!(store.bits64(old).unwrap(), 47);
        assert!(store.id_at(2).is_none());
    }
}

/// An unwinding publisher retains the old charge. An unwinding destructor
/// after publication retains the new charge. Both tables remain usable.
#[test]
fn replacement_unwind() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let mut budget = Budget::new(&policy);
        let mut store = BigInts::new();
        let id = ready(store.intern64(&host, &mut budget, 7, false)).unwrap();

        let staged = ready(store.prepare64(&host, &mut budget, 8, false)).unwrap();
        catch_unwind(AssertUnwindSafe(|| staged.commit(|| panic!("publisher")))).unwrap_err();
        assert!(store.id_at(2).is_none());
        assert_eq!(store.bits64(id), Ok(7));
        assert_eq!(budget.used(Resource::MemoryBytes), 8);

        let staged = ready(store.prepare64(&host, &mut budget, 8, false)).unwrap();
        host.fail_retire.store(true, Ordering::Relaxed);
        catch_unwind(AssertUnwindSafe(|| staged.commit(|| {}))).unwrap_err();
        assert_eq!(store.bits64(id), Ok(7));
        let next = store.id_at(2).unwrap();
        assert_eq!(store.bits64(next), Ok(8));
        assert_eq!(budget.used(Resource::MemoryBytes), 16);
        assert_eq!(
            ready(store.intern64(&host, &mut budget, 8, false)),
            Ok(next)
        );
    }
}

/// Lending the scratch view can cancel the task before the writer runs.
#[test]
fn cancelled_scratch_does_not_call_writer() {
    let host = Services::default();
    let mut budget = Budget::new(&Policy::default());
    let mut store = BigInts::new();
    let id = ready(store.intern64(&host, &mut budget, 13, false)).unwrap();
    let retained = budget.used(Resource::MemoryBytes);
    *host.next.lock().unwrap() = Some((Change::CancelOnWrite, 0));
    let mut called = false;
    let result = ready(store.create(&host, &mut budget, 2, |_, _, _| {
        called = true;
        Ok(BigInt::ZERO)
    }));
    assert_eq!(result, Err(Error::Interrupted(Fault::Cancelled)));
    assert!(!called);
    assert_eq!(budget.used(Resource::MemoryBytes), retained);
    assert_eq!(store.get(id).unwrap().limbs(), &[13]);
}

/// Scratch is refundable even if the writer ignores a failed poll and
/// clears the host signal before returning a cached or a new value.
#[test]
fn a_stopped_writer_cannot_publish() {
    for (seed, result) in [(false, 1), (true, 1), (true, 2)] {
        let host = Services::default();
        let mut budget = Budget::new(&Policy::permissive());
        let mut store = BigInts::new();

        if seed {
            assert_eq!(
                ready(store.intern(&host, &mut budget, BigInt::ONE)),
                Ok(store.id_at(1).unwrap())
            );
        }
        let retained = budget.used(Resource::MemoryBytes);
        let attempted = ready(store.create(&host, &mut budget, 1, |_, dest, mut fuel| {
            host.stop.store(true, Ordering::SeqCst);
            assert_eq!(fuel.check(), Err(Fault::Cancelled));
            host.stop.store(false, Ordering::SeqCst);
            dest[0] = result;
            Ok(BigInt::new(false, dest).unwrap())
        }));
        assert!(matches!(
            attempted,
            Err(Error::Interrupted(Fault::Cancelled))
        ));
        assert_eq!(budget.used(Resource::MemoryBytes), retained);
        assert_eq!(store.id_at(1).is_some(), seed);
        assert!(store.id_at(2).is_none());
        let mut fresh = Budget::new(&Policy::permissive());
        let retry = ready(store.intern(&host, &mut fresh, BigInt::ONE));
        if seed {
            assert_eq!(retry, Err(Fault::InvalidState));
            assert_eq!(store.get(store.id_at(1).unwrap()).unwrap().limbs(), [1]);
        } else {
            assert_eq!(retry, Ok(store.id_at(1).unwrap()));
        }
    }
}

/// A second host loan cannot clear cancellation requested by the first.
#[test]
fn cancelled_old_backing() {
    for count in [1, u32::BITS + 1] {
        let host = Services::default();
        let mut budget = Budget::new(&Policy::permissive());
        let mut table = BigInts::new();
        for n in 1..=count {
            ready(table.intern64(&host, &mut budget, u64::from(n), false)).unwrap();
        }
        let live = budget.used(Resource::MemoryBytes);
        let pending = ready(table.prepare64(&host, &mut budget, 37, false)).unwrap();
        // The compact table replaces its old backing. The indexed one appends.
        assert_eq!(
            pending.budget().used(Resource::MemoryBytes) > live,
            count == 1
        );
        host.pulse.store(2, Ordering::Relaxed);
        let mut published = false;
        let result = pending.commit(|| published = true);
        assert_eq!((result, published), (Err(Fault::Cancelled), false));
        assert_eq!(host.pulse.swap(0, Ordering::Relaxed), 1);
        host.stop.store(false, Ordering::Relaxed);
        assert_eq!(budget.check(&host), Err(Fault::Cancelled));
        assert_eq!(budget.used(Resource::MemoryBytes), live);
        assert_eq!(
            table.bits64(table.id_at(count).unwrap()),
            Ok(u64::from(count))
        );
        assert!(table.id_at(count + 1).is_none());
    }
}

/// Rejecting a damaged loan must retain its stop even after the host
/// repairs the backing and lends it again for an unrelated read.
#[test]
fn stopped_damaged_lookup() {
    for length in [1, u32::BITS + 1] {
        let host = Services::default();
        let mut budget = Budget::new(&Policy::permissive());
        let mut store = BigInts::new();
        for n in 1..=length {
            if n > u32::BITS {
                *host.next.lock().unwrap() = Some((Change::ShortAppend, 0));
            }
            ready(store.intern64(&host, &mut budget, u64::from(n), false)).unwrap();
        }
        let live = budget.used(Resource::MemoryBytes);
        // Damage either the compact search view or the indexed append loan.
        if length == 1 {
            host.retained.store(-1, Ordering::Relaxed);
            host.pulse.store(2, Ordering::Relaxed);
        }
        let next = length + 1;
        let failed = ready(store.intern64(&host, &mut budget, u64::from(next), false));
        host.retained.store(0, Ordering::Relaxed);
        assert_eq!(
            store.bits64(store.id_at(length).unwrap()),
            Ok(u64::from(length))
        );
        assert!(!host.cancelled());
        assert_eq!(
            ready(store.intern64(&host, &mut budget, u64::from(next), false)),
            Err(Fault::Cancelled)
        );
        assert_eq!(failed, Err(Fault::Cancelled));
        assert_eq!(budget.used(Resource::MemoryBytes), live);
        assert!(store.id_at(next).is_none());
    }
}

/// A scratch loan must retain its issuing host's stop, even if the host
/// returns the wrong extent and clears its stop for the next call.
#[test]
fn scratch_stop() {
    for delta in [-1, 0, 1] {
        let host = Services::default();
        let mut budget = Budget::new(&Policy::permissive());
        *host.next.lock().unwrap() = Some((Change::Write, delta));
        let mut scratch =
            ready(jillclimb_bigint_store::Scratch::new(&host, &mut budget, 2)).unwrap();
        host.pulse.store(2, Ordering::Relaxed);
        assert_eq!(scratch.borrow(), Err(Fault::Cancelled));
        host.stop.store(false, Ordering::Relaxed);
        assert_eq!(scratch.borrow(), Err(Fault::Cancelled));
        drop(scratch);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        assert_eq!(budget.check(&host), Err(Fault::Cancelled));
    }
}

/// Retiring compact restore scratch must not publish a stopped table,
/// even if the next retained view clears the stop.
#[test]
fn interrupted_compact_restore() {
    let count = usize::try_from(u32::BITS).unwrap() + 1;
    let mut policy = Policy::permissive();
    // Enough for both compact allocations, too little for hash buckets.
    policy.set(
        Resource::MemoryBytes,
        jillclimb_policy::Limit::Finite(count * 16),
    );
    let host = Services::default();
    let mut budget = Budget::new(&policy);
    let mut store = BigInts::new();
    for n in 1..=count {
        ready(store.intern64(&host, &mut budget, u64::try_from(n).unwrap(), false)).unwrap();
    }
    let mut stream = Stream::default();
    let mut out = Encoder::new(&host, &mut stream, &budget, 1).unwrap();
    store.write_snapshot(&mut out).unwrap();
    let checkpoint = out.finish().unwrap();
    let host = Services {
        restore_scratch: Some(count),
        ..Services::default()
    };
    let (mut input, mut target) =
        Decoder::new(&host, &mut stream, &checkpoint, &policy, 1).unwrap();
    let fuel = target.used(Resource::Fuel);
    assert!(matches!(
        ready(BigInts::read_snapshot(&host, &mut target, &mut input)),
        Err(SnapshotError::Fault(Fault::Cancelled))
    ));
    host.stop.store(false, Ordering::Relaxed);
    assert_eq!(target.check(&host), Err(Fault::Cancelled));
    assert_eq!(target.used(Resource::Fuel), fuel);
    assert_eq!(target.used(Resource::MemoryBytes), 0);
}

/// An operand loan can stop execution even when planning needs no
/// scratch, throws a guest error, or sees a damaged table.
#[test]
fn stopped_operand_cannot_return_or_throw() {
    for damaged in [false, true] {
        for binary in [false, true] {
            let host = Services::default();
            let mut budget = Budget::new(&Policy::permissive());
            let mut store = BigInts::new();
            let id = ready(store.intern64(&host, &mut budget, 37, false)).unwrap();
            let live = budget.used(Resource::MemoryBytes);
            let spent = budget.used(Resource::Fuel);
            host.pulse.store(2, Ordering::Relaxed);
            if damaged {
                host.retained.store(-1, Ordering::Relaxed);
            }
            let result = if binary {
                ready(jillclimb_bigint_ops::binary(
                    &host,
                    &mut budget,
                    &mut store,
                    jillclimb_bytecode::NumericOp::Divide,
                    id,
                    BigIntId::ZERO,
                ))
            } else {
                ready(jillclimb_bigint_ops::unary(
                    &host,
                    &mut budget,
                    &mut store,
                    jillclimb_bytecode::UnaryOp::Not,
                    id,
                ))
            };
            host.retained.store(0, Ordering::Relaxed);
            assert_eq!(store.bits64(id), Ok(37));
            assert!(!host.cancelled());
            assert!(matches!(result, Err(Fault::Cancelled)));
            assert_eq!(budget.check(&host), Err(Fault::Cancelled));
            assert_eq!(budget.used(Resource::MemoryBytes), live);
            assert_eq!(budget.used(Resource::Fuel), spent);
        }
    }
}

/// Scratch can signal a stop and reject its admitted extent in a single loan.
#[test]
fn damaged_workspace_retains_its_stop() {
    for binary in [true, false] {
        let host = Services::default();
        let mut budget = Budget::new(&Policy::permissive());
        let mut store = BigInts::new();
        let id = ready(store.intern64(&host, &mut budget, 37, false)).unwrap();
        let live = budget.used(Resource::MemoryBytes);
        let spent = budget.used(Resource::Fuel);
        *host.next.lock().unwrap() = Some((Change::CancelOnWrite, -1));
        let result = if binary {
            ready(jillclimb_bigint_ops::binary(
                &host,
                &mut budget,
                &mut store,
                jillclimb_bytecode::NumericOp::Add,
                id,
                id,
            ))
            .map(|_| ())
        } else {
            ready(from_string(&host, &mut budget, &mut store, &[0xd800])).map(|_| ())
        };
        host.stop.store(false, Ordering::Relaxed);
        assert_eq!(result, Err(Fault::Cancelled));
        assert_eq!(budget.check(&host), Err(Fault::Cancelled));
        assert_eq!(budget.used(Resource::MemoryBytes), live);
        // Parsing prepays the single workspace limb.
        assert_eq!(budget.used(Resource::Fuel), spent + usize::from(!binary));
        assert_eq!(store.bits64(id), Ok(37));
    }
}

/// Releasing parser scratch can stop even a reply that publishes no integer.
#[test]
fn parser_retirement_precedes_the_reply() {
    let invalid = [0xd800];
    for units in [&invalid[..], &b"37".map(u16::from)[..]] {
        for compare_only in [false, true] {
            let host = Services::default();
            let mut budget = Budget::new(&Policy::permissive());
            let mut store = BigInts::new();
            let id = ready(store.intern64(&host, &mut budget, 37, false)).unwrap();
            let live = budget.used(Resource::MemoryBytes);
            *host.next.lock().unwrap() = Some((Change::CancelOnRelease, 0));
            let result = if compare_only {
                ready(compare(
                    &host,
                    &mut budget,
                    &store,
                    id,
                    Operand::String(units),
                ))
                .map(|_| ())
            } else {
                ready(from_string(&host, &mut budget, &mut store, units)).map(|_| ())
            };
            host.stop.store(false, Ordering::Relaxed);
            assert_eq!(result, Err(Fault::Cancelled));
            assert_eq!(budget.check(&host), Err(Fault::Cancelled));
            assert_eq!(budget.used(Resource::MemoryBytes), live);
            assert_eq!(store.bits64(id), Ok(37));
        }
    }
}
