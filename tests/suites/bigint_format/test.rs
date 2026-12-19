#![forbid(unsafe_code)]
#![cfg(test)]

use std::fmt;
use std::future::pending;
use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb_bigint::BigInt;
use jillclimb_bigint_format::{Radix, capacity, concatenate, format};
use jillclimb_heap::{Heap, HeapHost, HeapSlot};
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_value::StringId;

#[derive(Default)]
struct Provider {
    refuse: bool,
    request: Request,
    cancelled: AtomicBool,
    minimum: AtomicUsize,
}

#[derive(Default)]
enum Request {
    #[default]
    Ready,
    Short,
    Resize(isize),
    Pending,
}

impl Host for Provider {
    type Error = fmt::Error;

    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }

    async fn refill(
        &self,
        request: jillclimb_policy::Request,
    ) -> Result<NonZeroUsize, jillclimb_policy::PumpError> {
        assert_eq!(request.resource(), Resource::Fuel);
        self.minimum.store(request.minimum().get(), Relaxed);
        pending().await
    }
}

impl HeapHost for Provider {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Units;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
        Ok(vec![HeapSlot::default(); count])
    }

    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        if self.refuse {
            return Err(fmt::Error);
        }
        let (len, next_len) = match self.request {
            Request::Ready => (count, count),
            Request::Short => (0, 0),
            Request::Resize(delta) => (count, count.checked_add_signed(delta).unwrap()),
            Request::Pending => return pending().await,
        };
        Ok(Units {
            buffer: vec![0xffff; len.max(next_len)],
            len,
            next_len,
        })
    }
}

/// Admission sees matching read and write views. Subsequent views can change.
struct Units {
    buffer: Vec<u16>,
    len: usize,
    next_len: usize,
}

impl AsRef<[u16]> for Units {
    fn as_ref(&self) -> &[u16] {
        &self.buffer[..self.len]
    }
}

