#![forbid(unsafe_code)]
#![cfg(test)]

use std::cell::Cell;
use std::fmt;
use std::future::poll_fn;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use bigint::{Arithmetic, BigInt, Error};
use bigint_store::{BigIntHost, BigInts};
use policy::{Budget, Fault, Host, Limit, Policy, Resource};
use value::BigIntId;

#[derive(Default)]
struct TestHost {
    cancelled: Cell<bool>,
    calls: Cell<usize>,
    failure: Cell<Option<(usize, Failure)>>,
}

impl Host for TestHost {
    type Error = fmt::Error;

    fn cancelled(&self) -> bool {
        self.cancelled.get()
    }
}

impl BigIntHost for TestHost {
    type BigIntBuffer = Vec<u32>;

    async fn bigint_buffer(&self, mut count: usize) -> Result<Vec<u32>, fmt::Error> {
        let current = self.calls.get();
        self.calls.set(current + 1);
        if let Some((call, failure)) = self.failure.get()
            && current == call
        {
            match failure {
                Failure::Short => count -= 1,
                Failure::Long => count += 1,
                Failure::Refuse => return Err(fmt::Error),
                Failure::Pause => {
                    let mut suspended = false;
                    poll_fn(|context| {
                        if suspended {
                            return Poll::Ready(());
                        }
                        suspended = true;
                        context.waker().wake_by_ref();
                        Poll::Pending
                    })
                    .await;
                }
            }
        }
        let mut buffer = Vec::new();
        buffer.try_reserve_exact(count).map_err(|_| fmt::Error)?;
        buffer.resize(count, u32::MAX);
        Ok(buffer)
    }
}

#[derive(Clone, Copy)]
enum Failure {
    Short,
    Long,
    Refuse,
    Pause,
}

fn finish<F>(future: F) -> F::Output
where
    F: Future,
{
    let Poll::Ready(value) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("unexpected suspension");
    };
    value
}

async fn double(
    table: &mut BigInts<TestHost>,
    host: &TestHost,
    budget: &mut Budget,
) -> Result<BigIntId, Error<Fault<fmt::Error>>> {
    table
        .create(host, budget, 2, |table, dest, budget| {
            let one = table.get(BigIntId::new(1)).map_err(Error::Interrupted)?;
            Arithmetic::Add.apply(one, one, dest, &mut || {
                budget.charge(host, Resource::Fuel, 1)
            })
        })
        .await
}

/// Zero always exists. Repeated equal values reuse their handle after growth,
/// while signs and low limbs distinguish unequal values.
#[test]
fn identity() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut table = BigInts::new();
    let zero = finish(table.intern(&host, &mut budget, BigInt::ZERO)).unwrap();
    assert_eq!(zero.index(), 0);
    assert!(table.contains(zero));
    assert_eq!(host.calls.get(), 0);
    let a = BigInt::new(false, &[0, 0, 7]).unwrap();
    let b = BigInt::new(false, &[1, 0, 7]).unwrap();
    for _ in 0..2 {
        for (id, value) in [(1, a), (2, b), (3, a.negated())] {
            let handle = finish(table.intern(&host, &mut budget, value)).unwrap();
            assert_eq!(handle.index(), id);
            assert_eq!(table.get(handle).unwrap().limbs(), value.limbs());
            assert_eq!(table.get(handle).unwrap().negative(), value.negative());
        }
    }
    assert_eq!(host.calls.get(), 3);
    assert_eq!(budget.used(Resource::MemoryBytes), 48);
    assert!(!table.contains(BigIntId::new(4)));
    assert_eq!(
        table.get(BigIntId::new(u32::MAX)).unwrap_err(),
        Fault::InvalidState
    );
}

fn populated(policy: &Policy) -> (TestHost, Budget, BigInts<TestHost>) {
    let host = TestHost::default();
    let mut budget = Budget::new(policy);
    let mut table = BigInts::new();
    assert_eq!(
        finish(table.intern(&host, &mut budget, BigInt::ONE))
            .unwrap()
            .index(),
        1
    );
    (host, budget, table)
}

fn retained(table: &BigInts<TestHost>, budget: &Budget) {
    assert_eq!(table.get(BigIntId::new(1)).unwrap().limbs(), [1]);
    assert!(!table.contains(BigIntId::new(2)));
    assert_eq!(budget.used(Resource::MemoryBytes), 8);
    assert_eq!(budget.used(Resource::HostOperations), 0);
}

