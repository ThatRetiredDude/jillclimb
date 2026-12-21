//! Key identity, live order and host storage failure regressions.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::future::pending;
use std::io;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use jillclimb_collection::{
    CollectionAccess, CollectionHost, CollectionId, CollectionIterator, CollectionSlot,
    Collections, KeyedTables, Kind, Mode, Owners,
};
use jillclimb_gc::{Gc, GcSlot, Space};
use jillclimb_policy::{Budget, Cancellation, Fault, Host, Limit, Policy, Resource};
use jillclimb_snapshot::{
    Atom, Checkpoint, Decoder, Encoder, Reader, SnapshotError, SnapshotRecordError, Writer,
};
use jillclimb_value::{BigIntId, ObjectId, StringId, SymbolId, Value};

#[derive(Default)]
struct Store {
    response: Mutex<Response>,
    cancelled: AtomicBool,
}

impl Host for Store {
    type Error = io::Error;
    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl CollectionHost for Store {
    type Error = <Self as Host>::Error;
    type CollectionBuffer = Vec<CollectionSlot>;

    async fn collection_buffer(&self, slots: usize) -> io::Result<Self::CollectionBuffer> {
        let response = *self.response.lock().unwrap();
        let count = match response {
            Response::Exact => slots,
            Response::Short => slots - 1,
            Response::Long => slots + 1,
            Response::Refused => return Err(io::ErrorKind::OutOfMemory.into()),
            Response::Pending => pending().await,
        };
        Ok(std::iter::repeat_with(CollectionSlot::default)
            .take(count)
            .collect())
    }
}

#[derive(Clone, Copy, Default)]
enum Response {
    #[default]
    Exact,
    Short,
    Long,
    Refused,
    Pending,
}

#[derive(Default)]
struct Controls {
    swap_items: AtomicBool,
    exchange: Mutex<Option<(usize, CollectionSlot)>>,
    cancel_write: AtomicBool,
    cancel_drop: AtomicBool,
    panic_drop: AtomicBool,
    panic_write: AtomicBool,
    cancelled: AtomicBool,
    read: Mutex<Option<Range<usize>>>,
    delay_read: AtomicUsize,
    pulse_read: AtomicUsize,
    hide_first: AtomicBool,
    write: Mutex<Option<Range<usize>>>,
}

/// Retain one hidden slot and vary view bounds only after the host's
/// initial read and write have passed admission.
struct Buffer {
    state: Arc<Controls>,
    slots: Vec<CollectionSlot>,
    admitted: bool,
}

impl Buffer {
    fn view(&self, control: &Mutex<Option<Range<usize>>>) -> Range<usize> {
        if self.admitted
            && let Some(range) = control.lock().unwrap().clone()
        {
            return range;
        }
        self.normal()
    }

    fn normal(&self) -> Range<usize> {
        if self.state.hide_first.load(Relaxed) {
            1..self.slots.len()
        } else {
            0..self.slots.len() - 1
        }
    }
}

impl AsRef<[CollectionSlot]> for Buffer {
    fn as_ref(&self) -> &[CollectionSlot] {
        // The next host loan clears a one-loan cancellation.
        let remaining = self.state.pulse_read.load(Relaxed);
        if remaining != 0 {
            self.state.pulse_read.fetch_sub(1, Relaxed);
            self.state.cancelled.store(remaining == 2, Relaxed);
        }
        if self.state.delay_read.load(Relaxed) > 0 {
            self.state.delay_read.fetch_sub(1, Relaxed);
            return &self.slots[self.normal()];
        }
        &self.slots[self.view(&self.state.read)]
    }
}

impl AsMut<[CollectionSlot]> for Buffer {
    fn as_mut(&mut self) -> &mut [CollectionSlot] {
        assert!(!self.state.panic_write.swap(false, Relaxed));
        if self.state.pulse_read.load(Relaxed) == 1 {
            self.state.cancelled.store(false, Relaxed);
            self.state.pulse_read.store(0, Relaxed);
        }
        if self.state.cancel_write.swap(false, Relaxed) {
            self.state.cancelled.store(true, Relaxed);
        }
        let view = self.view(&self.state.write);
        self.admitted = true;
        if self.state.swap_items.swap(false, Relaxed) {
            self.slots.swap(1, 2);
        }
        if let Some((index, slot)) = self.state.exchange.lock().unwrap().as_mut() {
            core::mem::swap(&mut self.slots[*index], slot);
        }
        &mut self.slots[view]
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        assert!(!self.state.panic_drop.swap(false, Relaxed));
        if self.state.cancel_drop.swap(false, Relaxed) {
            self.state.cancelled.store(true, Relaxed);
        }
    }
}

#[derive(Default)]
struct TestHost(Arc<Controls>);

impl TestHost {
    fn map(&self, budget: &mut Budget, capacity: usize) -> (Collections<Self>, CollectionId) {
        let mut tables = KeyedTables::new();
        ready(tables.reserve(self, budget, capacity)).unwrap();
        let id = tables
            .map_entry(
                Owners::Standalone,
                self,
                budget,
                Value::Null,
                Value::Null,
                |_, _| Ok(ObjectId::new(0)),
            )
            .unwrap();
        (tables, id)
    }
}

impl Host for TestHost {
    type Error = io::Error;
    fn cancelled(&self) -> bool {
        self.0.cancelled.load(Relaxed)
    }
}

impl CollectionHost for TestHost {
    type Error = <Self as Host>::Error;
    type CollectionBuffer = Buffer;
    async fn collection_buffer(&self, n: usize) -> io::Result<Self::CollectionBuffer> {
        Ok(Buffer {
            state: Arc::clone(&self.0),
            slots: std::iter::repeat_with(CollectionSlot::default)
                .take(n + 1)
                .collect(),
            admitted: false,
        })
    }
}

#[derive(Default)]
struct PausedStore<const N: usize> {
    entries: Entries<N>,
    cancelled: AtomicBool,
}

impl<const N: usize> Host for PausedStore<N> {
    type Error = std::sync::mpsc::SendError<[u8; N]>;

    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl<const N: usize> CollectionAccess for PausedStore<N> {
    type CollectionError = <Self as Host>::Error;
    type Tables = Entries<N>;

    fn collection_provider(&self) -> &Self::Tables {
        &self.entries
    }
}

#[derive(Default)]
struct Entries<const N: usize> {
    pause: AtomicBool,
    refuse: AtomicBool,
}

impl<const N: usize> CollectionHost for Entries<N> {
    type Error = std::sync::mpsc::SendError<[u8; N]>;
    type CollectionBuffer = Vec<CollectionSlot>;

    async fn collection_buffer(&self, n: usize) -> Result<Self::CollectionBuffer, Self::Error> {
        std::future::poll_fn(|cx| {
            if self.pause.swap(false, Relaxed) {
                cx.waker().wake_by_ref();
                Poll::Pending
            } else if self.refuse.swap(false, Relaxed) {
                Poll::Ready(Err(std::sync::mpsc::SendError([7; N])))
            } else {
                Poll::Ready(Ok(std::iter::repeat_with(CollectionSlot::default)
                    .take(n)
                    .collect()))
            }
        })
        .await
    }
}

#[derive(Clone, Default)]
struct Fields {
    atoms: Vec<Atom>,
    position: usize,
    refuse: Option<usize>,
}

impl Fields {
    fn encode<H>(
        &mut self,
        host: &H,
        budget: &Budget,
        tables: &Collections<H>,
        cursor: CollectionIterator,
    ) -> Result<Checkpoint, SnapshotError<H::Error, io::Error>>
    where
        H: Host + CollectionAccess<CollectionError = <H as Host>::Error>,
    {
        let mut out = Encoder::new(host, self, budget, 1)?;
        tables.write_snapshot(&mut out)?;
        cursor.write_snapshot(&mut out)?;
        out.finish()
    }
}

impl Writer for Fields {
    type Error = io::Error;
    fn write(&mut self, atom: Atom) -> io::Result<()> {
        if self.refuse == Some(self.atoms.len()) {
            return Err(io::ErrorKind::WriteZero.into());
        }
        self.atoms.push(atom);
        Ok(())
    }
}

impl Reader for Fields {
    type Error = io::Error;
    fn read(&mut self) -> io::Result<Option<Atom>> {
        let atom = self.atoms.get(self.position).copied();
        self.position += 1;
        Ok(atom)
    }
}

fn save<H>(
    host: &H,
    budget: &Budget,
    tables: &Collections<H>,
    cursor: CollectionIterator,
) -> (Checkpoint, Fields)
where
    H: Host<Error = io::Error> + CollectionAccess<CollectionError = io::Error>,
{
    let mut fields = Fields::default();
    let checkpoint = fields.encode(host, budget, tables, cursor).unwrap();
    (checkpoint, fields)
}

/// Table-only fixtures use the original store to resolve owner links.
fn restore<H>(
    host: &H,
    budget: &mut Budget,
    input: &mut Decoder<'_, H, Fields>,
    original: &Collections<H>,
) -> Collections<H>
where
    H: Host + CollectionAccess<CollectionError = <H as Host>::Error>,
{
    ready(KeyedTables::read_snapshot(host, budget, input))
        .unwrap()
        .link(
            budget,
            input,
            |o, t| Ok(original.owner(t)? == o),
            |_| Ok(true),
            |_| Ok(true),
        )
        .unwrap()
}

fn ready<T>(future: impl Future<Output = T>) -> T {
    let Poll::Ready(value) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("unexpected suspension")
    };
    value
}

fn create<H>(
    tables: &mut Collections<H>,
    host: &H,
    budget: &mut Budget,
    kind: Kind,
    index: u32,
) -> CollectionId
where
    H: CollectionAccess<CollectionError = io::Error>,
{
    ready(tables.reserve(host, budget, 1)).unwrap();
    let mut id = None;
    tables
        .create(Owners::Standalone, host, budget, kind, |table, _| {
            id = Some(table);
            Ok(ObjectId::new(index))
        })
        .unwrap();
    id.unwrap()
}

/// Collection reclaims deleted weak slots through a moving copy. Strong
/// cursors, surviving weak keys and accounting survive refusal and restore.
#[test]
fn collect_weak_records_beyond_a_live_cursor() {
    let host = Store::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut tables = KeyedTables::new();
    let weak = create(&mut tables, &host, &mut budget, Kind::WeakMap, 0);
    // The handle pins the empty table even before the first weak entry.
    let bytes = budget.used(Resource::MemoryBytes);
    ready(tables.collect(&host, &mut budget)).unwrap();
    assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    assert_eq!(tables.owner(weak).unwrap(), ObjectId::new(0));
    let obj = |i| Value::Object(ObjectId::new(i));
    ready(tables.set(&host, &mut budget, weak, obj(9), obj(0))).unwrap();
    let map = create(&mut tables, &host, &mut budget, Kind::Map, 1);
    for n in 0..2 {
        ready(tables.set(&host, &mut budget, map, obj(n), obj(n))).unwrap();
    }
    let mut cursor = tables.iterator(map, Mode::Keys).unwrap().1;
    assert_eq!(
        tables.next(&host, &mut budget, &mut cursor).unwrap(),
        Some((obj(0), obj(0)))
    );
    for n in 10..42 {
        ready(tables.set(&host, &mut budget, weak, obj(n), obj(0))).unwrap();
    }
    for n in (10..42).step_by(2) {
        assert!(tables.delete(&host, &mut budget, weak, obj(n)).unwrap());
    }
    let old = budget.used(Resource::MemoryBytes);
    for response in [Response::Short, Response::Long, Response::Refused] {
        *host.response.lock().unwrap() = response;
        assert!(ready(tables.collect(&host, &mut budget)).is_err());
        assert_eq!(budget.used(Resource::MemoryBytes), old);
        assert_eq!(
            tables.get(&host, &mut budget, weak, obj(41)).unwrap(),
            Some(obj(0))
        );
    }
    *host.response.lock().unwrap() = Response::Exact;
    ready(tables.collect(&host, &mut budget)).unwrap();
    assert!(budget.used(Resource::MemoryBytes) + 16 * size_of::<CollectionSlot>() <= old);
    let (checkpoint, mut fields) = save(&host, &budget, &tables, cursor);
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut fields, &checkpoint, &policy, 1).unwrap();
    let restored = restore(&host, &mut resumed, &mut input, &tables);
    let mut cursor = CollectionIterator::read_snapshot(&mut input).unwrap();
    input.finish().unwrap();
    assert_eq!(
        restored.next(&host, &mut resumed, &mut cursor).unwrap(),
        Some((obj(1), obj(1)))
    );
    for n in 9..42 {
        assert_eq!(
            restored.get(&host, &mut resumed, weak, obj(n)).unwrap(),
            (n % 2 == 1).then_some(obj(0))
        );
    }
}

