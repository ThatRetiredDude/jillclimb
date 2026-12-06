#![forbid(unsafe_code)]
#![cfg(test)]

use std::fmt;
use std::future::pending;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use bigint::BigInt;
use bigint_format::format;
use heap::{Heap, HeapHost, HeapSlot};
use policy::{Budget, Fault, Host, Limit, Policy, Resource};
use value::StringId;

#[derive(Default)]
struct Provider {
    refuse: bool,
    request: Request,
    cancelled: AtomicBool,
}

#[derive(Default)]
enum Request {
    #[default]
    Ready,
    Short,
    Pending,
}

impl Host for Provider {
    type Error = fmt::Error;

    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl HeapHost for Provider {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Vec<u16>;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
        Ok(vec![HeapSlot::default(); count])
    }

    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        if self.refuse {
            return Err(fmt::Error);
        }
        match self.request {
            Request::Ready => Ok(vec![0xffff; count]),
            Request::Short => Ok(Vec::new()),
            Request::Pending => pending().await,
        }
    }
}

fn finish<F>(future: F) -> F::Output
where
    F: Future,
{
    let Poll::Ready(value) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("test provider is synchronous")
    };
    value
}

/// A refused string reservation releases the staged slots. A retry interns
/// exactly the initialized digits, even when the capacity bound is larger.
#[test]
fn publish_once() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut host = Provider {
            refuse: true,
            ..Provider::default()
        };
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let value = BigInt::new(true, &[0, 0, 1]).unwrap();
        assert_eq!(
            finish(format(&host, &mut budget, &mut heap, value, 10)),
            Err(Fault::Host(fmt::Error))
        );
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        host.refuse = false;
        let id = finish(format(&host, &mut budget, &mut heap, value, 10)).unwrap();
        assert_eq!(
            String::from_utf16(heap.string(id).unwrap()).unwrap(),
            "-18446744073709551616"
        );
        assert_eq!(
            finish(format(&host, &mut budget, &mut heap, value, 10)),
            Ok(id)
        );
    }
}

/// Exhaustion at any step is a terminal resource fault. No string becomes
/// observable until its last digit is complete and interning succeeds.
#[test]
fn fuel_boundary() {
    let host = Provider::default();
    let mut policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    let value = BigInt::new(true, &[0, 1]).unwrap();
    finish(format(&host, &mut budget, &mut heap, value, 16)).unwrap();
    let exact = budget.used(Resource::Fuel);
    for fuel in 0..=exact {
        policy.set(Resource::Fuel, Limit::Finite(fuel));
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let result = finish(format(&host, &mut budget, &mut heap, value, 16));
        if fuel == exact {
            assert_eq!(
                String::from_utf16(heap.string(result.unwrap()).unwrap()).unwrap(),
                "-100000000"
            );
        } else {
            assert_eq!(result, Err(Fault::Exhausted(Resource::Fuel)));
            assert_eq!(heap.string(StringId::new(0)), Err(Fault::InvalidState));
        }
    }
}

/// Default English decimal grouping preserves the leading sign and every
/// significant digit, even well beyond the Number precision limit.
#[test]
fn locale_groups() {
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    for (value, expected) in [
        (BigInt::ZERO, "0"),
        (BigInt::new(true, &[123]).unwrap(), "-123"),
        (BigInt::new(false, &[1234]).unwrap(), "1,234"),
        (BigInt::new(true, &[12345]).unwrap(), "-12,345"),
        (BigInt::new(false, &[123_456]).unwrap(), "123,456"),
        (
            BigInt::new(true, &[0, 0, 1]).unwrap(),
            "-18,446,744,073,709,551,616",
        ),
    ] {
        let id = finish(bigint_format::english(&host, &mut budget, &mut heap, value)).unwrap();
        assert_eq!(
            String::from_utf16(heap.string(id).unwrap()).unwrap(),
            expected
        );
    }
}

/// Concatenation on either side preserves UTF-16, including a lone
/// surrogate. Only the complete result is interned, even after a refusal.
#[test]
fn concatenate_once() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let value = BigInt::new(true, &[0, 0, 1]).unwrap();
        let digits: Vec<u16> = "-18446744073709551616".encode_utf16().collect();
        let units = [0xd800, 0x3a];
        finish(heap.reserve(&host, &mut budget, 1, units.len())).unwrap();
        let text = heap.intern(&host, &mut budget, &units).unwrap();
        host.refuse = true;
        let memory = budget.used(Resource::MemoryBytes);
        assert_eq!(
            finish(bigint_format::concatenate(
                &host,
                &mut budget,
                &mut heap,
                value,
                text,
                true
            )),
            Err(Fault::Host(fmt::Error))
        );
        assert_eq!(budget.used(Resource::MemoryBytes), memory);
        host.refuse = false;
        for first in [true, false] {
            let id = finish(bigint_format::concatenate(
                &host,
                &mut budget,
                &mut heap,
                value,
                text,
                first,
            ))
            .unwrap();
            let expected = if first {
                [digits.as_slice(), units.as_slice()].concat()
            } else {
                [units.as_slice(), digits.as_slice()].concat()
            };
            assert_eq!(heap.string(id).unwrap(), expected);
            assert!(heap.find(&host, &mut budget, &digits).unwrap().is_none());
        }
    }
}

