//! Integer storage views that change length *after* admission.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::convert::Infallible;
use std::pin::pin;
use std::sync::Mutex;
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
}

#[derive(Default)]
struct Services(Mutex<Option<(Change, isize)>>);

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
            change: self.0.lock().unwrap().take(),
            writes: 0,
        })
    }
}

struct Buffer {
    words: Vec<u32>,
    count: usize,
    change: Option<(Change, isize)>,
    writes: usize,
}

impl AsRef<[u32]> for Buffer {
    fn as_ref(&self) -> &[u32] {
        let delta = match self.change {
            Some((Change::Read, n)) if self.writes > 1 => n,
            _ => 0,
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
            *host.0.lock().unwrap() = change;
            let result = ready(store.create(&host, &mut budget, 2, |_, _, _| Ok(BigInt::ZERO)));
            assert_eq!(result, Err(Error::Interrupted(Fault::Capacity)));
            *host.0.lock().unwrap() = change;
            assert_eq!(
                ready(from_string(&host, &mut budget, &mut store, &[0xd800])),
                Err(Fault::Capacity)
            );
            *host.0.lock().unwrap() = change;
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
            *host.0.lock().unwrap() = change;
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
            assert_eq!(budget.used(Resource::HostOperations), 0);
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
                *host.0.lock().unwrap() = Some((change, delta));
                assert_eq!(
                    ready(store.intern64(&host, &mut budget, 8, false)),
                    Err(Fault::Capacity)
                );
                assert_eq!(store.bits64(id), Ok(7));
                assert!(!store.contains(BigIntId::new(2)));
                assert_eq!(budget.used(Resource::MemoryBytes), used);
                assert_eq!(budget.used(Resource::HostOperations), 0);
                *host.0.lock().unwrap() = Some((change, delta));
                let mut copy = stream.clone();
                let (mut input, mut target) =
                    Decoder::new(&host, &mut copy, &checkpoint, &policy, 1).unwrap();
                let result = ready(BigInts::read_snapshot(&host, &mut target, &mut input));
                assert!(matches!(result, Err(SnapshotError::Fault(Fault::Capacity))));
                assert_eq!(target.used(Resource::MemoryBytes), 0);
                assert_eq!(target.used(Resource::HostOperations), 0);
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