/// Key equality distinguishes types and identities while equating all NaN
/// payloads and both zeros. Map values retain their own signed zero.
#[test]
fn key_identity() {
    let host = Store::default();
    let mut budget = Budget::new(&Policy::default());
    let mut tables = KeyedTables::new();
    let id = create(&mut tables, &host, &mut budget, Kind::Map, 10);
    let nan = Value::Number(f64::from_bits(0xfff8_1212_3456_7890));
    let keys = [
        Value::Number(-0.0),
        nan,
        Value::String(StringId::new(0)),
        Value::Symbol(SymbolId::new(0)),
        Value::BigInt(BigIntId::ZERO),
        Value::Object(ObjectId::new(0)),
        Value::Object(ObjectId::new(1)),
        Value::Null,
        Value::Undefined,
        Value::Boolean(false),
        Value::Boolean(true),
        Value::Number(f64::INFINITY),
        Value::Number(f64::NEG_INFINITY),
    ];
    for (n, key) in keys.into_iter().enumerate() {
        ready(tables.set(&host, &mut budget, id, key, Value::Number(n as f64))).unwrap();
    }
    for (n, key) in keys.into_iter().enumerate() {
        assert_eq!(
            tables.get(&host, &mut budget, id, key).unwrap(),
            Some(Value::Number(n as f64))
        );
    }
    assert_eq!(
        tables
            .get(&host, &mut budget, id, Value::Number(f64::NAN))
            .unwrap(),
        Some(Value::Number(1.0))
    );
    ready(tables.set(
        &host,
        &mut budget,
        id,
        Value::Number(0.0),
        Value::Number(-0.0),
    ))
    .unwrap();
    assert_eq!(tables.size(id).unwrap() as usize, keys.len());
    let mut iter = tables.iterator(id, Mode::Entries).unwrap().1;
    let (key, value) = tables.next(&host, &mut budget, &mut iter).unwrap().unwrap();
    assert!(key.same_value(Value::Number(0.0)));
    assert!(value.same_value(Value::Number(-0.0)));
}

/// Reinsertion visits the tail, overwritten values keep their position,
/// clear permits more visits, and exhaustion is permanent.
#[test]
fn live_order() {
    let host = Store::default();
    let mut budget = Budget::new(&Policy::default());
    let mut tables = KeyedTables::new();
    let id = create(&mut tables, &host, &mut budget, Kind::Map, 10);
    let [a, b, c] = [Value::Null, Value::Number(1.0), Value::Undefined];
    let mut iter = tables.iterator(id, Mode::Entries).unwrap().1;
    for k in [a, b, c] {
        ready(tables.set(&host, &mut budget, id, k, k)).unwrap();
    }
    assert_eq!(
        tables.next(&host, &mut budget, &mut iter).unwrap(),
        Some((a, a))
    );
    assert!(tables.delete(&host, &mut budget, id, a).unwrap());
    assert!(tables.delete(&host, &mut budget, id, b).unwrap());
    assert!(!tables.delete(&host, &mut budget, id, b).unwrap());
    for k in [a, c, b] {
        ready(tables.set(&host, &mut budget, id, k, b)).unwrap();
    }
    for k in [c, a, b] {
        assert_eq!(
            tables.next(&host, &mut budget, &mut iter).unwrap(),
            Some((k, b))
        );
    }
    tables.clear(&host, &mut budget, id).unwrap();
    ready(tables.set(&host, &mut budget, id, c, a)).unwrap();
    assert_eq!(
        tables.next(&host, &mut budget, &mut iter).unwrap(),
        Some((c, a))
    );
    assert_eq!(tables.next(&host, &mut budget, &mut iter).unwrap(), None);
    ready(tables.set(&host, &mut budget, id, b, b)).unwrap();
    assert_eq!(tables.next(&host, &mut budget, &mut iter).unwrap(), None);
}

/// Two stores can issue the same position with incompatible iterator modes.
#[test]
fn step_checks_the_receiving_tables_iterator_modes() {
    let host = Store::default();
    let mut budget = Budget::new(&Policy::default());
    let mut maps = KeyedTables::new();
    let mut sets = KeyedTables::new();
    let map = create(&mut maps, &host, &mut budget, Kind::Map, 1);
    let set = create(&mut sets, &host, &mut budget, Kind::Set, 1);
    assert_eq!(map, set);
    ready(maps.set(&host, &mut budget, map, Value::Null, Value::Undefined)).unwrap();
    ready(sets.set(&host, &mut budget, set, Value::Null, Value::Null)).unwrap();

    let (_, start) = maps.iterator(map, Mode::Keys).unwrap();
    let mut cursor = start;
    assert!(matches!(
        sets.snapshot_iterator_owner::<io::Error>(cursor),
        Err(SnapshotError::Invalid)
    ));
    assert!(matches!(
        sets.next(&host, &mut budget, &mut cursor),
        Err(Fault::InvalidState)
    ));
    assert_eq!(cursor, start);
    assert_eq!(
        maps.next(&host, &mut budget, &mut cursor).unwrap(),
        Some((Value::Null, Value::Undefined))
    );
}

/// An index before the first entry need not be a cleared item of this table.
#[test]
fn step_checks_discarded_positions() {
    let host = Store::default();
    let mut budget = Budget::new(&Policy::default());
    let mut source = KeyedTables::new();
    let map = create(&mut source, &host, &mut budget, Kind::Map, 1);
    ready(source.set(&host, &mut budget, map, Value::Null, Value::Null)).unwrap();
    let (_, mut after) = source.iterator(map, Mode::Entries).unwrap();
    source
        .next(&host, &mut budget, &mut after)
        .unwrap()
        .unwrap();

    let mut peer = KeyedTables::new();
    let same = create(&mut peer, &host, &mut budget, Kind::Map, 1);
    assert_eq!(same, map);
    // The old position collides with the next table's header.
    create(&mut peer, &host, &mut budget, Kind::Map, 2);
    for populated in [false, true] {
        if populated {
            ready(peer.set(&host, &mut budget, same, Value::Null, Value::Undefined)).unwrap();
        }
        let mut cursor = after;
        assert!(matches!(
            peer.snapshot_iterator_owner::<io::Error>(cursor),
            Err(SnapshotError::Invalid)
        ));
        assert!(matches!(
            peer.next(&host, &mut budget, &mut cursor),
            Err(Fault::InvalidState)
        ));
        assert_eq!(cursor, after);
    }
    source.clear(&host, &mut budget, map).unwrap();
    ready(source.set(&host, &mut budget, map, Value::Null, Value::Undefined)).unwrap();
    assert_eq!(
        source.next(&host, &mut budget, &mut after).unwrap(),
        Some((Value::Null, Value::Undefined))
    );
}

/// Long shared bit prefixes and repeated delete/reinsert cannot deepen
/// the search past 68 records or damage another table's links.
#[test]
fn bounded_lookup() {
    let host = Store::default();
    let mut budget = Budget::new(&Policy::default());
    let mut tables = KeyedTables::new();
    let id = create(&mut tables, &host, &mut budget, Kind::Set, 3);
    let other = create(&mut tables, &host, &mut budget, Kind::Map, 4);
    let keys = (0..512)
        .map(|i| Value::Number(f64::from_bits(1.0_f64.to_bits() + i)))
        .collect::<Vec<_>>();
    for &key in &keys {
        ready(tables.set(&host, &mut budget, id, key, Value::Null)).unwrap();
        ready(tables.set(&host, &mut budget, other, key, Value::Boolean(false))).unwrap();
    }
    for &key in keys.iter().rev() {
        assert!(tables.delete(&host, &mut budget, id, key).unwrap());
        ready(tables.set(&host, &mut budget, id, key, Value::Null)).unwrap();
    }
    let mut iter = tables.iterator(id, Mode::Values).unwrap().1;
    for &key in keys.iter().rev() {
        let before = budget.used(Resource::Fuel);
        assert_eq!(tables.get(&host, &mut budget, id, key).unwrap(), Some(key));
        assert!(budget.used(Resource::Fuel) - before <= 69);
        assert_eq!(
            tables.next(&host, &mut budget, &mut iter).unwrap(),
            Some((key, key))
        );
        assert_eq!(
            tables.get(&host, &mut budget, other, key).unwrap(),
            Some(Value::Boolean(false))
        );
    }
    assert_eq!(tables.next(&host, &mut budget, &mut iter).unwrap(), None);
}

/// Invalid buffers, refusal and dropped requests leave the table and live
/// reservations unchanged. A valid retry succeeds under either preset.
#[test]
fn growth_failures() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let mut budget = Budget::new(&policy);
        let mut tables = KeyedTables::new();
        let id = create(&mut tables, &host, &mut budget, Kind::Map, 10);
        let key = Value::Null;
        for response in [
            Response::Short,
            Response::Long,
            Response::Refused,
            Response::Pending,
        ] {
            *host.response.lock().unwrap() = response;
            let result = pin!(tables.set(&host, &mut budget, id, key, key))
                .poll(&mut Context::from_waker(Waker::noop()));
            match response {
                Response::Short | Response::Long => {
                    assert!(matches!(result, Poll::Ready(Err(Fault::Capacity))))
                }
                Response::Refused => assert!(
                    matches!(result,Poll::Ready(Err(Fault::Host(e))) if e.kind()==io::ErrorKind::OutOfMemory)
                ),
                Response::Pending => assert!(result.is_pending()),
                Response::Exact => unreachable!(),
            }
            assert_eq!(tables.size(id).unwrap(), 0);
            assert_eq!(
                budget.used(Resource::MemoryBytes),
                size_of::<CollectionSlot>()
            );
        }
        *host.response.lock().unwrap() = Response::Exact;
        ready(tables.set(&host, &mut budget, id, key, key)).unwrap();
        assert_eq!(tables.size(id).unwrap(), 1);

        *host.response.lock().unwrap() = Response::Pending;
        {
            let mut f = pin!(tables.set(&host, &mut budget, id, Value::Undefined, key));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(f.as_mut().poll(&mut cx).is_pending());
            host.cancelled.store(true, Relaxed);
            assert!(matches!(
                f.poll(&mut cx),
                Poll::Ready(Err(Fault::Cancelled))
            ));
        }
        assert_eq!(tables.size(id).unwrap(), 1);
        assert_eq!(
            budget.used(Resource::MemoryBytes),
            2 * size_of::<CollectionSlot>()
        );
    }
}

/// Updating an existing key needs no reservation. For growth at a tight
/// peak-memory boundary, only the minimum replacement is requested.
#[test]
fn exact_peak() {
    let host = Store::default();
    let mut policy = Policy::permissive();
    policy.set(
        Resource::MemoryBytes,
        Limit::Finite(5 * size_of::<CollectionSlot>()),
    );
    let mut budget = Budget::new(&policy);
    let mut tables = KeyedTables::new();
    let id = create(&mut tables, &host, &mut budget, Kind::Map, 3);
    for key in [Value::Null, Value::Undefined, Value::Null] {
        ready(tables.set(&host, &mut budget, id, key, Value::Null)).unwrap();
    }
    assert_eq!(
        budget.used(Resource::MemoryBytes),
        3 * size_of::<CollectionSlot>()
    );
    assert!(matches!(
        ready(tables.set(&host, &mut budget, id, Value::Boolean(true), Value::Null)),
        Err(Fault::Exhausted(Resource::MemoryBytes))
    ));
    assert_eq!(tables.size(id).unwrap(), 2);
}