/// A reserved property-key conversion makes no host request. Dropping
/// the batch removes the transient spelling and leaves capacity for reuse.
#[test]
fn transient_key() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let value = BigInt::new(true, &[0, 1]).unwrap();
        let capacity = bigint_format::capacity::<fmt::Error>(value, 10).unwrap();
        let digits = b"-4294967296".map(u16::from);
        assert!(capacity >= digits.len());
        assert_eq!(
            bigint_format::format_in(&host, &mut budget, &mut heap, value, 10),
            Err(Fault::Capacity)
        );
        finish(heap.reserve(&host, &mut budget, 1, capacity)).unwrap();
        host.refuse = true;
        let memory = budget.used(Resource::MemoryBytes);
        {
            let mut batch = heap.batch();
            let key = bigint_format::format_in(&host, &mut budget, &mut batch, value, 10).unwrap();
            assert_eq!(batch.string(key).unwrap(), digits);
        }
        assert!(heap.find(&host, &mut budget, &digits).unwrap().is_none());
        let key = bigint_format::format_in(&host, &mut budget, &mut heap, value, 10).unwrap();
        assert_eq!(heap.string(key).unwrap(), digits);
        assert_eq!(budget.used(Resource::MemoryBytes), memory);
    }
}

/// Decimal text is temporary even while its reader runs. Refusal, a short
/// buffer and dropping a pending request all permit a clean retry.
#[test]
fn borrowed_decimal() {
    let value = BigInt::new(true, &[0, 1]).unwrap();
    let bytes = 2 * bigint_format::capacity::<fmt::Error>(value, 10).unwrap();
    for mut policy in [Policy::default(), Policy::permissive()] {
        let mut host = Provider::default();
        let mut budget = Budget::new(&policy);
        let read = |meter: &mut Budget, units: &[u16]| {
            assert_eq!(meter.used(Resource::MemoryBytes), bytes);
            assert_eq!(units, b"-4294967296".map(u16::from));
            Ok(())
        };
        host.refuse = true;
        assert_eq!(
            finish(bigint_format::with_decimal(&host, &mut budget, value, read)),
            Err(Fault::Host(fmt::Error))
        );
        host.refuse = false;
        host.request = Request::Short;
        assert_eq!(
            finish(bigint_format::with_decimal(&host, &mut budget, value, read)),
            Err(Fault::Capacity)
        );
        host.request = Request::Pending;
        {
            let request = pin!(bigint_format::with_decimal(&host, &mut budget, value, read));
            assert!(
                request
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
        }
        host.request = Request::Ready;
        finish(bigint_format::with_decimal(&host, &mut budget, value, read)).unwrap();
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        assert_eq!(budget.used(Resource::HostOperations), 0);
        for capacity in [0, bytes - 1, bytes] {
            policy.set(Resource::MemoryBytes, Limit::Finite(capacity));
            let mut meter = Budget::new(&policy);
            let result = finish(bigint_format::with_decimal(&host, &mut meter, value, read));
            if capacity == bytes {
                result.unwrap();
            } else {
                assert_eq!(result, Err(Fault::Exhausted(Resource::MemoryBytes)));
            }
            assert_eq!(meter.used(Resource::MemoryBytes), 0);
        }
    }
}

/// Cancellation while suspended prevents publication and releases both
/// reservations, even with all quotas disabled.
#[test]
fn cancel_decimal() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider {
            request: Request::Pending,
            ..Provider::default()
        };
        let mut budget = Budget::new(&policy);
        let value = BigInt::new(false, &[5]).unwrap();
        {
            let mut cx = Context::from_waker(Waker::noop());
            let mut pending = pin!(bigint_format::with_decimal(
                &host,
                &mut budget,
                value,
                |_, _| Ok(())
            ));
            assert!(pending.as_mut().poll(&mut cx).is_pending());
            host.cancelled.store(true, Relaxed);
            assert_eq!(
                pending.as_mut().poll(&mut cx),
                Poll::Ready(Err(Fault::Cancelled))
            );
        }
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        assert_eq!(budget.used(Resource::HostOperations), 0);
        host.cancelled.store(false, Relaxed);
        assert_eq!(budget.check(&host), Err(Fault::Cancelled));
    }
}
