#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::VecDeque;
use std::fmt;
use std::future::poll_fn;
use std::pin::pin;
use std::sync::Mutex;
use std::sync::atomic::{
    AtomicBool, AtomicU64, AtomicUsize,
    Ordering::{Relaxed, SeqCst},
};
use std::task::{Context, Poll, Waker};

use jillclimb_bigint::{Arithmetic, BigInt, Error};
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_policy::{Budget, Fault, Host, Limit, OwnedBudget, Policy, Resource};
use jillclimb_snapshot::{
    Atom, Checkpoint, Decoder, Encoder, Reader, SnapshotError, SnapshotRecordError, Writer,
};
use jillclimb_value::BigIntId;

#[derive(Default)]
struct TestHost {
    cancelled: AtomicBool,
    calls: AtomicUsize,
    checks: AtomicUsize,
    cancel_at: AtomicUsize,
    failure: Mutex<Option<(usize, Failure)>>,
}

impl Host for TestHost {
    type Error = fmt::Error;

    fn cancelled(&self) -> bool {
        let check = self.checks.fetch_add(1, Relaxed) + 1;
        self.cancelled.load(Relaxed) || check == self.cancel_at.load(Relaxed)
    }
}

impl BigIntHost for TestHost {
    type BigIntBuffer = Vec<u32>;

    async fn bigint_buffer(&self, mut count: usize) -> Result<Vec<u32>, fmt::Error> {
        let current = self.calls.fetch_add(1, Relaxed);
        let failure = *self.failure.lock().unwrap();
        if let Some((call, failure)) = failure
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

#[derive(Clone, Default)]
struct Stream(VecDeque<Atom>);

impl Writer for Stream {
    type Error = fmt::Error;

    fn write(&mut self, atom: Atom) -> Result<(), fmt::Error> {
        self.0.try_reserve(1).map_err(|_| fmt::Error)?;
        self.0.push_back(atom);
        Ok(())
    }
}

impl Reader for Stream {
    type Error = fmt::Error;

    fn read(&mut self) -> Result<Option<Atom>, fmt::Error> {
        Ok(self.0.pop_front())
    }
}

struct Wide(TestHost);

impl Host for Wide {
    type Error = Refusal;

    fn cancelled(&self) -> bool {
        self.0.cancelled()
    }
}

impl BigIntHost for Wide {
    type BigIntBuffer = Vec<u32>;

    async fn bigint_buffer(&self, count: usize) -> Result<Vec<u32>, Refusal> {
        self.0
            .bigint_buffer(count)
            .await
            .map_err(|_| Refusal([count; 16]))
    }
}

struct ReadLimit {
    stream: Stream,
    stop: usize,
}

impl Reader for ReadLimit {
    type Error = Refusal;

    fn read(&mut self) -> Result<Option<Atom>, Refusal> {
        if self.stream.0.len() == self.stop {
            return Err(Refusal([self.stop; 16]));
        }
        Ok(self.stream.0.pop_front())
    }
}

#[derive(Debug, Eq, PartialEq)]
struct Refusal([usize; 16]);

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("request refused")
    }
}

impl std::error::Error for Refusal {}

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
        .create(host, budget, 2, |table, dest, mut meter| {
            let one = table.get(BigIntId::new(1)).map_err(Error::Interrupted)?;
            finish(
                Arithmetic::Add
                    .plan(one, one)
                    .unwrap()
                    .apply(dest, &mut || meter.charge()),
            )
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
    assert_eq!(host.calls.load(Relaxed), 0);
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
    assert_eq!(host.calls.load(Relaxed), 3);
    assert_eq!(budget.used(Resource::MemoryBytes), 48);
    assert!(!table.contains(BigIntId::new(4)));
    assert_eq!(
        table.get(BigIntId::new(u32::MAX)).unwrap_err(),
        Fault::InvalidState
    );
}

/// Read-only lookups borrow the table for the lifetime of the result.
/// They preserve sign and magnitude and reject IDs outside the realm.
#[test]
fn read_only_table() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut table = BigInts::new();
        let zero = table
            .view()
            .unwrap()
            .get::<fmt::Error>(BigIntId::new(0))
            .unwrap();
        assert!(zero.limbs().is_empty());
        let id = finish(table.intern_i128(&host, &mut budget, i128::MIN)).unwrap();
        let value = table.view().unwrap().get::<fmt::Error>(id).unwrap();
        assert!(value.negative());
        assert_eq!(value.limbs(), [0, 0, 0, 0x8000_0000]);
        for invalid in [2, u32::MAX] {
            assert_eq!(
                table
                    .view()
                    .unwrap()
                    .get::<fmt::Error>(BigIntId::new(invalid))
                    .unwrap_err(),
                Fault::InvalidState
            );
        }
        assert_eq!(host.calls.load(Relaxed), 1);
        assert_eq!(budget.used(Resource::MemoryBytes), 20);
    }
}