/// Restore rebuilds lookup paths, positions before a clear, deleted keys
/// and spare capacity. Running the same continuation costs the same fuel.
#[test]
fn resume_snapshot() {
    let host = Store::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut tables = KeyedTables::new();
    let id = create(&mut tables, &host, &mut budget, Kind::Map, 8);
    let mut cursor = tables.iterator(id, Mode::Entries).unwrap().1;
    let stale = Value::Number(998.0);
    ready(tables.set(&host, &mut budget, id, stale, stale)).unwrap();
    tables.next(&host, &mut budget, &mut cursor).unwrap();
    tables.clear(&host, &mut budget, id).unwrap();
    for key in [Value::Undefined, Value::Null, Value::Number(f64::NAN)] {
        ready(tables.set(&host, &mut budget, id, key, Value::Number(-0.0))).unwrap();
    }
    tables
        .delete(&host, &mut budget, id, Value::Undefined)
        .unwrap();
    tables.delete(&host, &mut budget, id, Value::Null).unwrap();
    ready(tables.set(&host, &mut budget, id, Value::Undefined, Value::Null)).unwrap();
    let (checkpoint, mut fields) = save(&host, &budget, &tables, cursor);
    assert!(!fields.atoms.contains(&Atom::U64(998.0_f64.to_bits())));
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut fields, &checkpoint, &policy, 1).unwrap();
    let pending = ready(KeyedTables::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    let mut restored = CollectionIterator::read_snapshot(&mut input).unwrap();
    let mut copy = pending
        .link(
            &resumed,
            &mut input,
            |o, t| Ok(o == ObjectId::new(8) && t == id),
            |_| Ok(true),
            |_| Ok(false),
        )
        .unwrap();
    input.finish().unwrap();
    assert_eq!(
        copy.snapshot_iterator_owner::<io::Error>(restored).unwrap(),
        ObjectId::new(8)
    );
    assert_eq!(cursor, restored);
    assert_eq!(save(&host, &resumed, &copy, restored).1.atoms, fields.atoms);
    for (tables, budget, cursor) in [
        (&mut tables, &mut budget, &mut cursor),
        (&mut copy, &mut resumed, &mut restored),
    ] {
        for key in [
            Value::Null,
            Value::Boolean(false),
            Value::Boolean(true),
            Value::Number(-0.0),
        ] {
            ready(tables.set(&host, budget, id, key, key)).unwrap();
        }
        let (key, value) = tables.next(&host, budget, cursor).unwrap().unwrap();
        assert!(key.same_value(Value::Number(f64::NAN)));
        assert!(value.same_value(Value::Number(-0.0)));
        for expected in [
            Value::Undefined,
            Value::Null,
            Value::Boolean(false),
            Value::Boolean(true),
            Value::Number(0.0),
        ] {
            let (key, value) = tables.next(&host, budget, cursor).unwrap().unwrap();
            assert!(key.same_value(expected));
            assert!(
                tables
                    .get(&host, budget, id, expected)
                    .unwrap()
                    .unwrap()
                    .same_value(value)
            );
        }
        assert_eq!(tables.next(&host, budget, cursor).unwrap(), None);
    }
    for resource in [Resource::MemoryBytes, Resource::Fuel] {
        assert_eq!(budget.used(resource), resumed.used(resource));
    }
}

/// Refusing any atom leaves the live tables usable. Re-export preserves
/// their shared owner IDs and the exhausted Map cursor.
#[test]
fn refused_export_preserves_links() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let mut budget = Budget::new(&policy);
        let mut tables = KeyedTables::new();
        let map = create(&mut tables, &host, &mut budget, Kind::Map, 0);
        let set = create(&mut tables, &host, &mut budget, Kind::Set, 1);
        let weak = create(&mut tables, &host, &mut budget, Kind::WeakMap, 2);
        let owners = [
            (ObjectId::new(0), map),
            (ObjectId::new(1), set),
            (ObjectId::new(2), weak),
        ];
        let [m, s, w] = owners.map(|(o, _)| Value::Object(o));
        let links = [(map, s, w), (set, w, w), (weak, m, s)];
        for (id, key, value) in links {
            ready(tables.set(&host, &mut budget, id, key, value)).unwrap();
        }
        let mut cursor = tables.iterator(map, Mode::Keys).unwrap().1;
        assert_eq!(
            tables.next(&host, &mut budget, &mut cursor).unwrap(),
            Some((s, w))
        );
        assert_eq!(tables.next(&host, &mut budget, &mut cursor).unwrap(), None);
        let (_, original) = save(&host, &budget, &tables, cursor);
        for offset in 0..original.atoms.len() {
            let mut partial = Fields {
                refuse: Some(offset),
                ..Fields::default()
            };
            let result = partial.encode(&host, &budget, &tables, cursor);
            assert!(
                matches!(result, Err(SnapshotError::Codec(e)) if e.kind() == io::ErrorKind::WriteZero)
            );
            assert_eq!(partial.atoms, original.atoms[..offset]);
        }
        let (checkpoint, mut fields) = save(&host, &budget, &tables, cursor);
        assert_eq!(fields.atoms, original.atoms);
        let (mut input, mut resumed) =
            Decoder::new(&host, &mut fields, &checkpoint, &policy, 1).unwrap();
        let pending = ready(KeyedTables::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
        let mut done = CollectionIterator::read_snapshot(&mut input).unwrap();
        let mut copy = pending
            .link(
                &resumed,
                &mut input,
                |o, id| Ok(owners.contains(&(o, id))),
                |v| Ok([m, s, w].contains(&v)),
                |_| Ok(false),
            )
            .unwrap();
        for (owner, id) in owners {
            assert_eq!(copy.snapshot_owner::<io::Error>(id).unwrap(), owner);
        }
        assert_eq!(
            copy.snapshot_iterator_owner::<io::Error>(done).unwrap(),
            ObjectId::new(0)
        );
        input.finish().unwrap();
        for (id, key, value) in links {
            assert_eq!(copy.get(&host, &mut resumed, id, key).unwrap(), Some(value));
        }
        ready(copy.set(&host, &mut resumed, map, m, s)).unwrap();
        assert_eq!(copy.get(&host, &mut resumed, map, m).unwrap(), Some(s));
        assert_eq!((done.collection(), done.mode()), (map, Mode::Keys));
        assert_eq!(copy.next(&host, &mut resumed, &mut done).unwrap(), None);
        assert_eq!(done, cursor);
    }
}

/// Reject excessive capacity, duplicate keys, invalid owners and references,
/// and a cursor belonging to a different table, even with quotas disabled.
#[test]
fn reject_malformed_snapshots() {
    for policy in [Policy::default(), Policy::permissive()] {
        reject_records(&policy);
    }
}

fn reject_records(policy: &Policy) {
    let host = Store::default();
    let mut budget = Budget::new(policy);
    let mut tables = KeyedTables::new();
    let id = create(&mut tables, &host, &mut budget, Kind::Map, 0);
    for key in [Value::Null, Value::Undefined] {
        ready(tables.set(&host, &mut budget, id, key, Value::Null)).unwrap();
    }
    let other = create(&mut tables, &host, &mut budget, Kind::WeakSet, 1);
    ready(tables.set(
        &host,
        &mut budget,
        other,
        Value::Symbol(SymbolId::new(9)),
        Value::Null,
    ))
    .unwrap();
    let mut iter = tables.iterator(id, Mode::Values).unwrap().1;
    tables.next(&host, &mut budget, &mut iter).unwrap();
    let (checkpoint, original) = save(&host, &budget, &tables, iter);
    // The Map's two items precede the WeakSet and its one item.
    // A cleared position cannot follow a live one or belong to a weak table.
    for (offset, bad, record) in [
        (1, Atom::U64(100), None),
        (2, Atom::U64(1 << 32), None),
        (
            2,
            Atom::U64(1_000_000),
            Some(SnapshotRecordError::Usage(Resource::MemoryBytes)),
        ),
        (3, Atom::U8(6), None),
        (6, Atom::U32(5), Some(SnapshotRecordError::Reference)),
        (10, Atom::U8(4), None),
        (11, Atom::U32(1), Some(SnapshotRecordError::Reference)),
        (12, Atom::U8(1), None),
        (17, Atom::U8(4), None),
        (19, Atom::U8(5), None),
    ] {
        let mut fields = original.clone();
        fields.atoms[offset] = bad;
        let (mut input, mut resumed) =
            Decoder::new(&host, &mut fields, &checkpoint, policy, 1).unwrap();
        let error = ready(KeyedTables::read_snapshot(&host, &mut resumed, &mut input))
            .err()
            .unwrap();
        match record {
            Some(expected) => assert!(
                matches!(error, SnapshotError::Record(e) if e == expected),
                "field {offset} got {error:?}"
            ),
            None => assert!(
                matches!(error, SnapshotError::Invalid),
                "field {offset} got {error:?}"
            ),
        }
        assert_eq!(resumed.used(Resource::MemoryBytes), 0);
    }
    let start = original.atoms.len() - 4;
    for (offset, bad) in [(1, Atom::U8(3)), (2, Atom::U8(3)), (3, Atom::U32(0))] {
        let mut fields = original.clone();
        fields.atoms[start + offset] = bad;
        let (mut input, mut resumed) =
            Decoder::new(&host, &mut fields, &checkpoint, policy, 1).unwrap();
        let copy = restore(&host, &mut resumed, &mut input, &tables);
        assert!(matches!(
            CollectionIterator::read_snapshot(&mut input),
            Err(SnapshotError::Invalid)
        ));
        assert_eq!(
            copy.snapshot_iterator_owner::<io::Error>(iter).unwrap(),
            ObjectId::new(0)
        );
    }
    // A structurally valid table cannot become live for the wrong heap owner.
    let mut fields = original.clone();
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut fields, &checkpoint, policy, 1).unwrap();
    let unlinked = ready(KeyedTables::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    assert!(matches!(
        unlinked.link(
            &resumed,
            &mut input,
            |o, t| Ok(tables.owner(t)? != o),
            |_| Ok(true),
            |_| Ok(true)
        ),
        Err(SnapshotError::Record(SnapshotRecordError::Reference))
    ));
    // Both the header and the live item of another table are invalid positions.
    for slot in [3, 4] {
        let mut fields = original.clone();
        *fields.atoms.last_mut().unwrap() = Atom::U32(slot);
        let (mut input, mut resumed) =
            Decoder::new(&host, &mut fields, &checkpoint, policy, 1).unwrap();
        let copy = restore(&host, &mut resumed, &mut input, &tables);
        let cursor = CollectionIterator::read_snapshot(&mut input).unwrap();
        assert!(matches!(
            copy.snapshot_iterator_owner::<io::Error>(cursor),
            Err(SnapshotError::Invalid)
        ));
    }
    let mut fields = original;
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut fields, &checkpoint, policy, 1).unwrap();
    let copy = restore(&host, &mut resumed, &mut input, &tables);
    let cursor = CollectionIterator::read_snapshot(&mut input).unwrap();
    assert_eq!(cursor, iter);
    assert!(matches!(
        copy.iterator(other, Mode::Values),
        Err(Fault::InvalidState)
    ));
    // Every heap callback can fail independently. A retry against intact
    // backing storage must still see the original links.
    for fail in 0..3 {
        let check = |index| {
            if index == fail {
                Err(Fault::Capacity)
            } else {
                Ok(true)
            }
        };
        assert!(matches!(
            copy.validate(&mut input, |_, _| check(0), |_| check(1), |_| check(2)),
            Err(SnapshotError::Fault(Fault::Capacity))
        ));
    }
    copy.validate(&mut input, |_, _| Ok(true), |_| Ok(true), |_| Ok(true))
        .unwrap();
    assert!(matches!(
        copy.validate(&mut input, |_, _| Ok(true), |_| Ok(true), |_| Ok(false)),
        Err(SnapshotError::Record(SnapshotRecordError::Reference))
    ));
    assert!(matches!(
        copy.validate(&mut input, |_, _| Ok(true), |_| Ok(false), |_| Ok(true)),
        Err(SnapshotError::Record(SnapshotRecordError::Reference))
    ));
    assert!(matches!(
        copy.validate(&mut input, |_, _| Ok(false), |_| Ok(true), |_| Ok(true)),
        Err(SnapshotError::Record(SnapshotRecordError::Reference))
    ));
}