/// Invalid capacity and host failure at either reservation preserve the table,
/// return the original failure, and permit a retry under either policy.
#[test]
fn host_failure() {
    for policy in [Policy::default(), Policy::permissive()] {
        for request in [1, 2] {
            for (failure, expected) in [
                (Failure::Refuse, Fault::Host(fmt::Error)),
                (Failure::Short, Fault::Capacity),
                (Failure::Long, Fault::Capacity),
            ] {
                let (host, mut budget, mut table) = populated(&policy);
                host.failure.set(Some((request, failure)));
                assert_eq!(
                    finish(double(&mut table, &host, &mut budget)),
                    Err(Error::Interrupted(expected))
                );
                retained(&table, &budget);
                assert_eq!(
                    finish(double(&mut table, &host, &mut budget))
                        .unwrap()
                        .index(),
                    2
                );
                assert_eq!(budget.used(Resource::MemoryBytes), 16);
            }
        }
    }
}

/// Dropping a suspended request or cancelling during suspension tears down
/// both reservations. Cancellation stays latched even for trusted code.
#[test]
fn suspension() {
    for policy in [Policy::default(), Policy::permissive()] {
        for request in [1, 2] {
            for cancel in [true, false] {
                let (host, mut budget, mut table) = populated(&policy);
                host.failure.set(Some((request, Failure::Pause)));
                {
                    let mut future = pin!(double(&mut table, &host, &mut budget));
                    let mut context = Context::from_waker(Waker::noop());
                    assert!(future.as_mut().poll(&mut context).is_pending());
                    if cancel {
                        host.cancelled.set(true);
                        assert_eq!(
                            future.poll(&mut context),
                            Poll::Ready(Err(Error::Interrupted(Fault::Cancelled)))
                        );
                    }
                }
                retained(&table, &budget);
                host.cancelled.set(false);
                let result = finish(double(&mut table, &host, &mut budget));
                if cancel {
                    assert_eq!(result, Err(Error::Interrupted(Fault::Cancelled)));
                } else {
                    assert_eq!(result.unwrap().index(), 2);
                }
            }
        }
    }
}

/// Peak memory includes existing words, scratch and the replacement.
/// Work interrupted during the replacement copy never publishes a new ID.
#[test]
fn meter() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut policy = policy;
        policy.set(Resource::MemoryBytes, Limit::Finite(32));
        let (host, mut budget, mut table) = populated(&policy);
        let before = budget.used(Resource::Fuel);
        let id = finish(double(&mut table, &host, &mut budget)).unwrap();
        assert_eq!(table.get(id).unwrap().limbs(), [2]);
        assert_eq!(budget.used(Resource::MemoryBytes), 16);
        let after = budget.used(Resource::Fuel);
        for limit in before..after {
            policy.set(Resource::Fuel, Limit::Finite(limit));
            let (host, mut budget, mut table) = populated(&policy);
            assert_eq!(
                finish(double(&mut table, &host, &mut budget)),
                Err(Error::Interrupted(Fault::Exhausted(Resource::Fuel)))
            );
            retained(&table, &budget);
        }
        policy.set(Resource::Fuel, Limit::Finite(after));
        policy.set(Resource::MemoryBytes, Limit::Finite(31));
        let (host, mut budget, mut table) = populated(&policy);
        assert_eq!(
            finish(double(&mut table, &host, &mut budget)),
            Err(Error::Interrupted(Fault::Exhausted(Resource::MemoryBytes)))
        );
        retained(&table, &budget);
    }
}

/// Reading a typed view respects signedness. Writes discard bits above 64
/// and reduce negative values modulo 2⁶⁴.
#[test]
fn binary_views() {
    let (host, mut budget, mut table) = populated(&Policy::default());
    for bits in [0, 1, u64::MAX, 1 << 63, 1 << 32, 0x8000_0012_3456_789a] {
        for signed in [false, true] {
            let id = finish(table.intern64(&host, &mut budget, bits, signed)).unwrap();
            assert_eq!(table.get(id).unwrap().negative(), signed && bits >> 63 != 0);
            assert_eq!(table.bits64(id).unwrap(), bits);
        }
    }
    let wide = BigInt::new(true, &[1, 0, 5]).unwrap();
    let id = finish(table.intern(&host, &mut budget, wide)).unwrap();
    assert_eq!(table.bits64(id).unwrap(), u64::MAX);
    assert_eq!(
        table.bits64(BigIntId::new(u32::MAX)),
        Err(Fault::InvalidState)
    );
}
