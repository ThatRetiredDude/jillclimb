//! Integer storage views that change length or backing after admission.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::convert::Infallible;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use jillclimb_bigint::{BigInt, Error};
use jillclimb_bigint_ops::{Operand, compare, from_string, truncate_string};
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_policy::{Budget, Fault, Host, Policy, Resource};
use jillclimb_snapshot::{Atom, Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::BigIntId;

#[derive(Clone, Copy)]
enum Change {
    Read,
    Write,
    Commit,
}

#[derive(Default)]
struct Services {
    next: Mutex<Option<(Change, isize)>>,
    retained: Arc<AtomicIsize>,
    redirect: Arc<AtomicUsize>,
}

impl Host for Services {
    type Error = Infallible;

    fn cancelled(&self) -> bool {
        false
    }
}

impl BigIntHost for Services {
    type BigIntBuffer = Buffer;

    async fn bigint_buffer(&self, count: usize) -> Result<Buffer, Infallible> {
        Ok(Buffer {
            words: vec![0; count + 1],
            count,
            change: self.next.lock().unwrap().take(),
            retained: Arc::clone(&self.retained),
            redirect: Arc::clone(&self.redirect),
            writes: 0,
            prepared: AtomicBool::new(false),
        })
    }
}

struct Buffer {
    words: Vec<u32>,
    count: usize,
    change: Option<(Change, isize)>,
    retained: Arc<AtomicIsize>,
    redirect: Arc<AtomicUsize>,
    writes: usize,
    prepared: AtomicBool,
}

impl AsRef<[u32]> for Buffer {
    fn as_ref(&self) -> &[u32] {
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
        let delta = match self.change {
            Some((Change::Write, n)) if self.writes > 1 => n,
            _ => 0,
        };
        &mut self.words[..self.count.checked_add_signed(delta).unwrap()]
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
            let zero = BigIntId::new(0);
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
            assert!(!store.contains(BigIntId::new(1)));
        }
        let n = ready(from_string(&host, &mut budget, &mut store, &digits))
            .unwrap()
            .unwrap();
        assert_eq!(store.bits64(n), Ok(123));
    }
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
                assert!(!store.contains(BigIntId::new(2)));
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
            Ok(BigIntId::new(2))
        );
        let (mut input, mut target) =
            Decoder::new(&host, &mut stream, &checkpoint, &policy, 1).unwrap();
        let restored = ready(BigInts::read_snapshot(&host, &mut target, &mut input)).unwrap();
        input.finish().unwrap();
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
            assert!(!store.contains(BigIntId::new(2)));
            assert_eq!(budget.used(Resource::MemoryBytes), 8);
        }
        let staged = ready(store.prepare64(&host, &mut budget, 8, false)).unwrap();
        assert_eq!(staged.commit_if(|| true), Ok(Some(BigIntId::new(2))));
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
            let result = ready(
                store.intern64_with(&host, &mut budget, 7, false, |_, found| {
                    assert_eq!(found, id);
                    host.retained.store(delta, Ordering::Relaxed);
                    Ok(found)
                }),
            );
            assert_eq!(result, Err(Fault::Capacity));
            host.retained.store(0, Ordering::Relaxed);
            let retry = ready(store.prepare64(&host, &mut budget, 7, false)).unwrap();
            assert_eq!(retry.commit(|| destination = 8), Ok(id));
            assert_eq!(destination, 8);
            assert_eq!(store.bits64(id), Ok(7));
            assert!(!store.contains(BigIntId::new(2)));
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
        assert!(!store.contains(BigIntId::new(1)));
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
            assert!(!store.contains(BigIntId::new(2)));
            assert_eq!(store.bits64(id), Ok(7));
        }
        assert_eq!(ready(store.intern64(&host, &mut budget, 7, false)), Ok(id));
        let next = ready(store.intern64(&host, &mut budget, 8, false)).unwrap();
        assert_eq!(next, BigIntId::new(2));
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