/// A second, owning-object storage request can suspend, fail or be
/// cancelled while both original and replacement table buffers are charged.
#[test]
fn compound_reservation() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let mut budget = Budget::new(&policy);
        let mut tables = KeyedTables::new();
        let id = create(&mut tables, &host, &mut budget, Kind::Map, 1);
        let old = budget.used(Resource::MemoryBytes);
        let result = ready(
            tables.reserve_with_object(&host, &mut budget, 1, async |meter| {
                assert_eq!(meter.used(Resource::MemoryBytes), 3 * old);
                meter
                    .host_call(&host, async || Err(io::ErrorKind::OutOfMemory.into()))
                    .await
            }),
        );
        assert!(matches!(result, Err(Fault::Host(_))));
        assert_eq!(budget.used(Resource::MemoryBytes), old);
        for cancel in [false, true] {
            {
                let mut future = pin!(tables.reserve_with_object(
                    &host,
                    &mut budget,
                    1,
                    async |meter| meter.host_call(&host, pending).await
                ));
                let mut cx = Context::from_waker(Waker::noop());
                assert!(future.as_mut().poll(&mut cx).is_pending());
                if cancel {
                    host.cancelled.store(true, Relaxed);
                    assert!(matches!(
                        future.poll(&mut cx),
                        Poll::Ready(Err(Fault::Cancelled))
                    ));
                }
            }
            assert_eq!(budget.used(Resource::MemoryBytes), old);
            assert_eq!(tables.owner(id).unwrap(), ObjectId::new(1));
        }
    }
}

/// A failed Set copy must not publish its header, partial entries, or
/// mutate the original. Each allowance starts at the same slot on its own payer.
#[test]
fn atomic_set_copy() {
    let host = Store::default();
    let keys = [Value::Undefined, Value::Null, Value::Number(1.0)];
    let mut attempted = None;
    for fuel in 1..100 {
        let mut policy = Policy::permissive();
        policy.set(Resource::Fuel, Limit::Finite(fuel));
        let mut budget = Budget::new(&policy);
        let mut tables = KeyedTables::new();
        let id = {
            let mut setup = budget.host_setup();
            let id = create(&mut tables, &host, setup.budget(), Kind::Set, 0);
            for key in keys {
                ready(tables.set(&host, setup.budget(), id, key, key)).unwrap();
            }
            ready(tables.reserve(&host, setup.budget(), 4)).unwrap();
            id
        };
        let result = tables.copy_set(Owners::Standalone, &host, &mut budget, id, |table, _| {
            if let Some(previous) = attempted {
                assert_eq!(table, previous);
            }
            attempted = Some(table);
            Ok(ObjectId::new(1))
        });
        assert_eq!(tables.size(id).unwrap(), 3);
        if let Ok(copy) = result {
            assert_eq!(tables.size(copy).unwrap(), 3);
            let mut setup = budget.host_setup();
            for key in keys {
                assert!(tables.delete(&host, setup.budget(), copy, key).unwrap());
            }
            assert_eq!(tables.size(id).unwrap(), 3);
            return;
        }
        assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
        assert!(matches!(
            tables.size(attempted.unwrap()),
            Err(Fault::InvalidState)
        ));
    }
    panic!("copy did not complete");
}

/// Cancellation while acquiring the final mutable host view must be
/// observed before publishing an entry, replacement, deletion or clear.
#[test]
fn published_mutations_recheck_cancellation() {
    let mut failures = Vec::new();
    for policy in [Policy::default(), Policy::permissive()] {
        for action in [
            "create",
            "new",
            "update",
            "reserved_new",
            "reserved_update",
            "delete",
            "clear",
        ] {
            let host = TestHost::default();
            let mut budget = Budget::new(&policy);
            let mut tables = KeyedTables::new();
            ready(tables.reserve(&host, &mut budget, 3)).unwrap();
            let mut id = None;
            tables
                .create(
                    Owners::Standalone,
                    &host,
                    &mut budget,
                    Kind::Map,
                    |table, _| {
                        id = Some(table);
                        Ok(ObjectId::new(0))
                    },
                )
                .unwrap();
            let id = id.unwrap();
            let one = Value::Number(1.0);
            let two = Value::Number(2.0);
            ready(tables.set(&host, &mut budget, id, one, one)).unwrap();
            host.0.cancel_write.store(true, Relaxed);
            let result = match action {
                "create" => tables
                    .create(Owners::Standalone, &host, &mut budget, Kind::Map, |_, _| {
                        panic!("owner created after cancellation")
                    })
                    .map(|_| ()),
                "new" => ready(tables.set(&host, &mut budget, id, two, two)),
                "update" => ready(tables.set(&host, &mut budget, id, one, two)),
                "reserved_new" => tables.set_reserved(&host, &mut budget, id, two, two),
                "reserved_update" => tables.set_reserved(&host, &mut budget, id, one, two),
                "delete" => tables.delete(&host, &mut budget, id, one).map(|_| ()),
                "clear" => tables.clear(&host, &mut budget, id),
                _ => unreachable!(),
            };
            assert!(host.0.cancelled.swap(false, Relaxed));
            let mut inspect = Budget::new(&policy);
            let size = tables.size(id).unwrap();
            let value = tables.get(&host, &mut inspect, id, one).unwrap();
            if !matches!(result, Err(Fault::Cancelled)) || size != 1 || value != Some(one) {
                failures.push((action, result, size, value));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

/// Refusal of the first entry keeps its header unpublished and leaves
/// the same slot available for the next complete Map.
#[test]
fn atomic_first_map_entry() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let mut budget = Budget::new(&policy);
        let mut tables = KeyedTables::new();
        ready(tables.reserve(&host, &mut budget, 1)).unwrap();
        let mut attempted = None;
        let owner = ObjectId::new(123);
        let key = Value::Null;
        let value = Value::Number(42.0);
        let result = tables.map_entry(
            Owners::Standalone,
            &host,
            &mut budget,
            key,
            value,
            |id, _| {
                attempted = Some(id);
                Ok(owner)
            },
        );
        assert!(matches!(result, Err(Fault::Capacity)));
        let id = attempted.unwrap();
        assert!(matches!(tables.owner(id), Err(Fault::InvalidState)));
        ready(tables.reserve(&host, &mut budget, 2)).unwrap();
        let actual = tables
            .map_entry(
                Owners::Standalone,
                &host,
                &mut budget,
                key,
                value,
                |_, _| Ok(owner),
            )
            .unwrap();
        assert_eq!(actual, id);
        assert_eq!(
            tables.get(&host, &mut budget, id, key).unwrap(),
            Some(value)
        );
        assert_eq!(tables.owner(id).unwrap(), owner);
    }
}

/// Later host views must match the admitted extent even when every
/// live slot still fits. Refusing a changed view preserves data and charges.
#[test]
fn admitted_extent() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let (mut tables, id) = host.map(&mut budget, 3);
        let key = Value::Null;
        for len in [2, 4] {
            *host.0.read.lock().unwrap() = Some(0..len);
            assert!(matches!(tables.size(id), Err(Fault::Capacity)));
            let mut fields = Fields::default();
            let mut out = Encoder::new(&host, &mut fields, &budget, 1).unwrap();
            assert!(matches!(
                tables.write_snapshot(&mut out),
                Err(SnapshotError::Fault(Fault::Capacity))
            ));
            assert!(matches!(
                ready(tables.reserve(&host, &mut budget, 3)),
                Err(Fault::Capacity)
            ));
            *host.0.read.lock().unwrap() = None;
            *host.0.write.lock().unwrap() = Some(0..len);
            assert!(matches!(
                tables.set_reserved(&host, &mut budget, id, key, Value::Undefined),
                Err(Fault::Capacity)
            ));
            *host.0.write.lock().unwrap() = None;
            assert_eq!(tables.get(&host, &mut budget, id, key).unwrap(), Some(key));
            assert_eq!(
                budget.used(Resource::MemoryBytes),
                3 * size_of::<CollectionSlot>()
            );
        }
        for len in [5, 7] {
            *host.0.write.lock().unwrap() = Some(0..len);
            assert!(matches!(
                ready(tables.reserve(&host, &mut budget, 3)),
                Err(Fault::Capacity)
            ));
            *host.0.write.lock().unwrap() = None;
            assert_eq!(tables.size(id).unwrap(), 1);
            assert_eq!(
                budget.used(Resource::MemoryBytes),
                3 * size_of::<CollectionSlot>()
            );
        }
        ready(tables.reserve(&host, &mut budget, 3)).unwrap();
        assert_eq!(tables.size(id).unwrap(), 1);
        assert_eq!(
            budget.used(Resource::MemoryBytes),
            6 * size_of::<CollectionSlot>()
        );
    }
}

/// Even when an invalid host returns the right length, a different slot
/// kind or item owner must stop deletion and leave the live cursor intact.
#[test]
fn shifted_links() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut tables = KeyedTables::new();
        ready(tables.reserve(&host, &mut budget, 6)).unwrap();
        let a = create(&mut tables, &host, &mut budget, Kind::Map, 0);
        let b = create(&mut tables, &host, &mut budget, Kind::Map, 1);
        let first = Value::Null;
        let last = Value::Undefined;
        // The two headers precede four entries in A, B, B, A order.
        let entries = [(a, first), (b, first), (b, last), (a, last)];
        for (table, key) in entries {
            tables
                .set_reserved(&host, &mut budget, table, key, Value::Boolean(table == a))
                .unwrap();
        }
        let mut cursor = tables.iterator(a, Mode::Entries).unwrap().1;
        for key in [first, last] {
            assert_eq!(
                tables.next(&host, &mut budget, &mut cursor).unwrap(),
                Some((key, Value::Boolean(true)))
            );
        }
        let prior = cursor;
        let (_, saved) = save(&host, &budget, &tables, cursor);
        let memory = budget.used(Resource::MemoryBytes);

        *host.0.read.lock().unwrap() = Some(1..7);
        for table in [a, b] {
            assert!(matches!(
                tables.get(&host, &mut budget, table, first),
                Err(Fault::InvalidState)
            ));
        }
        assert!(matches!(
            tables.next(&host, &mut budget, &mut cursor),
            Err(Fault::InvalidState)
        ));
        assert_eq!(cursor, prior);
        *host.0.read.lock().unwrap() = None;
        *host.0.write.lock().unwrap() = Some(1..7);
        for (id, key) in entries {
            assert!(matches!(
                tables.delete(&host, &mut budget, id, key),
                Err(Fault::InvalidState)
            ));
        }
        *host.0.write.lock().unwrap() = None;
        assert_eq!(save(&host, &budget, &tables, cursor).1.atoms, saved.atoms);
        assert_eq!(budget.used(Resource::MemoryBytes), memory);
        assert_eq!(tables.next(&host, &mut budget, &mut cursor).unwrap(), None);
        for (id, key) in entries {
            assert_eq!(
                tables.get(&host, &mut budget, id, key).unwrap(),
                Some(Value::Boolean(id == a))
            );
            assert!(tables.delete(&host, &mut budget, id, key).unwrap());
            assert!(!tables.delete(&host, &mut budget, id, key).unwrap());
        }
        assert_eq!(tables.size(a).unwrap(), 0);
        assert_eq!(tables.size(b).unwrap(), 0);
    }
}