fn populated(policy: &Policy) -> (TestHost, OwnedBudget, BigInts<TestHost>) {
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
                *host.failure.lock().unwrap() = Some((request, failure));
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

/// Dropping a suspended request or cancelling during suspension releases
/// provisional storage. Cancellation stays latched even for trusted code.
#[test]
fn suspension() {
    for policy in [Policy::default(), Policy::permissive()] {
        for request in [1, 2] {
            for cancel in [true, false] {
                let (host, mut budget, mut table) = populated(&policy);
                *host.failure.lock().unwrap() = Some((request, Failure::Pause));
                {
                    let mut future = pin!(double(&mut table, &host, &mut budget));
                    let mut context = Context::from_waker(Waker::noop());
                    assert!(future.as_mut().poll(&mut context).is_pending());
                    if cancel {
                        host.cancelled.store(true, Relaxed);
                        assert_eq!(
                            future.poll(&mut context),
                            Poll::Ready(Err(Error::Interrupted(Fault::Cancelled)))
                        );
                    }
                }
                retained(&table, &budget);
                host.cancelled.store(false, Relaxed);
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

fn save(host: &TestHost, budget: &Budget, table: &BigInts<TestHost>) -> (Stream, Checkpoint) {
    let mut stream = Stream::default();
    let mut encoder = Encoder::new(host, &mut stream, budget, 1).unwrap();
    table.write_snapshot(&mut encoder).unwrap();
    let checkpoint = encoder.finish().unwrap();
    (stream, checkpoint)
}

/// Restoration preserves IDs, spent budget, memory charge and the fuel
/// consumed by later calculations. Empty storage requires no host call.
#[test]
fn restore() {
    let (host, mut budget, mut table) = populated(&Policy::default());
    let wide = BigInt::new(true, &[0, 1, 42]).unwrap();
    let id = finish(table.intern(&host, &mut budget, wide)).unwrap();
    let (mut stream, checkpoint) = save(&host, &budget, &table);
    let (mut input, mut copied) =
        Decoder::new(&host, &mut stream, &checkpoint, &Policy::permissive(), 1).unwrap();
    let mut restored = finish(BigInts::read_snapshot(&host, &mut copied, &mut input)).unwrap();
    input.finish().unwrap();
    let value = restored.get(id).unwrap();
    assert!(value.negative());
    assert_eq!(value.limbs(), wide.limbs());
    assert_eq!(
        finish(double(&mut table, &host, &mut budget)),
        finish(double(&mut restored, &host, &mut copied))
    );
    for &resource in Resource::ALL {
        assert_eq!(budget.used(resource), copied.used(resource));
    }

    let host = TestHost::default();
    let (mut stream, checkpoint) = save(&host, &Budget::new(&Policy::default()), &BigInts::new());
    let (mut input, mut copied) =
        Decoder::new(&host, &mut stream, &checkpoint, &Policy::default(), 1).unwrap();
    let empty = finish(BigInts::read_snapshot(&host, &mut copied, &mut input)).unwrap();
    input.finish().unwrap();
    assert!(!empty.contains(BigIntId::new(1)));
    assert_eq!(host.calls.load(Relaxed), 0);
}

/// Index growth must pay to initialize all words before asking the host
/// to allocate them, even when there is enough fuel to search the table.
#[test]
fn growth_checks_fuel_before_allocation() {
    let host = TestHost::default();
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(10_000));
    let mut budget = Budget::new(&policy);
    let mut table = BigInts::new();
    for i in 1..=32 {
        finish(table.intern64(&host, &mut budget, i, false)).unwrap();
    }
    let calls = host.calls.load(Relaxed);
    let spend = 10_000 - budget.used(Resource::Fuel) - 128;
    budget.charge(&host, Resource::Fuel, spend).unwrap();
    assert_eq!(
        finish(table.intern64(&host, &mut budget, 33, false)),
        Err(Fault::Exhausted(Resource::Fuel))
    );
    assert_eq!(host.calls.load(Relaxed), calls);
}

/// Rebuilding the index preserves IDs, future charges and duplicate rejection.
#[test]
fn restore_indexed() {
    for policy in [Policy::bounded(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut table = BigInts::new();
        for i in 1..=1000 {
            let id = finish(table.intern64(&host, &mut budget, u64::from(i), false)).unwrap();
            assert_eq!(id, BigIntId::new(i));
        }
        // Both allocation count and metered work exclude a full copy per insert.
        assert!(host.calls.load(Relaxed) < 64);
        assert!(budget.used(Resource::Fuel) < 100_000);
        let (mut stream, checkpoint) = save(&host, &budget, &table);
        let mut corrupt = stream.clone();
        let (mut input, mut copied) =
            Decoder::new(&host, &mut stream, &checkpoint, &policy, 1).unwrap();
        let mut restored = finish(BigInts::read_snapshot(&host, &mut copied, &mut input)).unwrap();
        input.finish().unwrap();
        for i in [-1, 500, i128::MIN, i128::MAX, 1, -1] {
            let id = finish(table.intern_i128(&host, &mut budget, i)).unwrap();
            assert_eq!(
                finish(restored.intern_i128(&host, &mut copied, i)).unwrap(),
                id
            );
        }
        for &resource in Resource::ALL {
            assert_eq!(budget.used(resource), copied.used(resource));
        }
        corrupt.0[8] = corrupt.0[5];
        let (mut input, mut copied) =
            Decoder::new(&host, &mut corrupt, &checkpoint, &policy, 1).unwrap();
        assert!(matches!(
            finish(BigInts::read_snapshot(&host, &mut copied, &mut input)),
            Err(SnapshotError::Invalid)
        ));
        assert_eq!(copied.used(Resource::MemoryBytes), 0);
    }
}

/// Dropped or rejected provisional writes leave both the ID and bucket reusable.
#[test]
fn discard_indexed_append() {
    for policy in [Policy::bounded(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut table = BigInts::new();
        for i in 1..=33 {
            finish(table.intern64(&host, &mut budget, i, false)).unwrap();
        }
        let allocated = host.calls.load(Relaxed);
        let bytes = budget.used(Resource::MemoryBytes);
        drop(finish(table.prepare64(&host, &mut budget, u64::MAX, false)).unwrap());
        let prepared = finish(table.prepare64(&host, &mut budget, 35, false)).unwrap();
        assert_eq!(prepared.commit_if(|| false).unwrap(), None);
        assert!(!table.contains(BigIntId::new(34)));
        for i in [34, 35, 34, 35] {
            let id = finish(table.intern64(&host, &mut budget, u64::from(i), false)).unwrap();
            assert_eq!(id, BigIntId::new(i));
        }
        assert_eq!(host.calls.load(Relaxed), allocated);
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    }
}

/// A tight peak budget retains the original compact representation and snapshot.
#[test]
fn restore_large_compact() {
    let mut policy = Policy::bounded();
    policy.set(Resource::MemoryBytes, Limit::Finite(33 * 8 + 32 * 8));
    let host = TestHost::default();
    let mut budget = Budget::new(&policy);
    let mut table = BigInts::new();
    for i in 1..=33 {
        finish(table.intern64(&host, &mut budget, i, false)).unwrap();
    }
    let (mut stream, checkpoint) = save(&host, &budget, &table);
    assert_eq!(stream.0[1], Atom::U32(33));
    // One temporary ID per entry, refunded whether verification succeeds
    // or fails. A refused scratch buffer must not retain the main table.
    let peak = 33 * (8 + 4);
    policy.set(Resource::MemoryBytes, Limit::Finite(peak - 1));
    let mut limited = stream.clone();
    let (mut input, mut copied) =
        Decoder::new(&host, &mut limited, &checkpoint, &policy, 1).unwrap();
    assert!(matches!(
        finish(BigInts::read_snapshot(&host, &mut copied, &mut input)),
        Err(SnapshotError::Fault(Fault::Exhausted(
            Resource::MemoryBytes
        )))
    ));
    assert_eq!(copied.used(Resource::MemoryBytes), 0);
    policy.set(Resource::MemoryBytes, Limit::Finite(peak));
    let (mut input, mut copied) =
        Decoder::new(&host, &mut stream, &checkpoint, &policy, 1).unwrap();
    let restored = finish(BigInts::read_snapshot(&host, &mut copied, &mut input)).unwrap();
    input.finish().unwrap();
    assert_eq!(copied.used(Resource::MemoryBytes), 33 * 8);
    assert_eq!(restored.bits64(BigIntId::new(33)).unwrap(), 33);
}

// Each case comes from a real table. Count cancellation checks separately
// from construction and from guest fuel, which restore must not consume.
fn restore_work(count: u32, indexed: bool) -> usize {
    let host = TestHost::default();
    let mut policy = Policy::permissive();
    if !indexed {
        // Enough for both exact tables during growth, but not spare buckets.
        policy.set(
            Resource::MemoryBytes,
            Limit::Finite(usize::try_from(count).unwrap() * 16),
        );
    }
    let mut budget = Budget::new(&policy);
    let mut table = BigInts::new();
    for i in 1..=count {
        // Cancel the first hash step with the second limb. The common
        // folded hash is 0xffff, so the cluster wraps around slot zero.
        let high = (2_166_136_261 ^ i).wrapping_mul(16_777_619) ^ 0x95f3_51f3;
        let bits = if indexed {
            (u64::from(high) << 32) | u64::from(i)
        } else {
            u64::from(i)
        };
        let id = finish(table.intern64(&host, &mut budget, bits, false)).unwrap();
        assert_eq!(id.index(), i);
    }
    let (mut stream, checkpoint) = save(&host, &budget, &table);
    let original = stream.clone();
    assert_eq!(stream.0[1], Atom::U32(count | (u32::from(indexed) << 31)));
    if indexed {
        // Even the worst cluster must fit into the existing allocation.
        policy.set(
            Resource::MemoryBytes,
            Limit::Finite(budget.used(Resource::MemoryBytes)),
        );
    }
    let (mut input, mut copied) =
        Decoder::new(&host, &mut stream, &checkpoint, &policy, 1).unwrap();
    host.checks.store(0, Relaxed);
    let mut restored = finish(BigInts::read_snapshot(&host, &mut copied, &mut input)).unwrap();
    let checks = host.checks.load(Relaxed);
    input.finish().unwrap();
    let (encoded, _) = save(&host, &copied, &restored);
    assert_eq!(encoded.0, original.0);
    for &resource in Resource::ALL {
        assert_eq!(copied.used(resource), budget.used(resource));
    }
    // The first and last probes must pay exactly the live table's cost.
    for i in [1, count, count / 2] {
        let bits = table.bits64(BigIntId::new(i)).unwrap();
        let expected = finish(table.intern64(&host, &mut budget, bits, false)).unwrap();
        let actual = finish(restored.intern64(&host, &mut copied, bits, false)).unwrap();
        assert_eq!(actual, expected);
        assert_eq!(copied.used(Resource::Fuel), budget.used(Resource::Fuel));
    }
    // Interrupt the final uniqueness scan or bucket cleanup, after the last
    // atom. Even a single cancelled poll must leave the decoder stopped.
    let mut interrupted = original.clone();
    let (mut input, mut partial) =
        Decoder::new(&host, &mut interrupted, &checkpoint, &policy, 1).unwrap();
    host.checks.store(0, Relaxed);
    host.cancel_at
        .store(checks - usize::try_from(count).unwrap(), Relaxed);
    assert!(matches!(
        finish(BigInts::read_snapshot(&host, &mut partial, &mut input)),
        Err(SnapshotError::Fault(Fault::Cancelled))
    ));
    assert_eq!(input.check(), Err(SnapshotError::Fault(Fault::Cancelled)));
    assert!(interrupted.0.is_empty());
    assert_eq!(partial.used(Resource::MemoryBytes), 0);

    let mut corrupt = original;
    let limbs = if indexed { 2 } else { 1 };
    let last = corrupt.0.len() - limbs;
    for offset in 0..limbs {
        corrupt.0[last + offset] = corrupt.0[5 + offset];
    }
    let (mut input, mut copied) =
        Decoder::new(&host, &mut corrupt, &checkpoint, &policy, 1).unwrap();
    assert!(matches!(
        finish(BigInts::read_snapshot(&host, &mut copied, &mut input)),
        Err(SnapshotError::Invalid)
    ));
    assert_eq!(copied.used(Resource::MemoryBytes), 0);
    checks
}

/// Compact storage must not entail checking every pair for duplicate values.
#[test]
fn compact_restore_work() {
    let [small, large] = [512, 1024].map(|count| restore_work(count, false));
    assert!(2 * large <= 5 * small, "small: {small}, large: {large}");
}

/// Rebuilding an index must not walk the same colliding prefix for each ID.
#[test]
fn colliding_restore_work() {
    let [small, large] = [512, 1024].map(|count| restore_work(count, true));
    assert!(2 * large <= 5 * small, "small: {small}, large: {large}");
}

/// Every width and sign group keeps the ID and lookup cost of each member.
#[test]
fn restore_mixed_widths() {
    let host = TestHost::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut table = BigInts::new();
    let mut values = Vec::new();
    for i in 1..=65 {
        let mut words = vec![7; 1 + i % 11];
        words[0] = u32::try_from(i).unwrap();
        for sign in [true, false] {
            let value = BigInt::new(sign, &words).unwrap();
            let id = finish(table.intern(&host, &mut budget, value)).unwrap();
            values.push((sign, words.clone(), id));
        }
    }
    let (mut stream, checkpoint) = save(&host, &budget, &table);
    let (mut input, mut copied) =
        Decoder::new(&host, &mut stream, &checkpoint, &policy, 1).unwrap();
    let mut restored = finish(BigInts::read_snapshot(&host, &mut copied, &mut input)).unwrap();
    input.finish().unwrap();
    for (sign, words, id) in values {
        let value = BigInt::new(sign, &words).unwrap();
        assert_eq!(finish(table.intern(&host, &mut budget, value)).unwrap(), id);
        assert_eq!(
            finish(restored.intern(&host, &mut copied, value)).unwrap(),
            id
        );
        assert_eq!(budget.used(Resource::Fuel), copied.used(Resource::Fuel));
    }
}

/// Duplicate IDs, padded or empty magnitudes, forged signs and oversized
/// records are rejected without retaining a reservation.
#[test]
fn reject_forged_snapshot() {
    let (host, mut budget, mut table) = populated(&Policy::permissive());
    finish(table.intern(&host, &mut budget, BigInt::NEG_ONE)).unwrap();
    let (stream, checkpoint) = save(&host, &budget, &table);
    for (index, atom) in [
        // Neither entry count accounts for all the claimed limbs.
        (1, Atom::U32(0)),
        (1, Atom::U32(1)),
        (1, Atom::U32(u32::MAX)),
        (2, Atom::U64(u64::MAX)),
        (3, Atom::U8(2)),
        (4, Atom::U64(0)),
        (5, Atom::U32(0)),
        (6, Atom::U8(0)),
        (7, Atom::U64(2)),
        (8, Atom::U32(0)),
    ] {
        let mut input = stream.clone();
        input.0[index] = atom;
        let (mut decoder, mut budget) =
            Decoder::new(&host, &mut input, &checkpoint, &Policy::permissive(), 1).unwrap();
        let expected = if index == 3 {
            SnapshotError::Record(SnapshotRecordError::Flag)
        } else {
            SnapshotError::Invalid
        };
        assert_eq!(
            finish(BigInts::read_snapshot(&host, &mut budget, &mut decoder)).err(),
            Some(expected)
        );
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
    // This would fit in the remaining byte stream but exceeds the
    // trusted original storage charge.
    let mut input = stream;
    input.0[1] = Atom::U32(1);
    input.0[2] = Atom::U64(4);
    let calls = host.calls.load(Relaxed);
    let (mut decoder, mut budget) =
        Decoder::new(&host, &mut input, &checkpoint, &Policy::permissive(), 1).unwrap();
    assert!(matches!(
        finish(BigInts::read_snapshot(&host, &mut budget, &mut decoder)),
        Err(SnapshotError::Record(SnapshotRecordError::Usage(
            Resource::MemoryBytes
        )))
    ));
    assert_eq!(host.calls.load(Relaxed), calls);
}

/// Restoring distinct signs checks the exact memory limit and preserves fuel.
#[test]
fn restore_quota() {
    let (host, mut budget, mut table) = populated(&Policy::permissive());
    finish(table.intern(&host, &mut budget, BigInt::NEG_ONE)).unwrap();
    let (stream, checkpoint) = save(&host, &budget, &table);
    let bound = 16;
    for limit in [0, bound - 1, bound] {
        let mut policy = Policy::permissive();
        policy.set(Resource::MemoryBytes, Limit::Finite(limit));
        let mut copy = stream.clone();
        let (mut input, mut restored) =
            Decoder::new(&host, &mut copy, &checkpoint, &policy, 1).unwrap();
        let result = finish(BigInts::read_snapshot(&host, &mut restored, &mut input));
        if limit < bound {
            assert!(matches!(
                result,
                Err(SnapshotError::Fault(Fault::Exhausted(
                    Resource::MemoryBytes
                )))
            ));
            assert_eq!(restored.used(Resource::MemoryBytes), 0);
        } else {
            result.unwrap();
            input.finish().unwrap();
            assert_eq!(restored.used(Resource::MemoryBytes), 16);
        }
        assert_eq!(restored.used(Resource::Fuel), budget.used(Resource::Fuel));
    }
}

/// The sole restore allocation has the same refusal, capacity, suspension
/// and cancellation guarantees as scratch and realm storage.
#[test]
fn restore_failures() {
    for policy in [Policy::default(), Policy::permissive()] {
        let (host, budget, table) = populated(&policy);
        let (stream, checkpoint) = save(&host, &budget, &table);
        for failure in [
            Failure::Refuse,
            Failure::Short,
            Failure::Long,
            Failure::Pause,
        ] {
            *host.failure.lock().unwrap() = Some((host.calls.load(Relaxed), failure));
            let mut copy = stream.clone();
            let (mut input, mut restored) =
                Decoder::new(&host, &mut copy, &checkpoint, &policy, 1).unwrap();
            {
                let mut context = Context::from_waker(Waker::noop());
                let mut future = pin!(BigInts::read_snapshot(&host, &mut restored, &mut input));
                let expected = match failure {
                    Failure::Short | Failure::Long => Fault::Capacity,
                    Failure::Refuse => Fault::Host(fmt::Error),
                    Failure::Pause => {
                        assert!(future.as_mut().poll(&mut context).is_pending());
                        host.cancelled.store(true, Relaxed);
                        Fault::Cancelled
                    }
                };
                assert!(
                    matches!(future.poll(&mut context), Poll::Ready(Err(SnapshotError::Fault(error))) if error == expected)
                );
            }
            host.cancelled.store(false, Relaxed);
            assert_eq!(restored.used(Resource::MemoryBytes), 0);
        }
        let mut copy = stream;
        let (mut input, mut restored) =
            Decoder::new(&host, &mut copy, &checkpoint, &policy, 1).unwrap();
        let table = finish(BigInts::read_snapshot(&host, &mut restored, &mut input)).unwrap();
        retained(&table, &restored);
    }
}

/// Dropped staging retains work charges but neither storage nor an ID.
/// Only retry and successful publication return the canonical identity.
#[test]
fn dependent_write() {
    for policy in [Policy::default(), Policy::permissive()] {
        let (host, mut budget, mut table) = populated(&policy);
        for (bits, id, peak) in [(0, 0, 8), (1, 1, 8), (u64::MAX, 2, 24)] {
            let before = budget.used(Resource::Fuel);
            let prepared = finish(table.prepare64(&host, &mut budget, bits, true)).unwrap();
            assert_eq!(prepared.budget().used(Resource::MemoryBytes), peak);
            let spent = prepared.budget().used(Resource::Fuel);
            assert!(spent >= before);
            drop(prepared);
            assert_eq!(budget.used(Resource::Fuel), spent);
            retained(&table, &budget);
            let value = finish(table.intern64(&host, &mut budget, bits, true)).unwrap();
            assert_eq!(value.index(), id);
            assert_eq!(table.bits64(value).unwrap(), bits);
        }
        assert_eq!(budget.used(Resource::MemoryBytes), 16);
        assert_eq!(host.calls.load(Relaxed), 3);
    }
}

/// Cancellation inside staging must abort publication even if the writer
/// has produced a result, including paths which reuse an existing handle.
#[test]
fn cancelled_stage() {
    for policy in [Policy::default(), Policy::permissive()] {
        for bits in [0, 1, 2] {
            let (host, mut budget, mut table) = populated(&policy);
            let prepared = finish(table.prepare64(&host, &mut budget, bits, false)).unwrap();
            host.cancelled.store(true, Relaxed);
            let result = prepared.commit(|| panic!("cancelled publication"));
            assert_eq!(result, Err(Fault::Cancelled));
            retained(&table, &budget);
        }
        let (host, mut budget, mut table) = populated(&policy);
        *host.failure.lock().unwrap() = Some((1, Failure::Short));
        assert!(matches!(
            finish(table.prepare64(&host, &mut budget, 2, false)),
            Err(Fault::Capacity)
        ));
        retained(&table, &budget);
    }
}

/// Losing a compare-and-exchange after suspension spends fuel but
/// publishes no ID. A retry returns precisely the bits it replaces.
#[test]
fn conditional_commit() {
    for policy in [Policy::default(), Policy::permissive()] {
        let (host, mut budget, mut table) = populated(&policy);
        let word = AtomicU64::new(10);
        let before = budget.used(Resource::Fuel);
        let attempt = |value| word.compare_exchange(value, 0, SeqCst, SeqCst).is_ok();
        *host.failure.lock().unwrap() = Some((1, Failure::Pause));
        {
            let mut pending = pin!(table.prepare64(&host, &mut budget, 10, true));
            let mut context = Context::from_waker(Waker::noop());
            assert!(pending.as_mut().poll(&mut context).is_pending());
            std::thread::scope(|scope| {
                scope.spawn(|| word.store(u64::MAX, SeqCst));
            });
            let Poll::Ready(Ok(prepared)) = pending.poll(&mut context) else {
                panic!("integer reservation did not finish");
            };
            assert_eq!(prepared.commit_if(|| attempt(10)), Ok(None));
        }
        retained(&table, &budget);
        assert!(budget.used(Resource::Fuel) > before);
        let existing = finish(table.prepare64(&host, &mut budget, 1, true)).unwrap();
        assert_eq!(existing.commit_if(|| attempt(1)), Ok(None));
        retained(&table, &budget);
        let bits = word.load(SeqCst);
        assert_eq!(bits, u64::MAX);
        let pending = finish(table.prepare64(&host, &mut budget, bits, true)).unwrap();
        let id = pending.commit_if(|| attempt(bits)).unwrap().unwrap();
        assert_eq!(word.load(SeqCst), 0);
        assert_eq!(id, BigIntId::new(2));
        assert_eq!(table.bits64(id).unwrap(), bits);
        assert!(table.get(id).unwrap().negative());
        assert_eq!(budget.used(Resource::MemoryBytes), 16);
    }
}

/// Neither an existing nor a freshly staged result permits publication
/// after cancellation. Dropping a staged result also preserves the table.
#[test]
fn interrupted_commit() {
    for policy in [Policy::default(), Policy::permissive()] {
        for bits in [0, 1, u64::MAX] {
            let (host, mut budget, mut table) = populated(&policy);
            drop(finish(table.prepare64(&host, &mut budget, bits, false)).unwrap());
            retained(&table, &budget);
            let pending = finish(table.prepare64(&host, &mut budget, bits, false)).unwrap();
            host.cancelled.store(true, Relaxed);
            assert_eq!(
                pending.commit_if(|| panic!("cancelled write")),
                Err(Fault::Cancelled)
            );
            retained(&table, &budget);
        }
    }
}

/// Wide codec and host errors retain their payload and release the temporary
/// charge at every record boundary. A fresh restore can still grow the table.
#[test]
fn wide_failures_preserve_the_first_cause() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            for policy in [Policy::default(), Policy::permissive()] {
                let (source, mut spent, mut live) = populated(&policy);
                let wide = BigInt::new(true, &[3, 2, 1]).unwrap();
                let id = finish(live.intern(&source, &mut spent, wide)).unwrap();
                let (mut stream, checkpoint) = save(&source, &spent, &live);
                let host = Wide(TestHost::default());
                // The decoder reads the version before the table.
                for stop in 1..stream.0.len() {
                    let mut reader = ReadLimit {
                        stream: stream.clone(),
                        stop,
                    };
                    let (mut input, mut budget) =
                        Decoder::new(&host, &mut reader, &checkpoint, &policy, 1).unwrap();
                    let result = finish(BigInts::read_snapshot(&host, &mut budget, &mut input));
                    assert_eq!(
                        result.err(),
                        Some(SnapshotError::Codec(Refusal([stop; 16])))
                    );
                    assert_eq!(budget.used(Resource::MemoryBytes), 0);

                    assert_eq!(budget.used(Resource::Fuel), spent.used(Resource::Fuel));
                }
                let (mut input, mut budget) =
                    Decoder::new(&host, &mut stream, &checkpoint, &policy, 1).unwrap();
                let mut table =
                    finish(BigInts::read_snapshot(&host, &mut budget, &mut input)).unwrap();
                input.finish().unwrap();
                assert_eq!(finish(table.intern(&host, &mut budget, wide)).unwrap(), id);
                *host.0.failure.lock().unwrap() =
                    Some((host.0.calls.load(Relaxed), Failure::Refuse));
                assert_eq!(
                    finish(table.intern(&host, &mut budget, BigInt::NEG_ONE)),
                    Err(Fault::Host(Refusal([8; 16])))
                );
                assert!(table.get(id).unwrap().negative());
                assert_eq!(table.get(id).unwrap().limbs(), wide.limbs());
                assert_eq!(budget.used(Resource::MemoryBytes), 24);

                assert!(!table.contains(BigIntId::new(3)));
                assert_eq!(
                    finish(table.intern(&host, &mut budget, BigInt::NEG_ONE)).unwrap(),
                    BigIntId::new(3)
                );
                assert_eq!(budget.used(Resource::MemoryBytes), 32);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Reusing a stored ID needs the original payer and a live host,
/// but spends no fuel and allocates no limbs.
#[test]
fn conversion_identity() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut table = BigInts::new();
    let first = BigIntId::new(1);
    assert!(matches!(
        table.existing(&host, &mut budget, first),
        Err(Fault::InvalidState)
    ));
    assert_eq!(host.calls.load(Relaxed), 0);
    assert_eq!(
        finish(table.intern(&host, &mut budget, BigInt::ONE)),
        Ok(first)
    );
    let fuel = budget.used(Resource::Fuel);
    let live = budget.used(Resource::MemoryBytes);
    let mut peer = Budget::new(&Policy::default());
    assert!(matches!(
        table.existing(&host, &mut peer, first),
        Err(Fault::InvalidState)
    ));
    let stored = table.existing(&host, &mut budget, first).unwrap();
    assert_eq!(stored.commit(|| ()), Ok(first));
    let stored = table.existing(&host, &mut budget, first).unwrap();
    host.cancelled.store(true, Relaxed);
    assert_eq!(
        stored.commit(|| panic!("stopped conversion")),
        Err(Fault::Cancelled)
    );
    assert_eq!(budget.used(Resource::Fuel), fuel);
    assert_eq!(budget.used(Resource::MemoryBytes), live);
    assert_eq!(host.calls.load(Relaxed), 1);
}

/// A restored table cannot spend or serialize against its source meter.
#[test]
fn restored_storage_owner() {
    let policy = Policy::default();
    let (host, mut budget, mut table) = populated(&policy);
    let (mut stream, checkpoint) = save(&host, &budget, &table);
    let (mut input, mut copied) =
        Decoder::new(&host, &mut stream, &checkpoint, &policy, 1).unwrap();
    let mut restored = finish(BigInts::read_snapshot(&host, &mut copied, &mut input)).unwrap();
    input.finish().unwrap();
    let calls = host.calls.load(Relaxed);
    let fuel = budget.used(Resource::Fuel);
    let mut saved = Stream::default();
    let mut encoder = Encoder::new(&host, &mut saved, &budget, 1).unwrap();
    assert!(matches!(
        restored.write_snapshot(&mut encoder),
        Err(SnapshotError::Fault(Fault::InvalidState))
    ));
    table.write_snapshot(&mut encoder).unwrap();
    assert_eq!(encoder.finish().unwrap().bytes(), checkpoint.bytes());
    let result = finish(restored.intern_i128(&host, &mut budget, 2));
    assert_eq!(result, Err(Fault::InvalidState));
    assert_eq!(
        finish(table.intern_i128(&host, &mut copied, 2)),
        Err(Fault::InvalidState)
    );
    assert_eq!(host.calls.load(Relaxed), calls);
    assert_eq!(budget.used(Resource::Fuel), fuel);
    assert_eq!(copied.used(Resource::Fuel), fuel);
    retained(&table, &budget);
    retained(&restored, &copied);
    assert_eq!(
        finish(restored.intern_i128(&host, &mut copied, 2))
            .unwrap()
            .index(),
        2
    );
    assert_eq!(copied.used(Resource::MemoryBytes), 16);
    retained(&table, &budget);
}

/// Dense relocation can reuse the first integer ID without changing
/// the payer. Only a trace that moved nothing may preserve stale readers.
#[test]
fn compaction_retires_integer_readers() {
    use jillclimb_gc::{Gc, GcSlot};

    let policy = Policy::default();
    let host = TestHost::default();
    let mut budget = Budget::new(&policy);
    let mut table = BigInts::new();
    let first = finish(table.intern_i128(&host, &mut budget, 13)).unwrap();
    let last = finish(table.intern_i128(&host, &mut budget, 37)).unwrap();
    let pending = table.suspend(first).unwrap();
    let bytes = budget.used(Resource::MemoryBytes);
    let calls = host.calls.load(Relaxed);
    for (keep_first, foreign_payer) in [(true, false), (false, true), (false, false)] {
        let mut scratch = [GcSlot::default(); 3];
        let mut gc = Gc::new(&mut scratch, [0, 0, 0, 0, 0, 3, 0, 0], &|| false).unwrap();
        let trace = table.gc_roots(&mut gc).unwrap();
        if keep_first {
            gc.bigint(first).unwrap();
        }
        gc.bigint(last).unwrap();
        while gc.pop().unwrap().is_some() {}
        gc.plan().unwrap();
        if foreign_payer {
            let mut foreign = Budget::new(&policy);
            assert_eq!(
                trace.compact(&mut gc, &mut foreign),
                Err(Fault::InvalidState)
            );
            assert_eq!(foreign.used(Resource::MemoryBytes), 0);
            assert_eq!(pending.enter(&table), Ok(first));
            continue;
        }
        trace.compact(&mut gc, &mut budget).unwrap();
        assert_eq!(host.calls.load(Relaxed), calls);
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        if keep_first {
            assert_eq!(pending.enter(&table), Ok(first));
        } else {
            assert_eq!(gc.bigint(last).unwrap(), first);
            assert_eq!(table.bits64(first), Ok(37));
            assert_eq!(pending.enter(&table), Err(Fault::InvalidState));
        }
    }

    // Snapshot the retained reservation and regrow into the released ID.
    let (mut stream, checkpoint) = save(&host, &budget, &table);
    let (mut input, mut copied) =
        Decoder::new(&host, &mut stream, &checkpoint, &policy, 1).unwrap();
    let mut restored = finish(BigInts::read_snapshot(&host, &mut copied, &mut input)).unwrap();
    input.finish().unwrap();
    assert_eq!(copied.used(Resource::MemoryBytes), bytes);
    assert_eq!(restored.bits64(first), Ok(37));
    assert_eq!(
        finish(restored.intern_i128(&host, &mut copied, 13)),
        Ok(last)
    );
    assert_eq!(copied.used(Resource::MemoryBytes), bytes);
    assert_eq!(pending.enter(&restored), Err(Fault::InvalidState));
}

#[test]
fn cancelled_compaction_retires_partial_limbs() {
    use jillclimb_gc::{Gc, GcSlot};

    let policy = Policy::default();
    let host = TestHost::default();
    let mut budget = Budget::new(&policy);
    let mut table = BigInts::new();
    let first = finish(table.intern_i128(&host, &mut budget, 13)).unwrap();
    let last = finish(table.intern_i128(&host, &mut budget, 37)).unwrap();
    let pending = table.suspend(first).unwrap();
    let mut scratch = [GcSlot::default(); 3];
    let polls = AtomicUsize::new(usize::MAX);
    let cancelled = || polls.fetch_sub(1, Relaxed) == 1;
    let mut gc = Gc::new(&mut scratch, [0, 0, 0, 0, 0, 3, 0, 0], &cancelled).unwrap();
    let trace = table.gc_roots(&mut gc).unwrap();
    gc.bigint(last).unwrap();
    while gc.pop().unwrap().is_some() {}
    gc.plan().unwrap();
    // Interrupt the shift into the shorter descriptor area after the
    // surviving limb has already overwritten the first integer.
    polls.store(5, Relaxed);
    assert_eq!(trace.compact(&mut gc, &mut budget), Err(Fault::Cancelled));
    assert!(!table.contains(first));
    assert_eq!(pending.enter(&table), Err(Fault::InvalidState));
    assert_eq!(budget.status::<fmt::Error>(), Err(Fault::Cancelled));
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
    assert_eq!(
        finish(table.intern_i128(&host, &mut budget, 37)),
        Err(Fault::Cancelled)
    );
}

#[test]
fn foreign_integer_plan() {
    use jillclimb_gc::{Gc, GcSlot};
    let policy = Policy::default();
    let host = TestHost::default();
    let mut budget = Budget::new(&policy);
    let mut a = BigInts::new();
    let mut b = BigInts::new();
    let first = finish(a.intern_i128(&host, &mut budget, 13)).unwrap();
    let last = finish(a.intern_i128(&host, &mut budget, 37)).unwrap();
    assert_eq!(finish(b.intern_i128(&host, &mut budget, 17)), Ok(first));
    assert_eq!(finish(b.intern_i128(&host, &mut budget, 51)), Ok(last));
    let mut scratch = [GcSlot::default(); 3];
    let mut gc = Gc::new(&mut scratch, [0, 0, 0, 0, 0, 3, 0, 0], &|| false).unwrap();
    let target = a.gc_roots(&mut gc).unwrap();
    let mut peer_slots = [GcSlot::default(); 3];
    let mut peer = Gc::new(&mut peer_slots, [0, 0, 0, 0, 0, 3, 0, 0], &|| false).unwrap();
    let other = b.gc_roots(&mut peer).unwrap();
    peer.bigint(first).unwrap();
    while peer.pop().unwrap().is_some() {}
    peer.plan().unwrap();
    gc.bigint(last).unwrap();
    while gc.pop().unwrap().is_some() {}
    gc.plan().unwrap();
    let bytes = budget.used(Resource::MemoryBytes);
    assert_eq!(
        other.compact(&mut gc, &mut budget),
        Err(Fault::InvalidState)
    );
    assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    target.compact(&mut gc, &mut budget).unwrap();
    assert_eq!(a.bits64(first), Ok(37));
    assert_eq!(b.bits64(first), Ok(17));
}