impl AsMut<[u16]> for Units {
    fn as_mut(&mut self) -> &mut [u16] {
        let len = std::mem::replace(&mut self.len, self.next_len);
        &mut self.buffer[..len]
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
            finish(format(&host, &mut budget, &mut heap, value, Radix::DECIMAL)),
            Err(Fault::Host(fmt::Error))
        );
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        host.refuse = false;
        let id = finish(format(&host, &mut budget, &mut heap, value, Radix::DECIMAL)).unwrap();
        assert_eq!(
            String::from_utf16(heap.string(id).unwrap()).unwrap(),
            "-18446744073709551616"
        );
        assert_eq!(
            finish(format(&host, &mut budget, &mut heap, value, Radix::DECIMAL)),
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
    finish(format(
        &host,
        &mut budget,
        &mut heap,
        value,
        Radix::HEXADECIMAL,
    ))
    .unwrap();
    let exact = budget.used(Resource::Fuel);
    for fuel in 0..=exact {
        policy.set(Resource::Fuel, Limit::Finite(fuel));
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let result = finish(format(
            &host,
            &mut budget,
            &mut heap,
            value,
            Radix::HEXADECIMAL,
        ));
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
        let id = finish(jillclimb_bigint_format::english(
            &host,
            &mut budget,
            &mut heap,
            value,
        ))
        .unwrap();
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
            finish(jillclimb_bigint_format::concatenate(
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
            let id = finish(jillclimb_bigint_format::concatenate(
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

/// At each fuel boundary on either side of a concatenation, the old UTF-16
/// value survives. Only the complete result can acquire a string identity.
#[test]
fn concatenate_fuel_boundaries() {
    let host = Provider::default();
    let value = BigInt::new(true, &[0, 1]).unwrap();
    let digits = b"-4294967296".map(u16::from);
    let units = [0xd800, 0, 0xdc00];
    let size = 2 * units.len() + capacity::<fmt::Error>(value, Radix::DECIMAL).unwrap();
    let seed = |policy: &Policy| {
        let mut heap = Heap::new();
        let mut budget = Budget::new(policy);
        finish(heap.reserve(&host, &mut budget, 2, size)).unwrap();
        let text = heap.intern(&host, &mut budget, &units).unwrap();
        (heap, budget, text)
    };
    for first in [true, false] {
        let expected = if first {
            [digits.as_slice(), units.as_slice()].concat()
        } else {
            [units.as_slice(), digits.as_slice()].concat()
        };
        let (mut heap, mut budget, text) = seed(&Policy::permissive());
        let start = budget.used(Resource::Fuel);
        let id = finish(concatenate(
            &host,
            &mut budget,
            &mut heap,
            value,
            text,
            first,
        ))
        .unwrap();
        let end = budget.used(Resource::Fuel);
        assert!(end > start);
        assert_eq!(heap.string(id).unwrap(), expected);
        for mut policy in [Policy::default(), Policy::permissive()] {
            for fuel in start..=end {
                policy.set(Resource::Fuel, Limit::Finite(fuel));
                let (mut heap, mut budget, text) = seed(&policy);
                let memory = budget.used(Resource::MemoryBytes);
                let result = finish(concatenate(
                    &host,
                    &mut budget,
                    &mut heap,
                    value,
                    text,
                    first,
                ));
                if fuel == end {
                    assert_eq!(result, Ok(id));
                    assert_eq!(heap.string(id).unwrap(), expected);
                } else {
                    assert_eq!(result, Err(Fault::Exhausted(Resource::Fuel)));
                    assert_eq!(heap.string(id), Err(Fault::InvalidState));
                }
                assert_eq!(heap.string(text).unwrap(), units);
                assert_eq!(budget.used(Resource::MemoryBytes), memory);
            }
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
        let capacity =
            jillclimb_bigint_format::capacity::<fmt::Error>(value, Radix::DECIMAL).unwrap();
        let digits = b"-4294967296".map(u16::from);
        assert!(capacity >= digits.len());
        assert_eq!(
            finish(jillclimb_bigint_format::format_in(
                &host,
                &mut budget,
                &mut heap,
                value,
                Radix::DECIMAL
            )),
            Err(Fault::Capacity)
        );
        finish(heap.reserve(&host, &mut budget, 1, capacity)).unwrap();
        host.refuse = true;
        let memory = budget.used(Resource::MemoryBytes);
        {
            let mut batch = heap.batch();
            let key = finish(jillclimb_bigint_format::format_in(
                &host,
                &mut budget,
                &mut batch,
                value,
                Radix::DECIMAL,
            ))
            .unwrap();
            assert_eq!(batch.string(key).unwrap(), digits);
        }
        assert!(heap.find(&host, &mut budget, &digits).unwrap().is_none());
        let key = finish(jillclimb_bigint_format::format_in(
            &host,
            &mut budget,
            &mut heap,
            value,
            Radix::DECIMAL,
        ))
        .unwrap();
        assert_eq!(heap.string(key).unwrap(), digits);
        assert_eq!(budget.used(Resource::MemoryBytes), memory);
    }
}

/// Even when the digits fit, a changed extent must stop the reader.
/// Each failed or dropped request releases the full temporary charge.
#[test]
fn borrowed_decimal() {
    let value = BigInt::new(true, &[0, 1]).unwrap();
    let digits = b"-4294967296".map(u16::from);
    let size = jillclimb_bigint_format::capacity::<fmt::Error>(value, Radix::DECIMAL).unwrap();
    assert!(size > digits.len());
    let bytes = 2 * size;
    for mut policy in [Policy::default(), Policy::permissive()] {
        let mut host = Provider::default();
        let mut budget = Budget::new(&policy);
        let read = |meter: &mut Budget, units: &[u16]| {
            assert_eq!(meter.used(Resource::MemoryBytes), bytes);
            assert_eq!(units, digits);
            Ok(())
        };
        host.refuse = true;
        assert_eq!(
            finish(jillclimb_bigint_format::with_decimal(
                &host,
                &mut budget,
                value,
                read
            )),
            Err(Fault::Host(fmt::Error))
        );
        host.refuse = false;
        for request in [Request::Short, Request::Resize(-1), Request::Resize(1)] {
            host.request = request;
            let result: Result<(), _> = finish(jillclimb_bigint_format::with_decimal(
                &host,
                &mut budget,
                value,
                |_, _| panic!("invalid extent reached the decimal reader"),
            ));
            assert_eq!(result, Err(Fault::Capacity));
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
        host.request = Request::Pending;
        {
            let request = pin!(jillclimb_bigint_format::with_decimal(
                &host,
                &mut budget,
                value,
                read
            ));
            assert!(
                request
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
        }
        host.request = Request::Ready;
        finish(jillclimb_bigint_format::with_decimal(
            &host,
            &mut budget,
            value,
            read,
        ))
        .unwrap();
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        for capacity in [0, bytes - 1, bytes] {
            policy.set(Resource::MemoryBytes, Limit::Finite(capacity));
            let mut meter = Budget::new(&policy);
            let result = finish(jillclimb_bigint_format::with_decimal(
                &host, &mut meter, value, read,
            ));
            if capacity == bytes {
                result.unwrap();
            } else {
                assert_eq!(result, Err(Fault::Exhausted(Resource::MemoryBytes)));
            }
            assert_eq!(meter.used(Resource::MemoryBytes), 0);
        }
    }
}

/// A buffer that fits just the magnitude lacks room for the sign.
/// Retrying after any short write must produce the exact signed spelling.
#[test]
fn bounded_decimal() {
    let host = Provider {
        refuse: true,
        ..Provider::default()
    };
    let value = BigInt::new(true, &[0, 0, 1]).unwrap();
    let digits = b"-18446744073709551616".map(u16::from);
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut scratch = [0xffff; 22];
        for length in 0..digits.len() {
            assert_eq!(
                finish(jillclimb_bigint_format::decimal(
                    &host,
                    &mut budget,
                    value,
                    &mut scratch[..length]
                )),
                Err(Fault::Capacity)
            );
            let result = finish(jillclimb_bigint_format::decimal(
                &host,
                &mut budget,
                value,
                &mut scratch[..digits.len()],
            ));
            assert_eq!(result.unwrap(), digits);
        }
        assert_eq!(
            finish(jillclimb_bigint_format::decimal(
                &host,
                &mut budget,
                value,
                &mut scratch
            ))
            .unwrap(),
            digits
        );
        assert_eq!(scratch[digits.len()], 0xffff);
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
}

/// Cancellation while suspended prevents publication and releases scratch
/// memory, even with all quotas disabled.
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
            let mut pending = pin!(jillclimb_bigint_format::with_decimal(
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
        host.cancelled.store(false, Relaxed);
        assert_eq!(budget.check(&host), Err(Fault::Cancelled));
    }
}

/// Every radix admits the quadratic conversion before it starts.
/// A full grant equal to the actual cost must always finish.
#[test]
fn digit_admission_fits_exact_grants() {
    let host = Provider::default();
    let large = BigInt::new(false, &[u32::MAX; 32]).unwrap();
    for base in 2..=36 {
        let radix = Radix::new(base).unwrap();
        for value in [
            BigInt::ZERO,
            BigInt::new(false, &[1]).unwrap(),
            BigInt::new(false, &[u32::MAX]).unwrap(),
            BigInt::new(true, &[0, 1]).unwrap(),
            large,
        ] {
            let mut policy = Policy::permissive();
            let mut budget = Budget::new(&policy);
            let mut heap = Heap::new();
            let id = finish(format(&host, &mut budget, &mut heap, value, radix)).unwrap();
            let text = heap.string(id).unwrap();
            let cost = budget.used(Resource::Fuel);
            policy.set(Resource::Fuel, Limit::Finite(cost));
            let mut budget = Budget::new(&policy);
            budget.start_execution();
            let mut heap = Heap::new();
            let id = finish(format(&host, &mut budget, &mut heap, value, radix)).unwrap();
            assert_eq!(heap.string(id).unwrap(), text);
            assert_eq!(budget.used(Resource::Fuel), cost);
            if value.limbs().len() == 32 {
                policy.set(Resource::Fuel, Limit::Finite(cost / 2));
                let mut budget = Budget::new(&policy);
                budget.start_execution();
                let mut heap = Heap::new();
                assert!(
                    pin!(format(&host, &mut budget, &mut heap, value, radix))
                        .poll(&mut Context::from_waker(Waker::noop()))
                        .is_pending()
                );
                assert!(budget.used(Resource::Fuel) < cost / 2);
                // Each all-ones prefix has exactly ceil(bits / log2(radix))
                // digits. Check the grant with an independent logarithm.
                let visits = (1..=32)
                    .map(|n| (f64::from(n * 32) / f64::from(radix.base()).log2()).ceil())
                    .sum::<f64>();
                let available = cost / 2 - budget.used(Resource::Fuel);
                let required = available + host.minimum.load(Relaxed);
                let setup = 2 + capacity::<fmt::Error>(value, radix).unwrap();
                let admitted = f64::from(u32::try_from(required - setup).unwrap());
                assert!((visits..=visits + 32.0).contains(&admitted));
                assert_eq!(heap.string(StringId::new(0)), Err(Fault::InvalidState));
            }
        }
    }
}