/// If an admitted view loses the only header after decoding, neither
/// validation nor re-export may treat the exposed empty slot as a table.
#[test]
fn shifted_snapshot_header() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let mut tables = KeyedTables::new();
        let id = create(&mut tables, &host, &mut budget, Kind::Set, 5);
        let (checkpoint, mut fields) = save(
            &host,
            &budget,
            &tables,
            tables.iterator(id, Mode::Values).unwrap().1,
        );
        let (mut input, mut resumed) =
            Decoder::new(&host, &mut fields, &checkpoint, &policy, 1).unwrap();
        let copy = restore(&host, &mut resumed, &mut input, &tables);
        let cursor = CollectionIterator::read_snapshot(&mut input).unwrap();
        let owner = |o, t| Ok(o == ObjectId::new(5) && t == id);
        *host.0.read.lock().unwrap() = Some(1..2);
        assert!(matches!(
            copy.validate(&mut input, owner, |_| Ok(false), |_| Ok(false)),
            Err(SnapshotError::Invalid)
        ));
        assert!(matches!(
            Fields::default().encode(&host, &resumed, &copy, cursor),
            Err(SnapshotError::Invalid)
        ));
        *host.0.read.lock().unwrap() = None;
        copy.validate(&mut input, owner, |_| Ok(false), |_| Ok(false))
            .unwrap();
        input.finish().unwrap();
        assert_eq!(
            copy.snapshot_iterator_owner::<io::Error>(cursor).unwrap(),
            ObjectId::new(5)
        );
        assert_eq!(save(&host, &resumed, &copy, cursor).1.atoms, fields.atoms);
    }
}

/// A host view change during restore is a capacity fault. All reservations
/// must be returned and the unchanged image must remain usable.
#[test]
fn restore_extent() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let (tables, id) = host.map(&mut budget, 3);
        let (checkpoint, mut fields) = save(
            &host,
            &budget,
            &tables,
            tables.iterator(id, Mode::Values).unwrap().1,
        );
        for view in [&host.0.read, &host.0.write] {
            for len in [2, 4] {
                *view.lock().unwrap() = Some(0..len);
                let mut source = fields.clone();
                let (mut input, mut resumed) =
                    Decoder::new(&host, &mut source, &checkpoint, &policy, 1).unwrap();
                assert!(matches!(
                    ready(KeyedTables::read_snapshot(&host, &mut resumed, &mut input)),
                    Err(SnapshotError::Fault(Fault::Capacity))
                ));
                assert_eq!(resumed.used(Resource::MemoryBytes), 0);
                *view.lock().unwrap() = None;
            }
        }
        let (mut input, mut resumed) =
            Decoder::new(&host, &mut fields, &checkpoint, &policy, 1).unwrap();
        let copy = restore(&host, &mut resumed, &mut input, &tables);
        let cursor = CollectionIterator::read_snapshot(&mut input).unwrap();
        assert_eq!(
            copy.snapshot_iterator_owner::<io::Error>(cursor).unwrap(),
            ObjectId::new(0)
        );
        input.finish().unwrap();
        assert_eq!(copy.size(id).unwrap(), 1);
        assert_eq!(
            resumed.used(Resource::MemoryBytes),
            budget.used(Resource::MemoryBytes)
        );
    }
}

/// Cancellation during retirement leaves only the replacement charged.
/// No further guest mutation may publish after the old buffer drops.
#[test]
fn cancelled_retirement() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = TestHost::default();
        let mut budget = Budget::new(&policy);
        let (mut tables, id) = host.map(&mut budget, 2);
        host.0.cancel_drop.store(true, Relaxed);
        assert!(matches!(
            ready(tables.reserve(&host, &mut budget, 1)),
            Err(Fault::Cancelled)
        ));
        assert!(host.0.cancelled.swap(false, Relaxed));
        assert_eq!(
            budget.used(Resource::MemoryBytes),
            4 * size_of::<CollectionSlot>()
        );
        assert!(matches!(
            tables.set_reserved(&host, &mut budget, id, Value::Undefined, Value::Null),
            Err(Fault::Cancelled)
        ));
        assert_eq!(tables.size(id).unwrap(), 1);
    }
}

/// Unwinding retirement preserves both the replacement rows and their charge.
#[test]
fn retirement_keeps_the_funded_table() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut tables = KeyedTables::new();
    let id = create(&mut tables, &host, &mut budget, Kind::WeakMap, 1);
    let key = Value::Object(ObjectId::new(2));
    ready(tables.set(&host, &mut budget, id, key, key)).unwrap();

    host.0.panic_drop.store(true, Relaxed);
    let growth = catch_unwind(AssertUnwindSafe(|| {
        ready(tables.reserve(&host, &mut budget, 1))
    }));
    drop(growth.unwrap_err());
    assert_eq!(
        budget.used(Resource::MemoryBytes),
        4 * size_of::<CollectionSlot>()
    );
    assert!(tables.delete(&host, &mut budget, id, key).unwrap());

    host.0.panic_drop.store(true, Relaxed);
    let collection = catch_unwind(AssertUnwindSafe(|| {
        ready(tables.collect(&host, &mut budget))
    }));
    drop(collection.unwrap_err());
    assert_eq!(
        budget.used(Resource::MemoryBytes),
        size_of::<CollectionSlot>()
    );
    assert_eq!(tables.owner(id).unwrap(), ObjectId::new(1));
    ready(tables.set(&host, &mut budget, id, key, key)).unwrap();
    assert!(tables.delete(&host, &mut budget, id, key).unwrap());
}

/// A weak table rejects strong operations and ineligible primitives even
/// with spare capacity. Eligible objects and symbols remain usable.
#[test]
fn weak_tables_reject_strong_operations() {
    let host = Store::default();
    for policy in [Policy::default(), Policy::permissive()] {
        for kind in [Kind::WeakMap, Kind::WeakSet] {
            let mut budget = Budget::new(&policy);
            let mut tables = KeyedTables::default();
            let weak = create(&mut tables, &host, &mut budget, kind, 1);
            let key = Value::Object(ObjectId::new(2));
            ready(tables.set(&host, &mut budget, weak, key, Value::Null)).unwrap();
            ready(tables.reserve(&host, &mut budget, 2)).unwrap();
            let memory = budget.used(Resource::MemoryBytes);

            assert!(matches!(
                tables.iterator(weak, Mode::Entries),
                Err(Fault::InvalidState)
            ));
            let mut peer = KeyedTables::new();
            let mut peer_budget = Budget::new(&policy);
            let map = create(&mut peer, &host, &mut peer_budget, Kind::Map, 1);
            assert_eq!(map, weak);
            let (_, start) = peer.iterator(map, Mode::Entries).unwrap();
            let mut cursor = start;
            assert!(matches!(
                tables.snapshot_iterator_owner::<io::Error>(cursor),
                Err(SnapshotError::Invalid)
            ));
            assert!(matches!(
                tables.next(&host, &mut budget, &mut cursor),
                Err(Fault::InvalidState)
            ));
            assert_eq!(cursor, start);
            assert!(matches!(
                tables.clear(&host, &mut budget, weak),
                Err(Fault::InvalidState)
            ));
            assert!(matches!(
                tables.set_reserved(&host, &mut budget, weak, key, Value::Undefined),
                Err(Fault::InvalidState)
            ));
            let mut called = false;
            let copied = tables.copy_set(Owners::Standalone, &host, &mut budget, weak, |_, _| {
                called = true;
                Ok(ObjectId::new(3))
            });
            assert!(matches!(copied, Err(Fault::InvalidState)));
            assert!(!called);
            for invalid in [
                Value::Undefined,
                Value::Null,
                Value::Boolean(false),
                Value::Number(0.0),
                Value::BigInt(BigIntId::ZERO),
                Value::String(StringId::new(0)),
            ] {
                assert!(matches!(
                    ready(tables.set(&host, &mut budget, weak, invalid, key)),
                    Err(Fault::InvalidState)
                ));
                assert_eq!(tables.get(&host, &mut budget, weak, invalid).unwrap(), None);
            }

            assert_eq!(tables.kind(weak).unwrap(), kind);
            assert_eq!(tables.owner(weak).unwrap(), ObjectId::new(1));
            assert_eq!(tables.size(weak).unwrap(), 1);
            let expected = if kind == Kind::WeakSet {
                key
            } else {
                Value::Null
            };
            assert_eq!(
                tables.get(&host, &mut budget, weak, key).unwrap(),
                Some(expected)
            );
            let symbol = Value::Symbol(SymbolId::new(2));
            ready(tables.set(&host, &mut budget, weak, symbol, key)).unwrap();
            assert_eq!(tables.size(weak).unwrap(), 2);
            assert!(tables.delete(&host, &mut budget, weak, key).unwrap());
            let expected = if kind == Kind::WeakSet { symbol } else { key };
            assert_eq!(
                tables.get(&host, &mut budget, weak, symbol).unwrap(),
                Some(expected)
            );
            assert_eq!(budget.used(Resource::MemoryBytes), memory);
        }
    }
}

/// A deleted root can be reinserted after a dropped or refused growth.
/// Live and restored cursors must visit the inherited subtree before the new tail.
#[test]
fn suspended_reinsertion_with_inline_host_errors() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            for policy in [Policy::default(), Policy::permissive()] {
                reinsert::<8>(&policy);
                reinsert::<24>(&policy);
                reinsert::<64>(&policy);
                reinsert::<128>(&policy);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

fn reinsert<const N: usize>(policy: &Policy) {
    let host = PausedStore::<N>::default();
    let mut budget = Budget::new(policy);
    let mut tables = KeyedTables::new();
    let (a, b) = (Value::Null, Value::Undefined);
    ready(tables.reserve(&host, &mut budget, 3)).unwrap();
    let id = tables
        .map_entry(Owners::Standalone, &host, &mut budget, a, a, |_, _| {
            Ok(ObjectId::new(0))
        })
        .unwrap();
    tables.set_reserved(&host, &mut budget, id, b, a).unwrap();
    let mut cursor = tables.iterator(id, Mode::Entries).unwrap().1;
    assert_eq!(
        tables.next(&host, &mut budget, &mut cursor).unwrap(),
        Some((a, a))
    );
    assert!(tables.delete(&host, &mut budget, id, a).unwrap());
    let before = budget.used(Resource::MemoryBytes);
    let mut cx = Context::from_waker(Waker::noop());
    for refuse in [false, true] {
        host.entries.pause.store(true, Relaxed);
        host.entries.refuse.store(refuse, Relaxed);
        {
            let mut f = pin!(tables.set(&host, &mut budget, id, a, b));
            assert!(f.as_mut().poll(&mut cx).is_pending());
            if refuse {
                assert!(
                    matches!(f.poll(&mut cx), Poll::Ready(Err(Fault::Host(e))) if e.0 == [7; N])
                );
            }
        }
        assert_eq!(tables.size(id).unwrap(), 1);
        assert_eq!(tables.get(&host, &mut budget, id, a).unwrap(), None);
        assert_eq!(budget.used(Resource::MemoryBytes), before);
    }
    host.entries.pause.store(true, Relaxed);
    {
        let mut f = pin!(tables.set(&host, &mut budget, id, a, b));
        assert!(f.as_mut().poll(&mut cx).is_pending());
        assert!(matches!(f.poll(&mut cx), Poll::Ready(Ok(()))));
    }
    let mut fields = Fields::default();
    let saved = fields.encode(&host, &budget, &tables, cursor).unwrap();
    let (mut input, mut resumed) = Decoder::new(&host, &mut fields, &saved, policy, 1).unwrap();
    let copy = restore(&host, &mut resumed, &mut input, &tables);
    let position = CollectionIterator::read_snapshot(&mut input).unwrap();
    input.reconcile(&resumed).unwrap();
    input.finish().unwrap();
    for (tables, budget, mut cursor) in [
        (&tables, &mut budget, cursor),
        (&copy, &mut resumed, position),
    ] {
        assert_eq!(tables.size(id).unwrap(), 2);
        for (k, v) in [(b, a), (a, b)] {
            assert_eq!(tables.get(&host, budget, id, k).unwrap(), Some(v));
            assert_eq!(
                tables.next(&host, budget, &mut cursor).unwrap(),
                Some((k, v))
            );
        }
        assert_eq!(tables.next(&host, budget, &mut cursor).unwrap(), None);
    }
    assert_eq!(resumed.used(Resource::Fuel), budget.used(Resource::Fuel));
    fields.position = 0;
    let (mut input, mut resumed) = Decoder::new(&host, &mut fields, &saved, policy, 1).unwrap();
    host.entries.pause.store(true, Relaxed);
    {
        let mut f = pin!(KeyedTables::read_snapshot(&host, &mut resumed, &mut input));
        assert!(f.as_mut().poll(&mut cx).is_pending());
        host.cancelled.store(true, Relaxed);
        assert!(matches!(
            f.poll(&mut cx),
            Poll::Ready(Err(SnapshotError::Fault(Fault::Cancelled)))
        ));
    }
    assert_eq!(resumed.used(Resource::MemoryBytes), 0);
}

/// Selection happens only for admitted growth. A storage-only provider's
/// refusal survives conversion and a retry on the same table.
#[test]
fn independent_entry_provider() {
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc::TrySendError;

    #[derive(Default)]
    struct Services {
        entries: Entries<24>,
        selections: AtomicUsize,
        cancel_on_selection: bool,
    }

    impl Cancellation for Services {
        fn is_cancelled(&self) -> bool {
            self.cancel_on_selection && self.selections.load(Relaxed) != 0
        }
    }

    impl CollectionAccess for Services {
        type CollectionError = TrySendError<[u8; 24]>;
        type Tables = Entries<24>;

        fn collection_provider(&self) -> &Self::Tables {
            self.selections.fetch_add(1, Relaxed);
            &self.entries
        }
    }

    struct Signal(bool);

    impl Cancellation for Signal {
        fn is_cancelled(&self) -> bool {
            self.0
        }
    }

    for policy in [Policy::default(), Policy::permissive()] {
        let interrupted = Services {
            cancel_on_selection: true,
            ..Services::default()
        };
        interrupted.entries.pause.store(true, Relaxed);
        let mut tables = Collections::<Services>::new();
        let mut budget = Budget::new(&policy);
        assert_eq!(
            ready(tables.reserve(&interrupted, &mut budget, 1)),
            Err(Fault::Cancelled)
        );
        assert_eq!(interrupted.selections.load(Relaxed), 1);
        assert!(interrupted.entries.pause.load(Relaxed));
        assert_eq!(budget.used(Resource::MemoryBytes), 0);

        let host = Services::default();
        {
            let resource = Resource::MemoryBytes;
            let mut limits = policy.clone();
            limits.set(resource, Limit::Finite(0));
            let mut budget = Budget::new(&limits);
            assert_eq!(
                ready(tables.reserve(&host, &mut budget, 1)),
                Err(Fault::Exhausted(resource))
            );
            assert_eq!(host.selections.load(Relaxed), 0);
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
        let mut budget = Budget::new(&policy);
        let signal = Signal(false);
        let (a, b) = (Value::Null, Value::Undefined);
        ready(tables.reserve(&host, &mut budget, 2)).unwrap();
        let id = tables
            .map_entry(Owners::Standalone, &signal, &mut budget, a, b, |_, _| {
                Ok(ObjectId::new(0))
            })
            .unwrap();
        ready(tables.set(&host, &mut budget, id, a, a)).unwrap();
        assert_eq!(host.selections.load(Relaxed), 1);
        let memory = budget.used(Resource::MemoryBytes);
        host.entries.pause.store(true, Relaxed);
        host.entries.refuse.store(true, Relaxed);
        {
            let mut request = pin!(tables.set(&host, &mut budget, id, b, a));
            assert!(
                request
                    .as_mut()
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
            let result = std::thread::scope(|s| s.spawn(move || ready(request)).join().unwrap());
            assert_eq!(
                result,
                Err(Fault::Host(TrySendError::Disconnected([7; 24])))
            );
        }
        assert_eq!(host.selections.load(Relaxed), 2);
        assert_eq!(budget.used(Resource::MemoryBytes), memory);

        assert_eq!(tables.get(&signal, &mut budget, id, a).unwrap(), Some(a));
        assert_eq!(tables.get(&signal, &mut budget, id, b).unwrap(), None);
        ready(tables.set(&host, &mut budget, id, b, a)).unwrap();
        assert_eq!(tables.get(&signal, &mut budget, id, b).unwrap(), Some(a));
        assert_eq!(
            tables.clear(&Signal(true), &mut budget, id),
            Err(Fault::Cancelled)
        );
        assert_eq!(
            ready(tables.reserve(&host, &mut budget, 4)),
            Err(Fault::Cancelled)
        );
        assert_eq!(tables.size(id).unwrap(), 2);
        assert_eq!(host.selections.load(Relaxed), 3);
    }
}

/// Shifting an admitted writable view must not erase a neighboring Map.
#[test]
fn shifted_table_header() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let mut tables = KeyedTables::new();
    ready(tables.reserve(&host, &mut budget, 3)).unwrap();
    let a = create(&mut tables, &host, &mut budget, Kind::Map, 0);
    let b = create(&mut tables, &host, &mut budget, Kind::Map, 1);
    tables
        .set_reserved(&host, &mut budget, b, Value::Null, Value::Null)
        .unwrap();
    *host.0.read.lock().unwrap() = Some(1..4);
    *host.0.write.lock().unwrap() = Some(1..4);
    let clear = tables.clear(&host, &mut budget, a);
    *host.0.write.lock().unwrap() = None;
    *host.0.read.lock().unwrap() = None;
    assert_eq!(tables.size(b).unwrap(), 1);
    assert!(matches!(clear, Err(Fault::InvalidState)));
    *host.0.read.lock().unwrap() = Some(1..4);
    assert!(matches!(tables.owner(a), Err(Fault::InvalidState)));
    *host.0.read.lock().unwrap() = None;
    tables.clear(&host, &mut budget, a).unwrap();
    assert_eq!(
        tables.get(&host, &mut budget, b, Value::Null).unwrap(),
        Some(Value::Null)
    );
}

/// Adjacent live entries from the same owner cannot substitute for the searched key.
#[test]
fn shifted_occupied_entry() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let (mut tables, id) = host.map(&mut budget, 3);
    tables
        .set_reserved(&host, &mut budget, id, Value::Undefined, Value::Null)
        .unwrap();
    // Count the reads through writable admission on the ordinary update path.
    host.0.delay_read.store(usize::MAX, Relaxed);
    tables
        .set_reserved(&host, &mut budget, id, Value::Null, Value::Null)
        .unwrap();
    let reads = usize::MAX - host.0.delay_read.load(Relaxed);
    let new = Value::Boolean(true);
    *host.0.read.lock().unwrap() = Some(1..4);
    *host.0.write.lock().unwrap() = Some(1..4);
    // Both views move together after the search, just before writable admission.
    host.0.delay_read.store(reads - 1, Relaxed);
    let update = tables.set_reserved(&host, &mut budget, id, Value::Null, new);
    *host.0.write.lock().unwrap() = None;
    *host.0.read.lock().unwrap() = None;
    assert_eq!(
        tables
            .get(&host, &mut budget, id, Value::Undefined)
            .unwrap(),
        Some(Value::Null)
    );
    assert!(matches!(update, Err(Fault::InvalidState)));
    tables
        .set_reserved(&host, &mut budget, id, Value::Null, new)
        .unwrap();
    assert_eq!(
        tables.get(&host, &mut budget, id, Value::Null).unwrap(),
        Some(new)
    );
    assert_eq!(
        budget.used(Resource::MemoryBytes),
        3 * size_of::<CollectionSlot>()
    );
}

/// Clear retains old entries for live cursors. A matching owner and key on a
/// shifted view cannot turn a historical item into the destination of an edit.
#[test]
fn retained_entry_cannot_absorb_live_update() {
    let host = TestHost::default();
    host.0.hide_first.store(true, Relaxed);
    let mut budget = Budget::new(&Policy::default());
    let (mut tables, id) = host.map(&mut budget, 3);
    tables.clear(&host, &mut budget, id).unwrap();
    let key = Value::Null;
    tables
        .set_reserved(&host, &mut budget, id, key, key)
        .unwrap();
    host.0.delay_read.store(usize::MAX, Relaxed);
    tables
        .set_reserved(&host, &mut budget, id, key, key)
        .unwrap();
    let reads = usize::MAX - host.0.delay_read.load(Relaxed);
    let new = Value::Boolean(true);
    *host.0.read.lock().unwrap() = Some(0..3);
    *host.0.write.lock().unwrap() = Some(0..3);
    host.0.delay_read.store(reads - 1, Relaxed);
    let update = tables.set_reserved(&host, &mut budget, id, key, new);
    *host.0.write.lock().unwrap() = None;
    *host.0.read.lock().unwrap() = None;
    assert_eq!(tables.get(&host, &mut budget, id, key).unwrap(), Some(key));
    assert!(matches!(update, Err(Fault::InvalidState)), "{update:?}");
    tables
        .set_reserved(&host, &mut budget, id, key, new)
        .unwrap();
    assert_eq!(tables.get(&host, &mut budget, id, key).unwrap(), Some(new));
}

/// A matching balance cannot authorize a table growth or compaction refund.
#[test]
fn replacement_keeps_the_original_account() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Store::default();
        let [mut owner, mut other] = [(), ()].map(|()| Budget::new(&policy));
        let mut tables = KeyedTables::new();
        let mut second = KeyedTables::new();
        let id = create(&mut tables, &host, &mut owner, Kind::WeakMap, 1);
        let sibling = create(&mut second, &host, &mut other, Kind::WeakMap, 1);
        let key = Value::Object(ObjectId::new(2));
        ready(tables.set(&host, &mut owner, id, key, key)).unwrap();
        ready(second.set(&host, &mut other, sibling, key, key)).unwrap();
        assert!(tables.delete(&host, &mut owner, id, key).unwrap());
        let bytes = owner.used(Resource::MemoryBytes);
        let fuel = other.used(Resource::Fuel);
        assert_eq!(other.used(Resource::MemoryBytes), bytes);
        let result = ready(tables.reserve(&host, &mut other, 1));
        assert!(matches!(result, Err(Fault::InvalidState)));
        assert!(matches!(
            ready(tables.collect(&host, &mut other)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(other.used(Resource::MemoryBytes), bytes);
        assert_eq!(other.used(Resource::Fuel), fuel);
        assert_eq!(owner.used(Resource::MemoryBytes), bytes);
        ready(tables.reserve(&host, &mut owner, 1)).unwrap();
        assert_eq!(owner.used(Resource::MemoryBytes), 2 * bytes);
        ready(tables.collect(&host, &mut owner)).unwrap();
        assert_eq!(
            owner.used(Resource::MemoryBytes),
            size_of::<CollectionSlot>()
        );
        assert_eq!(other.used(Resource::MemoryBytes), bytes);
        assert_eq!(tables.owner(id).unwrap(), ObjectId::new(1));
    }
}

// Reusing charged Map capacity cannot bypass the stopped payer or bill a peer.
#[test]
fn retained_map_requires_its_payer() {
    let host = Store::default();
    let mut budget = Budget::new(&Policy::default());
    let mut other = Budget::new(&Policy::default());
    let mut tables = KeyedTables::new();
    let id = create(&mut tables, &host, &mut budget, Kind::Map, 0);
    let key = Value::Null;
    ready(tables.set(&host, &mut budget, id, key, key)).unwrap();
    ready(tables.reserve(&host, &mut budget, 3)).unwrap();
    for stopped in [false, true] {
        if stopped {
            host.cancelled.store(true, Relaxed);
            assert!(budget.poll(&host).is_err());
            host.cancelled.store(false, Relaxed);
        }
        let result = tables.set_reserved(&host, &mut other, id, key, Value::Undefined);
        assert!(matches!(result, Err(Fault::InvalidState)), "{result:?}");
        assert!(matches!(
            ready(tables.set(&host, &mut other, id, Value::Undefined, key)),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            tables.delete(&host, &mut other, id, key),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            tables.clear(&host, &mut other, id),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            tables.create(
                Owners::Standalone,
                &host,
                &mut other,
                Kind::Set,
                |_, _| unreachable!()
            ),
            Err(Fault::InvalidState)
        ));
        assert_eq!(other.used(Resource::Fuel), 0);
        assert_eq!(tables.size(id).unwrap(), 1);
        let mut inspect = Budget::new(&Policy::default());
        assert_eq!(tables.get(&host, &mut inspect, id, key).unwrap(), Some(key));
    }
}

/// Equal header positions and keys do not authorize foreign writable rows.
#[test]
fn foreign_rows() {
    assert_eq!(size_of::<CollectionSlot>(), 48);
    for position in [1, 0] {
        let host = TestHost::default();
        let mut budget = Budget::new(&Policy::permissive());
        let (mut source, id) = host.map(&mut budget, 3);
        let (mut target, other) = host.map(&mut budget, 3);
        assert_eq!(id, other);
        *host.0.exchange.lock().unwrap() = Some((position, CollectionSlot::default()));
        assert!(matches!(
            source.delete(&host, &mut budget, id, Value::Null),
            Err(Fault::InvalidState)
        ));
        let result = target.delete(&host, &mut budget, id, Value::Null);
        assert!(matches!(result, Err(Fault::InvalidState)), "{result:?}");
        // Corrupted rows cannot be laundered into a larger allocation.
        let exchange = host.0.exchange.lock().unwrap().take();
        let bytes = budget.used(Resource::MemoryBytes);
        assert!(matches!(
            ready(target.reserve(&host, &mut budget, 2)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        // Swap the rows back while publishing independent headers.
        *host.0.exchange.lock().unwrap() = exchange;
        for tables in [&mut target, &mut source] {
            tables
                .create(Owners::Standalone, &host, &mut budget, Kind::Map, |_, _| {
                    Ok(ObjectId::new(1))
                })
                .unwrap();
            assert_eq!(tables.size(id).unwrap(), 1);
            assert_eq!(
                tables.get(&host, &mut budget, id, Value::Null).unwrap(),
                Some(Value::Null)
            );
        }
    }
}

/// A host unwind while filling a new Map must retire the header with its owner.
#[test]
fn first_entry_unwind_releases_the_staged_owner() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut tables = Collections::<TestHost>::new();
    ready(tables.reserve(&host, &mut budget, 2)).unwrap();
    let bytes = budget.used(Resource::MemoryBytes);
    let key = Value::Null;
    let mut staged = None;
    let result = catch_unwind(AssertUnwindSafe(|| {
        tables.map_entry(Owners::Standalone, &host, &mut budget, key, key, |id, _| {
            staged = Some(id);
            host.0.panic_write.store(true, Relaxed);
            Ok(ObjectId::new(7))
        })
    }));
    result.unwrap_err();
    let id = staged.unwrap();
    assert!(matches!(tables.owner(id), Err(Fault::InvalidState)));
    assert!(tables.matches_heap(None));
    let owner = ObjectId::new(8);
    let retry = tables
        .map_entry(Owners::Standalone, &host, &mut budget, key, key, |_, _| {
            Ok(owner)
        })
        .unwrap();
    assert_eq!(retry, id);
    assert_eq!(tables.owner(id).unwrap(), owner);
    assert_eq!(tables.get(&host, &mut budget, id, key).unwrap(), Some(key));
    assert_eq!(budget.used(Resource::MemoryBytes), bytes);
}

/// Reusing a failed batch's position must consume its uncommitted header.
#[test]
fn rewound_header() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut tables = KeyedTables::new();
    ready(tables.reserve(&host, &mut budget, 1)).unwrap();
    let mut attempted = None;
    let incomplete = tables.map_entry(
        Owners::Standalone,
        &host,
        &mut budget,
        Value::Null,
        Value::Null,
        |id, _| {
            attempted = Some(id);
            Ok(ObjectId::new(7))
        },
    );
    assert!(matches!(incomplete, Err(Fault::Capacity)));
    *host.0.exchange.lock().unwrap() = Some((0, CollectionSlot::default()));
    let refused = tables.create(Owners::Standalone, &host, &mut budget, Kind::Map, |_, _| {
        panic!("owner called without the original header")
    });
    assert!(matches!(refused, Err(Fault::InvalidState)));
    let object = tables
        .create(Owners::Standalone, &host, &mut budget, Kind::Map, |_, _| {
            Ok(ObjectId::new(8))
        })
        .unwrap();
    assert_eq!(tables.owner(attempted.unwrap()).unwrap(), object);
}

/// Even equal keys and owners cannot make a retired item writable after clear.
#[test]
fn exchanged_items() {
    assert_eq!(size_of::<CollectionSlot>(), 48);
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let (mut tables, id) = host.map(&mut budget, 4);
    tables.clear(&host, &mut budget, id).unwrap();
    tables
        .set_reserved(&host, &mut budget, id, Value::Null, Value::Boolean(true))
        .unwrap();
    host.0.swap_items.store(true, Relaxed);
    let update = tables.delete(&host, &mut budget, id, Value::Null);
    assert!(matches!(update, Err(Fault::InvalidState)));
    assert_eq!(tables.size(id).unwrap(), 1);
    assert!(matches!(
        tables.get(&host, &mut budget, id, Value::Null),
        Err(Fault::InvalidState)
    ));
    // Restore the host row order on the next unrelated writable admission.
    host.0.swap_items.store(true, Relaxed);
    tables
        .create(Owners::Standalone, &host, &mut budget, Kind::Map, |_, _| {
            Ok(ObjectId::new(1))
        })
        .unwrap();
    assert_eq!(
        tables.get(&host, &mut budget, id, Value::Null).unwrap(),
        Some(Value::Boolean(true))
    );
    assert!(tables.delete(&host, &mut budget, id, Value::Null).unwrap());
    assert_eq!(tables.size(id).unwrap(), 0);
}

/// A live row cannot become spare capacity for a new table on a shuffled view.
#[test]
fn exchanged_spare() {
    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    let (mut tables, id) = host.map(&mut budget, 3);
    let mut published = 0;
    let mut create = || {
        host.0.swap_items.store(true, Relaxed);
        tables.create(Owners::Standalone, &host, &mut budget, Kind::Map, |_, _| {
            published += 1;
            Ok(ObjectId::new(1))
        })
    };
    assert!(matches!(create(), Err(Fault::InvalidState)));
    create().unwrap();
    assert_eq!(published, 1);
    assert_eq!(
        tables.get(&host, &mut budget, id, Value::Null).unwrap(),
        Some(Value::Null)
    );
}

/// A spare position cannot consume another allocation's live header.
#[test]
fn foreign_spare() {
    for reserve_first in [false, true] {
        let host = TestHost::default();
        let mut payer = Budget::new(&Policy::default());
        let mut target = KeyedTables::new();
        if reserve_first {
            ready(target.reserve(&host, &mut payer, 1)).unwrap();
        }
        let (mut source, id) = host.map(&mut payer, 3);
        ready(target.reserve(&host, &mut payer, 1)).unwrap();
        let bytes = payer.used(Resource::MemoryBytes);
        *host.0.exchange.lock().unwrap() = Some((0, CollectionSlot::default()));
        assert!(matches!(
            source.clear(&host, &mut payer, id),
            Err(Fault::InvalidState)
        ));
        let mut calls = 0;
        let mut create = |tables: &mut Collections<TestHost>| {
            tables.create(Owners::Standalone, &host, &mut payer, Kind::Set, |_, _| {
                calls += 1;
                Ok(ObjectId::new(1))
            })
        };
        let result = create(&mut target);
        assert!(matches!(result, Err(Fault::InvalidState)), "{result:?}");
        // Undo the exchanges during the next two loans and reuse both stores.
        create(&mut target).unwrap();
        create(&mut source).unwrap();
        assert_eq!(calls, 2);
        assert_eq!(payer.used(Resource::MemoryBytes), bytes);
        assert_eq!(target.kind(id).unwrap(), Kind::Set);
        assert_eq!(source.size(id).unwrap(), 1);
        assert_eq!(
            source.get(&host, &mut payer, id, Value::Null).unwrap(),
            Some(Value::Null)
        );
    }
}

/// Neither updating the found key nor following a missing branch may
/// reopen storage before observing a stop on the last searched item.
#[test]
fn stopped_search_cannot_edit_an_entry() {
    for (key, stop) in [
        (Value::Null, 3),
        (Value::Null, 4),
        (Value::Undefined, 3),
        (Value::Undefined, 4),
    ] {
        let host = TestHost::default();
        let mut budget = Budget::new(&Policy::default());
        let (mut tables, id) = host.map(&mut budget, 3);
        let bytes = budget.used(Resource::MemoryBytes);
        let fuel = budget.used(Resource::Fuel);
        // Stop on the item or the following address check. The next
        // borrow clears cancellation even when that borrow is writable.
        host.0.pulse_read.store(stop, Relaxed);
        let update = ready(tables.set(&host, &mut budget, id, key, Value::Boolean(true)));
        let mut inspect = Budget::new(&Policy::default());
        let size = tables.size(id).unwrap();
        let original = tables.get(&host, &mut inspect, id, Value::Null).unwrap();
        assert_eq!((size, original), (1, Some(Value::Null)));
        assert!(matches!(update, Err(Fault::Cancelled)), "{update:?}");
        assert_eq!(budget.used(Resource::Fuel), fuel + 2);
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        assert!(budget.poll(&host).is_err());
    }
}

/// A premature compaction must leave the original table and cursor intact.
/// Relocation then preserves a deleted position and reuses its old storage.
#[test]
fn compact_only_after_tracing() {
    let host = Store::default();
    let mut budget = Budget::new(&Policy::default());
    let mut tables = KeyedTables::new();
    create(&mut tables, &host, &mut budget, Kind::Map, 0);
    let mut map = create(&mut tables, &host, &mut budget, Kind::Map, 1);
    let obj = |i| Value::Object(ObjectId::new(i));
    for (key, value) in [(2, 3), (4, 5)] {
        ready(tables.set(&host, &mut budget, map, obj(key), obj(value))).unwrap();
    }
    let mut cursor = tables.iterator(map, Mode::Entries).unwrap().1;
    tables.next(&host, &mut budget, &mut cursor).unwrap();
    tables.delete(&host, &mut budget, map, obj(2)).unwrap();
    let count = tables.gc_len().unwrap();
    let mut slots = vec![GcSlot::default(); 6 + count];
    let mut gc = Gc::new(&mut slots, [6, 0, 0, 0, count, 0, 0, 0], &|| false).unwrap();
    let memory = budget.used(Resource::MemoryBytes);
    let trace = tables.gc_roots(&mut gc).unwrap();
    let early = trace.compact(&mut gc, &mut budget);
    assert_eq!(tables.gc_len().unwrap(), count);
    assert_eq!(early, Err(Fault::InvalidState));
    for paid in [false, true] {
        let polls = AtomicUsize::new(2);
        let cancelled = || polls.fetch_add(1, Relaxed) == 1;
        let mut gc = Gc::new(&mut slots, [6, 0, 0, 0, count, 0, 0, 0], &cancelled).unwrap();
        let trace = tables.gc_roots(&mut gc).unwrap();
        cursor.gc(&mut gc).unwrap();
        while let Some((space, id)) = gc.pop().unwrap() {
            if space == Space::Collection {
                trace.visit(id, &mut gc).unwrap();
            }
        }
        gc.plan().unwrap();
        if paid {
            // Interrupt the position lookup after the header moves from 1 to 0.
            let original = cursor;
            polls.store(0, Relaxed);
            assert_eq!(cursor.gc(&mut gc), Err(Fault::Cancelled));
            assert_eq!(cursor, original);
            cursor.gc(&mut gc).unwrap();
            map.gc(&mut gc).unwrap();
            trace.compact(&mut gc, &mut budget).unwrap();
        } else {
            let mut peer = Budget::new(&Policy::default());
            assert_eq!(trace.compact(&mut gc, &mut peer), Err(Fault::InvalidState));
        }
    }
    assert_eq!(budget.used(Resource::MemoryBytes), memory);
    // Unreachable objects 0 and 3 are gone. The next entry was (4, 5).
    assert_eq!(
        tables.next(&host, &mut budget, &mut cursor).unwrap(),
        Some((obj(2), obj(3)))
    );
    ready(tables.set(&host, &mut budget, map, obj(1), obj(3))).unwrap();
    assert_eq!(
        tables.get(&host, &mut budget, map, obj(1)).unwrap(),
        Some(obj(3))
    );
}

/// Equal extents and a common payer cannot authorize another table's marks.
#[test]
fn exchanged_collection_plans() {
    let host = Store::default();
    let mut budget = Budget::new(&Policy::default());
    let mut left = KeyedTables::new();
    let mut right = KeyedTables::new();
    let mut pair = |tables: &mut Collections<Store>| {
        let keep = create(tables, &host, &mut budget, Kind::Map, 0);
        ready(tables.set(&host, &mut budget, keep, Value::Null, Value::Number(31.0))).unwrap();
        let skip = create(tables, &host, &mut budget, Kind::Map, 1);
        ready(tables.set(&host, &mut budget, skip, Value::Null, Value::Number(47.0))).unwrap();
        (keep, skip)
    };
    let (mut first, _) = pair(&mut left);
    let (_, mut second) = pair(&mut right);
    let lengths = [2, 0, 0, 0, 4, 0, 0, 0];
    let mut a = [GcSlot::default(); 6];
    let mut b = [GcSlot::default(); 6];
    let mut a = Gc::new(&mut a, lengths, &|| false).unwrap();
    let mut b = Gc::new(&mut b, lengths, &|| false).unwrap();
    let ta = left.gc_roots(&mut a).unwrap();
    let tb = right.gc_roots(&mut b).unwrap();
    assert_eq!(ta.visit(0, &mut b), Err(Fault::InvalidState));
    first.gc(&mut a).unwrap();
    second.gc(&mut b).unwrap();
    while let Some((space, id)) = a.pop().unwrap() {
        if space == Space::Collection {
            ta.visit(id, &mut a).unwrap();
        }
    }
    while let Some((space, id)) = b.pop().unwrap() {
        if space == Space::Collection {
            tb.visit(id, &mut b).unwrap();
        }
    }
    a.plan().unwrap();
    b.plan().unwrap();
    let wrong = ta.compact(&mut b, &mut budget);
    assert_eq!(
        left.get(&host, &mut budget, first, Value::Null).unwrap(),
        Some(Value::Number(31.0))
    );
    assert_eq!(wrong, Err(Fault::InvalidState));
    second.gc(&mut b).unwrap();
    tb.compact(&mut b, &mut budget).unwrap();
    assert_eq!(
        right.get(&host, &mut budget, second, Value::Null).unwrap(),
        Some(Value::Number(47.0))
    );
}

/// Popping a table does not mark its entries. Even if the owner is
/// independently live, rebuilding this incomplete list would erase the map.
#[test]
fn popped_table_requires_a_visit() {
    let host = Store::default();
    let mut budget = Budget::new(&Policy::default());
    let mut tables = KeyedTables::new();
    let mut map = create(&mut tables, &host, &mut budget, Kind::Map, 0);
    ready(tables.set(&host, &mut budget, map, Value::Null, Value::Boolean(true))).unwrap();
    let count = tables.gc_len().unwrap();
    let memory = budget.used(Resource::MemoryBytes);
    let mut slots = vec![GcSlot::default(); 1 + count];
    let mut gc = Gc::new(&mut slots, [1, 0, 0, 0, count, 0, 0, 0], &|| false).unwrap();
    // An isolated entry used to pass planning and lose its table during
    // compaction. Refuse it while a fresh trace can still recover the map.
    let trace = tables.gc_roots(&mut gc).unwrap();
    gc.index(Space::Collection, 1).unwrap();
    let (_, item) = gc.pop().unwrap().unwrap();
    assert_eq!(trace.visit(item, &mut gc), Err(Fault::InvalidState));
    assert_eq!(gc.plan(), Err(Fault::InvalidState));
    let mut gc = Gc::new(&mut slots, [1, 0, 0, 0, count, 0, 0, 0], &|| false).unwrap();
    // An owner acquired after the pop cannot certify old work.
    map.gc(&mut gc).unwrap();
    assert!(gc.pop().unwrap().is_some());
    assert!(matches!(tables.gc_roots(&mut gc), Err(Fault::InvalidState)));
    let mut gc = Gc::new(&mut slots, [1, 0, 0, 0, count, 0, 0, 0], &|| false).unwrap();
    let trace = tables.gc_roots(&mut gc).unwrap();
    gc.object(ObjectId::new(0)).unwrap();
    map.gc(&mut gc).unwrap();
    while gc.pop().unwrap().is_some() {}
    assert_eq!(gc.plan(), Err(Fault::InvalidState));
    trace.visit(0, &mut gc).unwrap();
    assert_eq!(trace.visit(0, &mut gc), Err(Fault::InvalidState));
    let (space, item) = gc.pop().unwrap().unwrap();
    assert!(space == Space::Collection);
    assert_eq!(gc.plan(), Err(Fault::InvalidState));
    trace.visit(item, &mut gc).unwrap();
    gc.plan().unwrap();
    trace.compact(&mut gc, &mut budget).unwrap();
    assert_eq!(
        tables.get(&host, &mut budget, map, Value::Null).unwrap(),
        Some(Value::Boolean(true))
    );
    assert_eq!(budget.used(Resource::MemoryBytes), memory);
}

/// Coincident table and object indices cannot authorize another map's entries.
#[test]
fn saved_map_keeps_its_payer() {
    let host = Store::default();
    let policy = Policy::default();
    let mut owner = Budget::new(&policy);
    let mut peer = Budget::new(&policy);
    let mut target = KeyedTables::new();
    let mut other = KeyedTables::new();
    let key = Value::Null;
    let id = create(&mut target, &host, &mut owner, Kind::Map, 0);
    let foreign = create(&mut other, &host, &mut peer, Kind::Map, 0);
    ready(target.set(&host, &mut owner, id, key, Value::Null)).unwrap();
    ready(other.set(&host, &mut peer, foreign, key, Value::Undefined)).unwrap();
    let mut fields = Fields::default();
    let mut out = Encoder::new(&host, &mut fields, &owner, 1).unwrap();
    assert!(matches!(
        other.write_snapshot(&mut out),
        Err(SnapshotError::Fault(Fault::InvalidState))
    ));
    target.write_snapshot(&mut out).unwrap();
    let checkpoint = out.finish().unwrap();
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut fields, &checkpoint, &policy, 1).unwrap();
    let copy = restore(&host, &mut resumed, &mut input, &target);
    input.finish().unwrap();
    assert_eq!(
        copy.get(&host, &mut resumed, id, key).unwrap(),
        Some(Value::Null)
    );
}

/// An interrupted in-place rebuild cannot publish a truncated map.
#[test]
fn interrupted_map_rebuild() {
    let host = Store::default();
    let mut revoked = false;
    for stop in 1.. {
        let mut budget = Budget::new(&Policy::default());
        let mut tables = KeyedTables::new();
        let mut map = create(&mut tables, &host, &mut budget, Kind::Map, 0);
        ready(tables.set(&host, &mut budget, map, Value::Null, Value::Null)).unwrap();
        let count = tables.gc_len().unwrap();
        let mut slots = vec![GcSlot::default(); count + 1];
        let polls = AtomicUsize::new(stop);
        let cancelled = || polls.fetch_add(1, Relaxed) == stop - 1;
        let mut gc = Gc::new(&mut slots, [1, 0, 0, 0, count, 0, 0, 0], &cancelled).unwrap();
        let trace = tables.gc_roots(&mut gc).unwrap();
        map.gc(&mut gc).unwrap();
        while let Some((space, id)) = gc.pop().unwrap() {
            if space == Space::Collection {
                trace.visit(id, &mut gc).unwrap();
            }
        }
        gc.plan().unwrap();
        let memory = budget.used(Resource::MemoryBytes);
        polls.store(0, Relaxed);
        let result = trace.compact(&mut gc, &mut budget);
        assert_eq!(budget.used(Resource::MemoryBytes), memory);
        if polls.load(Relaxed) < stop {
            result.unwrap();
            assert_eq!(tables.size(map).unwrap(), 1);
            break;
        }
        assert_eq!(result, Err(Fault::Cancelled));
        match tables.size(map) {
            Ok(1) => {
                assert!(!revoked);
                assert_eq!(tables.gc_len().unwrap(), count);
            }
            Err(Fault::InvalidState) => {
                assert_ne!(stop, 1);
                revoked = true;
                assert_eq!(tables.gc_len(), Err(Fault::InvalidState));
            }
            other => panic!("poll {stop}: {other:?}"),
        }
    }
    assert!(revoked);
}

/// The host may clear its cancellation flag after the payer latched a stop.
/// An empty mark set can otherwise retire storage without a funded write.
#[test]
fn stopped_payer_cannot_compact_or_retire_a_map() {
    let host = Store::default();
    for retained in [true, false] {
        let mut budget = Budget::new(&Policy::default());
        let mut tables = KeyedTables::new();
        let mut id = create(&mut tables, &host, &mut budget, Kind::Map, 0);
        ready(tables.set(&host, &mut budget, id, Value::Null, Value::Boolean(true))).unwrap();
        let count = tables.gc_len().unwrap();
        let memory = budget.used(Resource::MemoryBytes);
        let mut slots = vec![GcSlot::default(); 1 + count];
        let cancelled = || host.cancelled();
        let mut gc = Gc::new(&mut slots, [1, 0, 0, 0, count, 0, 0, 0], &cancelled).unwrap();
        let trace = tables.gc_roots(&mut gc).unwrap();
        if retained {
            id.gc(&mut gc).unwrap();
        }
        while let Some((space, index)) = gc.pop().unwrap() {
            if space == Space::Collection {
                trace.visit(index, &mut gc).unwrap();
            }
        }
        gc.plan().unwrap();
        host.cancelled.store(true, Relaxed);
        assert!(matches!(budget.check(&host), Err(Fault::Cancelled)));
        host.cancelled.store(false, Relaxed);
        let result = trace.compact(&mut gc, &mut budget);
        assert_eq!(result, Err(Fault::Cancelled), "retained {retained}");
        assert_eq!(tables.gc_len().unwrap(), count);
        assert_eq!(tables.size(id).unwrap(), 1);
        assert_eq!(budget.used(Resource::MemoryBytes), memory);
    }
}

/// Keyed storage cannot adopt a foreign numbering through insertion or update.
#[test]
fn integer_keys_and_values_keep_their_numbering() {
    let host = Store::default();
    let mut budget = Budget::new(&Policy::default());
    let mut tables = KeyedTables::new();
    let map = create(&mut tables, &host, &mut budget, Kind::Map, 10);
    let home = jillclimb_value::BigIntSpace::fresh().unwrap();
    let peer = jillclimb_value::BigIntSpace::fresh().unwrap();
    let local = Value::BigInt(home.id(1));
    let foreign = Value::BigInt(peer.id(1));
    ready(tables.set(&host, &mut budget, map, local, local)).unwrap();
    assert_eq!(tables.get(&host, &mut budget, map, foreign).unwrap(), None);
    for (key, value) in [(foreign, local), (local, foreign)] {
        assert!(matches!(
            ready(tables.set(&host, &mut budget, map, key, value)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(
            tables.get(&host, &mut budget, map, local).unwrap(),
            Some(local)
        );
    }
    let next = Value::BigInt(home.id(2));
    ready(tables.set(&host, &mut budget, map, local, next)).unwrap();
    assert_eq!(
        tables.get(&host, &mut budget, map, local).unwrap(),
        Some(next)
    );
}
