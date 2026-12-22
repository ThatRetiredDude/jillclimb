#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::VecDeque;
use std::convert::Infallible;
use std::future::pending;
use std::num::NonZeroU32;
use std::pin::pin;
use std::str::ParseBoolError;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use jillclimb_collection::{CollectionHost, CollectionSlot, Collections};
use jillclimb_disposal::{Action, List, Method, Mode, Stack};
use jillclimb_duration::Duration;
use jillclimb_heap::{
    ActiveIterator, ExtensionId, FreshPromise, FunctionHome, GeneratorState, Heap, HeapHost,
    HeapSlot, HostCallable, Integrity, JointItem, JointIterator, JointKind, JointStep, ObjectKind,
    OwnedHeap, PrivateBinding, PrivateDeclaration, PrivateElement, PrivateFunctions, PrivateSet,
    ProxyKind, ProxySlots, Registration, Resources, ZipMode,
};
use jillclimb_heap_record::KeyRole;
use jillclimb_intrinsic::{Builtin, FunctionMethod, Intrinsic, IteratorField, WellKnownSymbol};
use jillclimb_iterator_state::{BufferKind, Buffered, State};
use jillclimb_policy::{Budget, Fault, Host, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Change, Descriptor, Kind, Partial};
use jillclimb_snapshot::{
    Atom, Checkpoint, Decoder, Encoder, Reader, SnapshotError, SnapshotRecordError, Writer,
};
use jillclimb_temporal::{Calendar, Date, Instant, Slots, Temporal, Zone};
use jillclimb_value::{BigIntId, ObjectId, ParameterId, PropertyKey, StringId, Value};

type Record = jillclimb_heap_record::Record<jillclimb_heap::PendingRequests>;
#[derive(Default)]
struct Provider {
    replay_slots: Option<Arc<AtomicUsize>>,
    replay_units: Option<Arc<AtomicUsize>>,
    slots: Mutex<Request>,
    units: Mutex<Request>,
    live: Arc<AtomicUsize>,
    cancelled: Arc<AtomicBool>,
    cancel_on_read: Arc<AtomicUsize>,
    cancel_on_write: Arc<AtomicBool>,
    clear_on_write: bool,
    short_read: Arc<AtomicUsize>,
    short_write: Arc<AtomicUsize>,
    rollback: Arc<AtomicUsize>,
    swap: Arc<Mutex<Option<(usize, usize)>>>,
    exchange: Exchange<HeapSlot>,
}

impl Provider {
    async fn supply<T>(
        &self,
        request: Request,
        count: usize,
        initial: T,
    ) -> Result<Buffer<T>, ParseBoolError>
    where
        T: Clone,
    {
        let n = match request {
            Request::Refuse => return Err("refuse".parse::<bool>().unwrap_err()),
            Request::Ready | Request::Delay => count,
            Request::Short => count - 1,
            Request::Long => count + 1,
        };
        self.live.fetch_add(1, Relaxed);
        let buffer = Buffer {
            replay: None,
            exchange: None,
            items: vec![initial; n],
            live: Arc::clone(&self.live),
            cancelled: Arc::clone(&self.cancelled),
            cancel_on_read: Arc::clone(&self.cancel_on_read),
            cancel_on_write: Arc::clone(&self.cancel_on_write),
            clear_on_write: self.clear_on_write,
            short_read: Arc::clone(&self.short_read),
            short_write: Arc::clone(&self.short_write),
            rollback: Arc::clone(&self.rollback),
            swap: Arc::clone(&self.swap),
        };
        if matches!(request, Request::Delay) {
            pending::<()>().await;
        }
        Ok(buffer)
    }
}

impl Host for Provider {
    type Error = ParseBoolError;
    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl HeapHost for Provider {
    type HeapSlots = Buffer<HeapSlot>;
    type StringUnits = Buffer<u16>;
    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
        let request = *self.slots.lock().unwrap();
        let mut slots = self.supply(request, count, HeapSlot::default()).await?;
        slots.exchange = Some(Arc::clone(&self.exchange));
        if let Some(read) = &self.replay_slots {
            slots.replay = Some((Arc::clone(read), slots.items.clone()));
        }
        Ok(slots)
    }
    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        let request = *self.units.lock().unwrap();
        let mut buffer = self.supply(request, count, 0xffff).await?;
        if let Some(read) = &self.replay_units {
            buffer.replay = Some((Arc::clone(read), vec![0; count]));
        }
        Ok(buffer)
    }
}

impl CollectionHost for Provider {
    type Error = ParseBoolError;
    type CollectionBuffer = Vec<CollectionSlot>;

    async fn collection_buffer(
        &self,
        count: usize,
    ) -> Result<Self::CollectionBuffer, ParseBoolError> {
        Ok(std::iter::repeat_with(CollectionSlot::default)
            .take(count)
            .collect())
    }
}

impl jillclimb_jobs::JobHost for Provider {
    type RequestOwner = jillclimb_heap::RequestOwner;
    type JobBuffer = Vec<jillclimb_jobs::JobSlot>;

    fn request_arenas() -> &'static jillclimb_jobs::RequestArenas {
        static ARENAS: jillclimb_jobs::RequestArenas = jillclimb_jobs::RequestArenas::new();
        &ARENAS
    }
    async fn job_buffer(&self, count: usize) -> Result<Self::JobBuffer, ParseBoolError> {
        Ok(std::iter::repeat_with(jillclimb_jobs::JobSlot::default)
            .take(count)
            .collect())
    }
}

#[derive(Clone, Copy, Debug)]
enum ListOp {
    Locale,
    Text,
    Parts,
    Options,
}

#[derive(Default, Clone, Copy)]
enum Request {
    #[default]
    Ready,
    Refuse,
    Short,
    Long,
    Delay,
}

struct Buffer<T> {
    replay: Option<(Arc<AtomicUsize>, Vec<T>)>,
    items: Vec<T>,
    live: Arc<AtomicUsize>,
    cancelled: Arc<AtomicBool>,
    cancel_on_read: Arc<AtomicUsize>,
    cancel_on_write: Arc<AtomicBool>,
    clear_on_write: bool,
    short_read: Arc<AtomicUsize>,
    short_write: Arc<AtomicUsize>,
    rollback: Arc<AtomicUsize>,
    swap: Arc<Mutex<Option<(usize, usize)>>>,
    exchange: Option<Exchange<T>>,
}

type Exchange<T> = Arc<Mutex<Option<(usize, T)>>>;

impl<T> AsRef<[T]> for Buffer<T> {
    fn as_ref(&self) -> &[T] {
        if self
            .cancel_on_read
            .fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1))
            == Ok(1)
        {
            self.cancelled.store(true, Relaxed);
        }
        if let Some((read, other)) = &self.replay
            && read.fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1).map(|v| v.max(1))) == Ok(1)
        {
            return other;
        }
        if self
            .short_read
            .fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1))
            == Ok(1)
        {
            return self.items.split_last().unwrap().1;
        }
        &self.items
    }
}

impl<T: Clone> AsMut<[T]> for Buffer<T> {
    fn as_mut(&mut self) -> &mut [T] {
        if self.clear_on_write {
            self.cancelled.store(false, Relaxed);
        }
        if self.cancel_on_write.swap(false, Relaxed) {
            self.cancelled.store(true, Relaxed);
        }
        if self
            .short_write
            .fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1))
            == Ok(1)
        {
            return self.items.split_last_mut().unwrap().1;
        }
        if let Some((a, b)) = self.swap.lock().unwrap().take() {
            self.items.swap(a, b);
        }
        if let Some(exchange) = &self.exchange
            && let Some((index, slot)) = &mut *exchange.lock().unwrap()
        {
            std::mem::swap(&mut self.items[*index], slot);
        }
        if self.exchange.is_some()
            && let Some((_, previous)) = &mut self.replay
        {
            if self
                .rollback
                .fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1))
                == Ok(1)
            {
                self.items[0] = previous[0].clone();
            }
            previous.clone_from_slice(&self.items);
        }
        &mut self.items
    }
}

impl<T> Drop for Buffer<T> {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Relaxed);
    }
}

#[derive(Clone, Default)]
struct Packet(VecDeque<Atom>);

impl Packet {
    fn capture(host: &Provider, budget: &Budget, heap: &Heap<Provider>) -> (Self, Checkpoint) {
        let mut data = Self::default();
        let mut out = Encoder::new(host, &mut data, budget, 1).unwrap();
        heap.write_snapshot(&mut out).unwrap();
        let checkpoint = out.finish().unwrap();
        (data, checkpoint)
    }
}

impl Writer for Packet {
    type Error = Infallible;
    fn write(&mut self, atom: Atom) -> Result<(), Infallible> {
        self.0.push_back(atom);
        Ok(())
    }
}

impl Reader for Packet {
    type Error = Infallible;
    fn read(&mut self) -> Result<Option<Atom>, Infallible> {
        Ok(self.0.pop_front())
    }
}

struct Mapped {
    host: Provider,
    budget: OwnedBudget,
    heap: OwnedHeap<Provider>,
    object: ObjectId,
    key: PropertyKey,
    cell: ParameterId,
}

impl Mapped {
    fn new() -> Self {
        let host = Provider::default();
        let mut budget = Budget::new(&Policy::default());
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 8, 1)).unwrap();
        let object = heap
            .create_object(
                &host,
                &mut budget,
                ObjectKind::Arguments { mapped: true },
                None,
            )
            .unwrap();
        let name = heap.intern_index(&host, &mut budget, 0).unwrap();
        let key = PropertyKey::String(name);
        assert!(
            heap.define(
                &host,
                &mut budget,
                object,
                key,
                Descriptor::data(Value::Null).into()
            )
            .unwrap()
        );
        let cell = heap
            .parameter_map(object, 1)
            .and_then(|mut map| map.link(&host, &mut budget, name))
            .unwrap();
        Self {
            host,
            budget,
            heap,
            object,
            key,
            cell,
        }
    }

    fn data(&mut self) -> Value {
        let property = self
            .heap
            .own(&self.host, &mut self.budget, self.object, self.key)
            .unwrap()
            .unwrap();
        let Kind::Data { value, .. } = property.kind else {
            panic!("expected data")
        };
        value
    }

    fn define(&mut self, desc: Partial) -> bool {
        self.heap
            .define(&self.host, &mut self.budget, self.object, self.key, desc)
            .unwrap()
    }
}

/// A fork preserves all mapped coordinates. Swapping only the underlying
/// cell must never redirect either a closure or an indexed property.
#[test]
fn forked_parameter_cells_keep_their_own_values() {
    let Mapped {
        host,
        mut budget,
        mut heap,
        object,
        key,
        cell,
    } = Mapped::new();
    let marker = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let mut payer = Budget::new(&Policy::default());
    let mut copy = finish(heap.duplicate(&host, &mut payer)).unwrap();
    let touch = |heap: &mut Heap<Provider>, budget: &mut Budget| {
        heap.replace_kind(&host, budget, marker, ObjectKind::Ordinary)
            .unwrap();
    };
    for direct in [false, true] {
        *host.exchange.lock().unwrap() = Some((cell.index() as usize, HeapSlot::default()));
        touch(&mut heap, &mut budget);
        let next = Value::Boolean(true);
        if direct {
            assert_eq!(
                copy.set_parameter(&host, &mut payer, cell, next),
                Err(Fault::InvalidState)
            );
        } else {
            assert_eq!(
                copy.define(&host, &mut payer, object, key, Partial::value(next)),
                Err(Fault::InvalidState)
            );
        }
        assert_eq!(copy.parameter(cell), Err(Fault::InvalidState));
        assert!(matches!(
            copy.own(&host, &mut payer, object, key),
            Err(Fault::InvalidState)
        ));
        touch(&mut copy, &mut payer);
        touch(&mut heap, &mut budget);
        *host.exchange.lock().unwrap() = None;
        for h in [&heap, &copy] {
            assert_eq!(h.parameter(cell), Ok(Value::Null));
        }
    }
    copy.set_parameter(&host, &mut payer, cell, Value::Boolean(true))
        .unwrap();
    assert_eq!(copy.parameter(cell), Ok(Value::Boolean(true)));
    assert_eq!(heap.parameter(cell), Ok(Value::Null));
}

/// Neither a displaced root nor a moved symbol may redirect iteration.
#[test]
fn well_known_slots_are_reciprocal() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = finish(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
    let (mut packet, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut packet, &checkpoint, &policy, 1).unwrap();
    let mut copy = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.reconcile(&resumed).unwrap();
    input.finish().unwrap();
    for (heap, budget) in [(&mut heap, &mut budget), (&mut copy, &mut resumed)] {
        let global = heap.intrinsic(Intrinsic::Global).unwrap();
        let (a, b) = (WellKnownSymbol::Iterator, WellKnownSymbol::AsyncIterator);
        let id = heap.well_known(a).unwrap();
        let other = heap.well_known(b).unwrap();
        let symbols = Intrinsic::ALL.len();
        for swap in [
            (symbols + a.index(), symbols + b.index()),
            (id.index() as usize, other.index() as usize),
        ] {
            *host.swap.lock().unwrap() = Some(swap);
            heap.replace_kind(&host, budget, global, ObjectKind::Ordinary)
                .unwrap();
            assert_eq!(heap.well_known(a), Err(Fault::InvalidState));
            assert_eq!(heap.well_known(b), Err(Fault::InvalidState));
            let mut data = Packet::default();
            let mut out = Encoder::new(&host, &mut data, budget, 1).unwrap();
            assert!(matches!(
                heap.write_snapshot(&mut out),
                Err(SnapshotError::Fault(Fault::InvalidState))
            ));
            *host.swap.lock().unwrap() = Some(swap);
            heap.replace_kind(&host, budget, global, ObjectKind::Ordinary)
                .unwrap();
            assert_eq!(heap.well_known(a), Ok(id));
            assert_eq!(heap.well_known(b), Ok(other));
        }
    }
}

/// A changing host view anywhere in realm validation must preserve its
/// capacity fault. The same staged roots still validate on a fresh attempt.
#[test]
fn root_validation_preserves_storage_faults() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut original = Budget::new(&policy);
        let heap = finish(jillclimb_bootstrap::initialize(&host, &mut original)).unwrap();
        let mut header = Packet::default();
        let checkpoint = Encoder::new(&host, &mut header, &original, 1)
            .unwrap()
            .finish()
            .unwrap();
        for after in 1.. {
            let mut data = header.clone();
            let (mut input, _) = Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
            host.short_read.store(after, Relaxed);
            let result = heap.check_realm(&mut input);
            if host.short_read.load(Relaxed) != 0 {
                assert!(after > WellKnownSymbol::ALL.len() + Intrinsic::ALL.len());
                result.unwrap();
                input.finish().unwrap();
                break;
            }
            assert!(
                matches!(result, Err(SnapshotError::Fault(Fault::Capacity))),
                "view {after} returned {result:?}"
            );
        }
        drop(heap);
        assert_eq!(host.live.load(Relaxed), 0);
    }
}

/// Restored realm roots retain native identity even for functions installed
/// as ordinary methods. Substituting another token or dropping a brand fails.
#[test]
fn restored_originals() {
    const INTL: u8 = 84;
    const ERROR: u8 = 1;
    const ORDINARY: u8 = 0;

    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let source = finish(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
    let (mut data, checkpoint) = Packet::capture(&host, &budget, &source);
    let (mut input, mut resumed) = Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
    let mut heap = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    heap.check_realm(&mut input).unwrap();
    let other = heap
        .kind(heap.intrinsic(Intrinsic::FunctionPrototype).unwrap())
        .unwrap();
    for name in [
        Intrinsic::ArrayValues,
        Intrinsic::Eval,
        Intrinsic::ThrowTypeError,
        Intrinsic::BigIntToString,
        Intrinsic::PromiseResolve,
        Intrinsic::Proxy,
        Intrinsic::ReflectGet,
    ] {
        let id = heap.intrinsic(name).unwrap();
        let original = heap.kind(id).unwrap();
        let replacements = if original.is_callable() {
            [
                other,
                ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call)),
            ]
        } else {
            [ObjectKind::Error, ObjectKind::Ordinary]
        };
        for replacement in replacements {
            assert_eq!(
                heap.replace_kind(&host, &mut resumed, id, replacement),
                Err(Fault::InvalidState)
            );
        }
        assert_eq!(heap.kind(id).unwrap(), original);
        // A corrupt root table must still fail full realm validation.
        let global = heap.intrinsic(Intrinsic::Global).unwrap();
        let swap = Some((Intrinsic::Global.index(), name.index()));
        *host.swap.lock().unwrap() = swap;
        heap.replace_kind(&host, &mut resumed, global, ObjectKind::Ordinary)
            .unwrap();
        let corrupt = heap.check_realm(&mut input);
        *host.swap.lock().unwrap() = swap;
        heap.replace_kind(&host, &mut resumed, global, ObjectKind::Ordinary)
            .unwrap();
        assert!(matches!(
            corrupt,
            Err(SnapshotError::Record(SnapshotRecordError::Reference))
        ));
    }
    let intl = heap.intrinsic(Intrinsic::Intl).unwrap();
    let ObjectKind::Intl { fallback } = heap.kind(intl).unwrap() else {
        panic!("missing Intl brand")
    };
    // No live rewrite can strip the restored brand. Exercise the same
    // malformed originals through the codec instead.
    for (kind, tag) in [(ObjectKind::Error, ERROR), (ObjectKind::Ordinary, ORDINARY)] {
        assert_eq!(
            heap.replace_kind(&host, &mut resumed, intl, kind),
            Err(Fault::InvalidState)
        );
        let (mut forged, checkpoint) = Packet::capture(&host, &budget, &source);
        let marker = [Atom::U8(INTL), Atom::U32(fallback.index())];
        let index = forged
            .0
            .make_contiguous()
            .windows(marker.len())
            .position(|atoms| atoms == marker)
            .unwrap();
        forged.0[index] = Atom::U8(tag);
        forged.0.remove(index + 1);
        let (mut reader, mut meter) =
            Decoder::new(&host, &mut forged, &checkpoint, &policy, 1).unwrap();
        let decoded = finish(Heap::read_snapshot(&host, &mut meter, &mut reader)).unwrap();
        assert!(matches!(
            decoded.check_realm(&mut reader),
            Err(SnapshotError::Invalid)
        ));
    }
    heap.check_realm(&mut input).unwrap();
    input.finish().unwrap();
}

/// Intercepted synchronous reads require these names even if no guest
/// has used them. A well-formed heap missing a spelling cannot be a realm.
#[test]
fn restored_iterator_fields() {
    let host = Provider::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let source = finish(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
    for (field, name) in [
        (IteratorField::Next, "next"),
        (IteratorField::Return, "return"),
        (IteratorField::Throw, "throw"),
        (IteratorField::Done, "done"),
        (IteratorField::Value, "value"),
    ] {
        assert_eq!(field.units(), name.encode_utf16().collect::<Vec<_>>());
        assert!(
            source
                .find(&host, &mut budget, field.units())
                .unwrap()
                .is_some()
        );
    }
    let (mut data, checkpoint) = Packet::capture(&host, &budget, &source);
    let word = b"done".map(|byte| Atom::U16(u16::from(byte)));
    let index = data
        .0
        .make_contiguous()
        .windows(word.len())
        .position(|w| w == word)
        .unwrap();
    data.0[index] = Atom::U16(u16::from(b'D'));
    let (mut input, mut resumed) = Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
    let heap = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    assert!(matches!(
        heap.check_realm(&mut input),
        Err(SnapshotError::Invalid)
    ));
}

/// A realm's fallback symbol has a single owner, an exact description,
/// and no registry entry. Invalid links must release all staged storage.
#[test]
fn restored_intl_symbol() {
    for policy in [Policy::default(), Policy::permissive()] {
        for (text, registered, extra, install) in [
            (jillclimb_heap::INTL_FALLBACK, true, false, true),
            ("IntlLegacyConstructedSymboL", false, false, true),
            (jillclimb_heap::INTL_FALLBACK, false, true, true),
            (jillclimb_heap::INTL_FALLBACK, false, false, false),
        ] {
            let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
            let mut rows: Vec<_> = (0..roots).map(|_| Record::Root(None)).collect();
            let name = StringId::new(u32::try_from(rows.len()).unwrap());
            let units: Vec<_> = text.encode_utf16().collect();
            rows.push(Record::String {
                end: units.len().try_into().unwrap(),
            });
            let fallback = jillclimb_value::SymbolId::new(u32::try_from(rows.len()).unwrap());
            rows.push(if registered {
                Record::RegisteredSymbol(name)
            } else {
                Record::Symbol(Some(name))
            });
            if extra {
                rows.push(Record::Symbol(Some(name)));
            }
            if install {
                rows[Intrinsic::Intl.index()] = Record::Root(Some(rows.len().try_into().unwrap()));
            }
            rows.push(Record::Object {
                realm: jillclimb_value::RealmId::PRIMARY,
                kind: ObjectKind::Intl { fallback },
                prototype: None,
                extensible: true,
            });
            check_policy_image(&policy, &rows, &units, false, |_| {});
        }
    }
}

/// Only the realm installer publishes the original Intl with a fresh symbol.
/// A failed root write rolls back both appends, even when the name is reused.
#[test]
fn intl_fallback_publication() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
    let text = jillclimb_heap::INTL_FALLBACK;
    finish(heap.reserve(&host, &mut budget, roots + 5, 2 * text.len())).unwrap();
    heap.initialize_roots(&host, &mut budget).unwrap();
    let proto = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::ObjectPrototype, proto)
        .unwrap();
    let name = heap.intern_str(&host, &mut budget, text).unwrap();
    let fallback = heap.create_symbol(&host, &mut budget, Some(name)).unwrap();
    let copy = ObjectKind::Intl { fallback };
    let before = Packet::capture(&host, &budget, &heap).0;
    assert!(matches!(
        heap.create_object(&host, &mut budget, copy, None),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        heap.install_intrinsic(Intrinsic::Intl, proto),
        Err(Fault::InvalidState)
    ));
    for cut in 3..=4 {
        // Hide the last staged slot during publication.
        host.short_write.store(cut, Relaxed);
        let result = heap.install_intl(&host, &mut budget);
        host.short_write.store(0, Relaxed);
        assert!(matches!(result, Err(Fault::Capacity)));
        assert_eq!(Packet::capture(&host, &budget, &heap).0.0, before.0);
    }
    heap.install_intl(&host, &mut budget).unwrap();
    let id = heap.intrinsic(Intrinsic::Intl).unwrap();
    assert_eq!(id.index(), fallback.index() + 2);
    assert!(matches!(
        heap.replace_kind(&host, &mut budget, id, copy),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        heap.replace_kind(&host, &mut budget, id, ObjectKind::Ordinary),
        Err(Fault::InvalidState)
    ));
    // Even with room for a new pair an occupied root cannot be replaced.
    finish(heap.reserve(&host, &mut budget, 2, text.len())).unwrap();
    let published = Packet::capture(&host, &budget, &heap).0;
    assert!(matches!(
        heap.install_intl(&host, &mut budget),
        Err(Fault::InvalidState)
    ));
    assert_eq!(Packet::capture(&host, &budget, &heap).0.0, published.0);
    let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut staging) = Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut staging, &mut input)).unwrap();
    input.finish().unwrap();
    assert_eq!(restored.kind(id).unwrap(), heap.kind(id).unwrap());
    assert_eq!(
        staging.used(Resource::MemoryBytes),
        budget.used(Resource::MemoryBytes)
    );
    assert_eq!(staging.used(Resource::Fuel), budget.used(Resource::Fuel));
}

/// Even identical proxy payloads have separate revocation rights. A moved
/// row cannot accept an update, including on a restored heap.
#[test]
fn revocation_requires_the_original_row() {
    let policy = Policy::permissive();
    let host = Provider::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 5, 0)).unwrap();
    let target = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let [(first, revoker), (other, second)] = [(), ()].map(|()| {
        heap.create_revocable_proxy(
            &host,
            &mut budget,
            ProxyKind::Object,
            ProxySlots {
                target,
                handler: target,
            },
            None,
        )
        .unwrap()
    });
    let active = heap.kind(first).unwrap();
    let (mut records, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut records, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::stage_snapshot(
        &host,
        &mut resumed,
        &mut input,
        |kind| Ok(matches!(kind, ObjectKind::Proxy { .. })),
    ))
    .unwrap();
    input.finish().unwrap();
    for (mut heap, mut budget) in [(heap, budget), (restored, resumed)] {
        let live = budget.used(Resource::MemoryBytes);
        let spent = budget.used(Resource::Fuel);
        let swap = Some((first.index() as usize, other.index() as usize));
        *host.swap.lock().unwrap() = swap;
        let result = heap.revoke_proxy(&host, &mut budget, revoker);
        let read = heap.kind(first);
        let mut data = Packet::default();
        let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
        let snapshot = heap.write_snapshot(&mut out);
        *host.swap.lock().unwrap() = swap;
        heap.replace_kind(&host, &mut budget, target, ObjectKind::Ordinary)
            .unwrap();
        assert_eq!(heap.kind(other), Ok(active));
        assert_eq!(result, Err(Fault::InvalidState));
        assert_eq!(read, Err(Fault::InvalidState));
        assert_eq!(snapshot, Err(SnapshotError::Fault(Fault::InvalidState)));
        assert_eq!(heap.kind(first), Ok(active));
        let retry = budget.used(Resource::Fuel);
        heap.revoke_proxy(&host, &mut budget, revoker).unwrap();
        assert_eq!(budget.used(Resource::Fuel) - retry, retry - spent);
        assert_eq!(budget.used(Resource::MemoryBytes), live);
        assert_eq!(heap.kind(other), Ok(active));
        heap.revoke_proxy(&host, &mut budget, second).unwrap();
    }
}

/// Ordinary heap paths must never skip traps. Revocation preserves
/// callability and clears both private references in a single transition.
#[test]
fn proxy_revocation() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 8, 1)).unwrap();
        let f = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call));
        let target = heap.create_object(&host, &mut budget, f, None).unwrap();
        let handler = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let (proxy, revoker) = heap
            .create_revocable_proxy(
                &host,
                &mut budget,
                ProxyKind::Function,
                ProxySlots { target, handler },
                None,
            )
            .unwrap();
        let active = heap.kind(proxy).unwrap();
        let linked = ObjectKind::ProxyRevoker(Some(proxy));
        // Another task cannot pay to clear either half of a revocable pair.
        let mut peer = Budget::new(&policy);
        let spent = budget.used(Resource::Fuel);
        let denied = heap.revoke_proxy(&host, &mut peer, revoker);
        assert_eq!(heap.kind(proxy), Ok(active));
        assert_eq!(heap.kind(revoker), Ok(linked));
        assert_eq!(denied, Err(Fault::InvalidState));
        assert_eq!(budget.used(Resource::Fuel), spent);
        assert_eq!(peer.used(Resource::Fuel), 0);
        let name = heap.intern_str(&host, &mut budget, "x").unwrap();
        let key = PropertyKey::String(name);
        assert!(
            heap.set_prototype(&host, &mut budget, handler, Some(proxy))
                .unwrap()
        );
        assert!(matches!(
            heap.lookup(&host, &mut budget, handler, key),
            Err(Fault::Unsupported)
        ));
        assert!(matches!(
            heap.lookup_units(&host, &mut budget, handler, &[1, 2]),
            Err(Fault::Unsupported)
        ));
        assert!(matches!(heap.extensible(proxy), Err(Fault::Unsupported)));
        assert!(matches!(
            heap.set_prototype(&host, &mut budget, proxy, None),
            Err(Fault::Unsupported)
        ));
        assert!(matches!(
            heap.own_keys(&host, &mut budget, proxy),
            Err(Fault::Unsupported)
        ));
        assert!(matches!(
            heap.prevent_extensions(&host, &mut budget, proxy),
            Err(Fault::Unsupported)
        ));
        assert!(matches!(
            heap.define(&host, &mut budget, proxy, key, Partial::default()),
            Err(Fault::Unsupported)
        ));
        for _ in 0..2 {
            heap.revoke_proxy(&host, &mut budget, revoker).unwrap();
            let revoked = heap.kind(proxy).unwrap();
            assert_eq!(
                revoked,
                ObjectKind::Proxy {
                    kind: ProxyKind::Function,
                    slots: None
                }
            );
            assert!(revoked.is_callable());
            assert_eq!(heap.kind(revoker).unwrap(), ObjectKind::ProxyRevoker(None));
        }
        // Cancellation stays latched in the payer and leaves a live pair intact.
        let (proxy, revoker) = heap
            .create_revocable_proxy(
                &host,
                &mut budget,
                ProxyKind::Function,
                ProxySlots { target, handler },
                None,
            )
            .unwrap();
        let active = heap.kind(proxy).unwrap();
        let linked = ObjectKind::ProxyRevoker(Some(proxy));
        host.cancel_on_write.store(true, Relaxed);
        assert!(matches!(
            heap.revoke_proxy(&host, &mut budget, revoker),
            Err(Fault::Cancelled)
        ));
        assert_eq!(heap.kind(proxy).unwrap(), active);
        assert_eq!(heap.kind(revoker).unwrap(), linked);
        host.cancelled.store(false, Relaxed);
        assert_eq!(budget.check(&host), Err(Fault::Cancelled));
    }
}

/// Live revocation requires two adjacent objects with matching roles and
/// links. A failed check must leave both slots and unrelated proxies intact.
#[test]
fn revocation_checks_both_slots() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 5, 0)).unwrap();

        // An adjacent index can name a slot that does not contain an object.
        let symbol = heap.create_symbol(&host, &mut budget, None).unwrap();
        let wrong = ObjectKind::ProxyRevoker(Some(ObjectId::new(symbol.index())));
        assert_eq!(
            heap.create_object(&host, &mut budget, wrong, None),
            Err(Fault::InvalidState)
        );
        assert_eq!(heap.symbol(symbol).unwrap(), None);
        let target = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let kind = ProxyKind::Object;
        let active = ObjectKind::Proxy {
            kind,
            slots: Some(ProxySlots {
                target,
                handler: target,
            }),
        };
        let revoked = ObjectKind::Proxy { kind, slots: None };
        let other = heap
            .create_object(&host, &mut budget, active, None)
            .unwrap();
        // Adjacency alone must not confer authority over a plain proxy.
        assert_eq!(
            heap.create_object(
                &host,
                &mut budget,
                ObjectKind::ProxyRevoker(Some(other)),
                None
            ),
            Err(Fault::InvalidState)
        );
        let slots = ProxySlots {
            target,
            handler: target,
        };
        let (proxy, revoker) = heap
            .create_revocable_proxy(&host, &mut budget, kind, slots, None)
            .unwrap();
        let linked = ObjectKind::ProxyRevoker(Some(proxy));
        for (receiver, replacement) in [
            (proxy, revoked),
            (proxy, ObjectKind::Ordinary),
            (revoker, ObjectKind::Ordinary),
            (revoker, ObjectKind::ProxyRevoker(Some(other))),
            (target, active),
            (target, linked),
        ] {
            assert_eq!(
                heap.replace_kind(&host, &mut budget, receiver, replacement),
                Err(Fault::InvalidState)
            );
        }
        assert_eq!(heap.kind(target).unwrap(), ObjectKind::Ordinary);

        host.short_read.store(1, Relaxed);
        assert_eq!(
            heap.revoke_proxy(&host, &mut budget, revoker),
            Err(Fault::Capacity)
        );
        assert_eq!(heap.kind(proxy).unwrap(), active);
        assert_eq!(heap.kind(revoker).unwrap(), linked);
        heap.revoke_proxy(&host, &mut budget, revoker).unwrap();
        assert_eq!(heap.kind(proxy).unwrap(), revoked);
        assert_eq!(heap.kind(revoker).unwrap(), ObjectKind::ProxyRevoker(None));
        assert_eq!(heap.kind(other).unwrap(), active);
    }
}

/// A live revoker must point to the live proxy immediately before it.
/// Both live and revoked proxies need an external verifier.
#[test]
fn proxy_snapshot_links() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 4, 0)).unwrap();
        let target = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let kind = ProxyKind::Object;
        let (proxy, revoker) = heap
            .create_revocable_proxy(
                &host,
                &mut budget,
                kind,
                ProxySlots {
                    target,
                    handler: target,
                },
                None,
            )
            .unwrap();
        let active = heap.kind(proxy).unwrap();
        let linked = ObjectKind::ProxyRevoker(Some(proxy));
        let revoked = ObjectKind::Proxy { kind, slots: None };
        let cleared = ObjectKind::ProxyRevoker(None);
        let ordinary = ObjectKind::Ordinary;
        // `linked` points to slot 1 in each image.
        for kinds in [
            [ordinary, revoked, linked, ordinary],
            [ordinary, ordinary, linked, ordinary],
            // The link skips its neighbor even though both proxies are live.
            [ordinary, active, active, linked],
            // A live revoker in the first slot has no preceding proxy.
            [linked, ordinary, ordinary, ordinary],
        ] {
            // Invalid links enter only through the record decoder.
            let mut records = Packet::default();
            let mut out = Encoder::new(&host, &mut records, &budget, 1).unwrap();
            for n in [4, 0, 4, 0] {
                out.u32(n).unwrap();
            }
            for kind in kinds {
                Record::Object {
                    realm: jillclimb_value::RealmId::PRIMARY,
                    kind,
                    prototype: None,
                    extensible: true,
                }
                .write(&mut out)
                .unwrap();
            }
            let checkpoint = out.finish().unwrap();
            let (mut input, mut resumed) =
                Decoder::new(&host, &mut records, &checkpoint, &policy, 1).unwrap();
            let result = finish(Heap::stage_snapshot(
                &host,
                &mut resumed,
                &mut input,
                |kind| Ok(matches!(kind, ObjectKind::Proxy { .. })),
            ));
            assert_eq!(
                result.err(),
                Some(SnapshotError::Record(SnapshotRecordError::Reference)),
                "{kinds:?}"
            );
            assert_eq!(resumed.used(Resource::MemoryBytes), 0);
        }

        // A live pair reads the target, handler, revoker and linked proxy.
        // A revoked pair has only the revoker row left to visit.
        for (first, second, reads) in [(active, linked, 4), (revoked, cleared, 1)] {
            if first == revoked {
                heap.revoke_proxy(&host, &mut budget, revoker).unwrap();
                assert_eq!(
                    heap.replace_kind(&host, &mut budget, proxy, active),
                    Err(Fault::InvalidState)
                );
                assert_eq!(
                    heap.batch()
                        .commit_kind(&host, &mut budget, revoker, linked),
                    Err(Fault::InvalidState)
                );
                heap.revoke_proxy(&host, &mut budget, revoker).unwrap();
                assert_eq!(heap.kind(proxy).unwrap(), revoked);
            }
            let (records, checkpoint) = Packet::capture(&host, &budget, &heap);
            let mut data = records.clone();
            let (mut input, mut resumed) =
                Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
            assert_eq!(
                finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).err(),
                Some(SnapshotError::Invalid)
            );
            assert_eq!(resumed.used(Resource::MemoryBytes), 0);
            for short in (0..=reads).rev() {
                let mut data = records.clone();
                let (mut input, mut resumed) =
                    Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
                let result = finish(Heap::stage_snapshot(
                    &host,
                    &mut resumed,
                    &mut input,
                    |kind| {
                        assert_eq!(kind, first);
                        host.short_read.store(short, Relaxed);
                        Ok(true)
                    },
                ));
                assert_eq!(host.short_read.load(Relaxed), 0);
                if short == 0 {
                    let restored = result.unwrap();
                    input.finish().unwrap();
                    assert_eq!(restored.kind(proxy).unwrap(), first);
                    assert_eq!(restored.kind(revoker).unwrap(), second);
                } else {
                    assert_eq!(result.err(), Some(SnapshotError::Fault(Fault::Capacity)));
                    assert_eq!(resumed.used(Resource::MemoryBytes), 0);
                }
                assert_eq!(host.live.load(Relaxed), 1);
            }
        }
    }
}

/// A standalone snapshot may contain a cleared revoker beside an unrelated
/// live proxy. Calling that revoker after restore must leave the proxy live.
#[test]
fn compacted_proxy_neighbors() {
    use jillclimb_gc::{Gc, GcSlot};

    let policy = Policy::default();
    for keep_live in [false, true] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 7, 0)).unwrap();
        let target = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let kind = ProxyKind::Object;
        let slots = ProxySlots {
            target,
            handler: target,
        };
        let [(active, _), (_, revoke), (proxy, partner)] = std::array::from_fn(|_| {
            heap.create_revocable_proxy(&host, &mut budget, kind, slots, None)
                .unwrap()
        });
        for id in [revoke, partner] {
            heap.revoke_proxy(&host, &mut budget, id).unwrap();
        }

        let n = heap.slot_count().unwrap() as usize;
        let mut scratch = vec![GcSlot::default(); n];
        let mut gc = Gc::new(&mut scratch, [n, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
        let trace = heap.gc_roots(&mut gc).unwrap();
        gc.object(revoke).unwrap();
        gc.object(proxy).unwrap();
        if keep_live {
            gc.object(active).unwrap();
        }
        while let Some((_, id)) = gc.pop().unwrap() {
            trace.visit(id, &mut gc).unwrap();
        }
        gc.plan().unwrap();
        trace.compact(&mut gc, &mut budget).unwrap();

        let proxy = gc.object(proxy).unwrap();
        let revoke = gc.object(revoke).unwrap();
        let active = keep_live.then(|| gc.object(active).unwrap());
        // The cleared revoker is first or follows the unrelated live proxy.
        // The revoked proxy is last, with no following slot to inspect.
        assert_eq!(revoke.index(), active.map_or(0, |id| id.index() + 1));
        assert_eq!(heap.slot_count(), Ok(proxy.index() + 1));

        let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
        let (mut input, mut resumed) =
            Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
        let mut restored = finish(Heap::stage_snapshot(
            &host,
            &mut resumed,
            &mut input,
            |kind| Ok(matches!(kind, ObjectKind::Proxy { .. })),
        ))
        .unwrap();
        input.reconcile(&resumed).unwrap();
        input.finish().unwrap();
        for (heap, budget) in [(&mut heap, &mut budget), (&mut restored, &mut resumed)] {
            heap.revoke_proxy(&host, budget, revoke).unwrap();
            assert_eq!(heap.kind(revoke), Ok(ObjectKind::ProxyRevoker(None)));
            assert_eq!(
                heap.kind(proxy),
                Ok(ObjectKind::Proxy { kind, slots: None })
            );
            if let Some(active) = active {
                assert_eq!(
                    heap.kind(active),
                    Ok(ObjectKind::Proxy {
                        kind,
                        slots: Some(slots),
                    })
                );
            }
        }
    }
}

/// A private field stamped on a proxy belongs to the proxy even after
/// revocation. Public property invariants do not exclude this private slot.
#[test]
fn proxy_private_field() {
    let policy = Policy::default();
    let host = Provider::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 4, 0)).unwrap();
    let target = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let (proxy, revoker) = heap
        .create_revocable_proxy(
            &host,
            &mut budget,
            ProxyKind::Object,
            ProxySlots {
                target,
                handler: target,
            },
            None,
        )
        .unwrap();
    let name = jillclimb_value::PrivateId::new(1).unwrap();
    let field = jillclimb_heap::PrivateElement::Field(Value::Object(proxy));
    assert!(
        heap.add_private_field(&host, &mut budget, proxy, name, Value::Object(proxy))
            .unwrap()
    );
    heap.revoke_proxy(&host, &mut budget, revoker).unwrap();
    let (mut records, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut records, &checkpoint, &policy, 1).unwrap();
    let staged = finish(Heap::stage_snapshot(
        &host,
        &mut resumed,
        &mut input,
        |kind| Ok(matches!(kind, ObjectKind::Proxy { .. })),
    ))
    .unwrap();
    input.finish().unwrap();
    assert_eq!(staged.private(&host, &mut resumed, target, name), Ok(None));
    assert_eq!(
        staged.private(&host, &mut resumed, proxy, name),
        Ok(Some(field))
    );
}

/// Object identities, deleted properties, registry symbols and future
/// growth costs survive restore. Spare host capacity is never disclosed.
#[test]
fn restored_links_and_growth() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut source = Heap::new();
    finish(source.reserve(&host, &mut budget, 20, 32)).unwrap();
    let name = source.intern(&host, &mut budget, &[0xd800, 23]).unwrap();
    let symbol = source.registered_symbol(&host, &mut budget, name).unwrap();
    let first = source
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let second = source
        .create_object(
            &host,
            &mut budget,
            ObjectKind::Array {
                length: 3,
                writable: false,
            },
            None,
        )
        .unwrap();
    let key = PropertyKey::String(name);
    let alias = PropertyKey::Symbol(symbol);
    assert!(
        source
            .set_prototype(&host, &mut budget, first, Some(second))
            .unwrap()
    );
    for (object, prop, target) in [
        (first, key, second),
        (first, alias, second),
        (second, key, first),
    ] {
        assert!(
            source
                .define(
                    &host,
                    &mut budget,
                    object,
                    prop,
                    Descriptor::data(Value::Object(target)).into()
                )
                .unwrap()
        );
    }
    source.delete(&host, &mut budget, first, key).unwrap();
    source
        .define(
            &host,
            &mut budget,
            first,
            key,
            Descriptor::data(Value::Object(second)).into(),
        )
        .unwrap();
    source
        .prevent_extensions(&host, &mut budget, first)
        .unwrap();

    let (packet, checkpoint) = Packet::capture(&host, &budget, &source);
    assert!(!packet.0.contains(&Atom::U16(0xffff)));
    let mut data = packet.clone();
    let (mut input, mut resumed) = Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
    let mut restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    assert_eq!(Packet::capture(&host, &resumed, &restored).0.0, packet.0);
    for (heap, meter) in [(&mut source, &mut budget), (&mut restored, &mut resumed)] {
        assert!(!heap.extensible(first).unwrap());
        assert_eq!(heap.prototype(first).unwrap(), Some(second));
        assert_eq!(heap.symbol_key(symbol).unwrap(), Some(name));
        for (object, prop, target) in [
            (first, key, second),
            (first, alias, second),
            (second, key, first),
        ] {
            let kind = heap.own(&host, meter, object, prop).unwrap().unwrap().kind;
            assert!(matches!(kind,Kind::Data{value:Value::Object(id),..} if id==target));
        }
        finish(heap.reserve(&host, meter, 12, 5)).unwrap();
        finish(heap.reserve(&host, meter, 30, 40)).unwrap();
    }
    for &resource in Resource::ALL {
        assert_eq!(budget.used(resource), resumed.used(resource));
    }
}

/// Spare slots and UTF-16 units share one saved charge. Reject an
/// oversized sum before either host request, even if each part fits.
#[test]
fn restore_checks_both_capacities() {
    let host = Provider::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 2, size_of::<HeapSlot>())).unwrap();
        let name = heap.intern(&host, &mut budget, &[0xd801, 0]).unwrap();
        let (mut packet, checkpoint) = Packet::capture(&host, &budget, &heap);
        drop(heap);
        *host.slots.lock().unwrap() = Request::Refuse;
        for index in [1, 2] {
            let mut forged = packet.clone();
            let Atom::U32(size) = &mut forged.0[index] else {
                panic!("missing capacity");
            };
            *size += 1;
            let (mut input, mut live) =
                Decoder::new(&host, &mut forged, &checkpoint, &policy, 1).unwrap();
            assert_eq!(
                finish(Heap::read_snapshot(&host, &mut live, &mut input)).err(),
                Some(SnapshotError::Record(SnapshotRecordError::Usage(
                    Resource::MemoryBytes
                )))
            );
            assert_eq!(live.used(Resource::MemoryBytes), 0);
        }
        *host.slots.lock().unwrap() = Request::Ready;
        let (mut input, mut live) =
            Decoder::new(&host, &mut packet, &checkpoint, &policy, 1).unwrap();
        let restored = finish(Heap::read_snapshot(&host, &mut live, &mut input)).unwrap();
        input.reconcile(&live).unwrap();
        input.finish().unwrap();
        assert_eq!(restored.string(name).unwrap(), [0xd801, 0]);
        drop(restored);
        assert_eq!(host.live.load(Relaxed), 0);
    }
}

fn check_image(records: &[Record], units: &[u16], valid: bool) {
    check_edited_image(records, units, valid, |_| {});
}

fn check_edited_image(
    records: &[Record],
    units: &[u16],
    valid: bool,
    edit: impl FnOnce(&mut Packet),
) {
    check_policy_image(&Policy::permissive(), records, units, valid, edit);
}

fn encode_heap_records(
    host: &Provider,
    original: &Budget,
    records: &[Record],
    units: &[u16],
) -> (Packet, Checkpoint) {
    let mut data = Packet::default();
    let mut out = Encoder::new(host, &mut data, original, 1).unwrap();
    for n in [records.len(), units.len(), records.len(), units.len()] {
        out.u32(n.try_into().unwrap()).unwrap();
    }
    for &unit in units {
        out.u16(unit).unwrap();
    }
    for row in records {
        row.write(&mut out).unwrap();
    }
    let checkpoint = out.finish().unwrap();
    (data, checkpoint)
}

fn check_policy_image(
    policy: &Policy,
    records: &[Record],
    units: &[u16],
    valid: bool,
    edit: impl FnOnce(&mut Packet),
) {
    let host = Provider::default();
    let mut original = Budget::new(policy);
    original
        .charge(
            &host,
            Resource::MemoryBytes,
            records.len() * size_of::<HeapSlot>() + size_of_val(units),
        )
        .unwrap();
    let (mut data, checkpoint) = encode_heap_records(&host, &original, records, units);
    edit(&mut data);
    let mut stream = data.clone();
    let (mut input, mut budget) = Decoder::new(&host, &mut stream, &checkpoint, policy, 1).unwrap();
    let result = finish(Heap::read_snapshot(&host, &mut budget, &mut input));
    if valid {
        let heap = result.unwrap();
        input.finish().unwrap();
        assert_eq!(Packet::capture(&host, &budget, &heap).0.0, data.0);
        assert_eq!(
            budget.used(Resource::MemoryBytes),
            original.used(Resource::MemoryBytes)
        );
    } else {
        assert!(matches!(result, Err(SnapshotError::Invalid)));
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
    }
    assert_eq!(host.live.load(Relaxed), 0);
}

/// History records must be attached to their realm's original constructor.
/// Restore validates even unused ranges, forward string links and overrides.
#[test]
fn regexp_history_images() {
    use jillclimb_intrinsic::RegExpMethod;
    use jillclimb_regexp_record::{History, Subject};

    let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
    let owner = u32::try_from(roots).unwrap();
    let text = StringId::new(owner + 3);
    let image = |history: History| {
        let mut records = Vec::new();
        for _ in 0..roots {
            records.push(Record::Root(None));
        }
        records[Intrinsic::RegExp.index()] = Record::Root(Some(owner));
        records.push(Record::Object {
            realm: jillclimb_value::RealmId::PRIMARY,
            kind: ObjectKind::Builtin(Builtin::RegExp(RegExpMethod::Constructor)),
            prototype: None,
            extensible: true,
        });
        let (head, tail) = history.split();
        records.push(Record::RegExpHead(head));
        records.push(Record::RegExpTail(tail));
        records.push(Record::String { end: 4 });
        records
    };
    let units = [65, 0xd83d, 0xdc1b, 66];
    let range = |i| match i {
        0 => Some(1..3),
        1 => Some(0..1),
        9 => Some(3..4),
        _ => None,
    };
    let mut good = History::matched::<()>(Subject::String(text), 9, |n| Ok(range(n))).unwrap();
    good.set_input(text);
    check_image(&image(good), &units, true);
    check_image(&image(History::empty()), &units, true);
    check_image(&image(History::invalid()), &units, true);
    let mut disabled = History::invalid();
    disabled.set_input(text);
    check_image(&image(disabled), &units, true);
    let mut invalid = good;
    invalid.set_input(StringId::new(owner));
    check_image(&image(invalid), &units, false);
    let wrong = Subject::String(StringId::new(owner + 2));
    check_image(
        &image(History::matched::<()>(wrong, 9, |n| Ok(range(n))).unwrap()),
        &units,
        false,
    );
    for capture in [0, 1, 7, 9, 12] {
        let invalid = History::matched::<()>(Subject::String(text), 12, |n| {
            Ok(if n == capture { Some(4..5) } else { range(n) })
        })
        .unwrap();
        check_image(&image(invalid), &units, false);
    }
    for index in [roots + 1, roots + 2] {
        let mut records = image(History::empty());
        records.remove(index);
        check_image(&records, &units, false);
    }
    let mut records = image(good);
    records[Intrinsic::RegExp.index()] = Record::Root(None);
    check_image(&records, &units, false);
    let mut records = image(good);
    records[roots] = Record::Object {
        realm: jillclimb_value::RealmId::PRIMARY,
        kind: ObjectKind::Ordinary,
        prototype: None,
        extensible: true,
    };
    check_image(&records, &units, false);
    let mut records = image(History::invalid());
    records[roots + 2] = Record::RegExpTail(good.split().1);
    check_image(&records, &units, false);
}

/// Even identical history records belong to distinct constructors. Reject a
/// swapped writable row before publishing the match in the wrong realm.
#[test]
fn regexp_history_owner() {
    use jillclimb_regexp_record::{History, Subject};

    let host = Provider::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    let slots = Intrinsic::ALL.len() * 2 + WellKnownSymbol::ALL.len() + 10;
    finish(heap.reserve(&host, &mut budget, slots, 2)).unwrap();
    heap.initialize_roots(&host, &mut budget).unwrap();
    let global = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::Global, global).unwrap();
    let first = heap.install_regexp(&host, &mut budget, None).unwrap();
    let primary = heap.realm();
    let input = heap.intern(&host, &mut budget, &[1, 2]).unwrap();
    let history = History::matched::<()>(Subject::String(input), 2, |_| Ok(Some(0..2))).unwrap();
    let mut batch = heap.batch();
    let realm = batch
        .append_roots(&host, &mut budget, NonZeroU32::MIN)
        .unwrap();
    let second = batch.install_regexp(&host, &mut budget, None).unwrap();
    batch.commit();
    heap.enter_realm(primary).unwrap();
    let before = Packet::capture(&host, &budget, &heap).0;
    for position in [1, 2] {
        let at = |id: ObjectId| (id.index() + position) as usize;
        let swap = Some((at(first), at(second)));
        *host.swap.lock().unwrap() = swap;
        let write = heap
            .batch()
            .commit_regexp(&host, &mut budget, Some(&history), None, None);
        let read = heap.regexp_history();
        *host.swap.lock().unwrap() = swap;
        heap.replace_kind(&host, &mut budget, global, ObjectKind::Ordinary)
            .unwrap();
        heap.enter_realm(realm).unwrap();
        assert_eq!(heap.regexp_history().unwrap(), History::empty());
        heap.enter_realm(primary).unwrap();
        assert_eq!(write, Err(Fault::InvalidState));
        assert_eq!(read, Err(Fault::InvalidState));
        assert_eq!(Packet::capture(&host, &budget, &heap).0.0, before.0);
    }
    heap.batch()
        .commit_regexp(&host, &mut budget, Some(&history), None, None)
        .unwrap();
    assert_eq!(heap.regexp_history().unwrap(), history);
}

/// History, lastIndex, iterator completion and new result identities change
/// together. Refusing the final destination or cancelling its host view
/// must leave the entire serialized heap intact.
#[test]
fn regexp_history_publication() {
    use jillclimb_regexp_record::{History, Subject};

    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 10;
        finish(heap.reserve(&host, &mut budget, slots, 16)).unwrap();
        heap.initialize_roots(&host, &mut budget).unwrap();
        let ctor = heap.install_regexp(&host, &mut budget, None).unwrap();
        let regexp = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let key = PropertyKey::String(heap.intern_str(&host, &mut budget, "lastIndex").unwrap());
        assert!(
            heap.define(
                &host,
                &mut budget,
                regexp,
                key,
                Descriptor::data(Value::Number(0.0)).into()
            )
            .unwrap()
        );
        let input = heap.intern(&host, &mut budget, &[0xd83d, 0xdc1b]).unwrap();
        let capture = jillclimb_heap::RegExpIteration {
            regexp,
            input,
            global: false,
            unicode: true,
        };
        let iter = heap
            .create_regexp_iterator(&host, &mut budget, capture, None)
            .unwrap();
        let before = Packet::capture(&host, &budget, &heap).0;
        let history =
            History::matched::<()>(Subject::String(input), 1, |_| Ok(Some(0..2))).unwrap();
        let write = Some((regexp, key, Value::Number(2.0)));

        for target in [regexp, ObjectId::new(ctor.index() + 1), iter] {
            let mut batch = heap.batch();
            let pending = batch
                .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
                .unwrap();
            host.cancel_on_write.store(target == iter, Relaxed);
            let result =
                batch.commit_regexp(&host, &mut budget, Some(&history), write, Some(target));
            if target == iter {
                assert_eq!(result, Err(Fault::Cancelled));
                host.cancelled.store(false, Relaxed);
                assert_eq!(budget.check(&host), Err(Fault::Cancelled));
                // Fund a copy to inspect and retry after sticky cancellation.
                let mut fresh = Budget::new(&policy);
                heap = finish(heap.duplicate(&host, &mut fresh)).unwrap();
                budget = fresh;
            } else {
                assert_eq!(result, Err(Fault::InvalidState));
            }
            assert_eq!(heap.kind(pending), Err(Fault::InvalidState));
            assert_eq!(Packet::capture(&host, &budget, &heap).0.0, before.0);
        }

        let mut batch = heap.batch();
        let pending = batch
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        batch
            .commit_regexp(&host, &mut budget, Some(&history), write, Some(iter))
            .unwrap();
        assert_eq!(heap.kind(pending).unwrap(), ObjectKind::Ordinary);
        assert_eq!(heap.regexp_history().unwrap(), history);
        let d = heap.own(&host, &mut budget, regexp, key).unwrap().unwrap();
        assert!(matches!(
            d.kind,
            Kind::Data {
                value: Value::Number(2.0),
                ..
            }
        ));
        assert!(matches!(
            heap.kind(iter).unwrap(),
            ObjectKind::RegExpStringIterator { done: true, .. }
        ));
    }
}

/// Private argument slots cannot be used as guest values. Each serialized
/// link and handle must already exist when its node is restored.
#[test]
fn argument_list_images() {
    let head = || Record::Argument(None);
    let append = |previous, value| Record::Argument(Some((previous, value)));
    let object = || Record::Object {
        realm: jillclimb_value::RealmId::PRIMARY,
        kind: ObjectKind::Ordinary,
        prototype: None,
        extensible: true,
    };
    check_image(
        &[
            head(),
            object(),
            append(0, Value::Object(ObjectId::new(1))),
            append(2, Value::Null),
            append(0, Value::Undefined),
        ],
        &[],
        true,
    );
    for rows in [
        vec![append(0, Value::Null)],
        vec![head(), append(2, Value::Null), head()],
        vec![object(), append(0, Value::Null)],
        vec![Record::ForIn(None), append(0, Value::Null)],
        vec![head(), append(0, Value::Object(ObjectId::new(0)))],
        vec![head(), append(0, Value::Object(ObjectId::new(2))), object()],
        vec![head(), append(0, Value::String(StringId::new(0)))],
        vec![head(), append(0, Value::BigInt(BigIntId::ZERO))],
        vec![
            Record::String { end: 0 },
            object(),
            head(),
            Record::Property {
                owner: ObjectId::new(1),
                key: PropertyKey::String(StringId::new(0)),
                descriptor: Some(Descriptor::data(Value::Object(ObjectId::new(2)))),
            },
        ],
    ] {
        check_image(&rows, &[], false);
    }
}

/// A prototype reply can create an iterator only in the heap of its new target.
#[test]
fn iterator_constructor_keeps_target() {
    use jillclimb_call::{BuiltinStep, Call, CallStep};
    use jillclimb_intrinsic::IteratorMethod;
    use jillclimb_iterator_builtin::{begin, resume};
    let host = Provider::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut open = || {
        let mut heap = finish(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
        finish(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
        let handler = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let target = heap.intrinsic(Intrinsic::Object).unwrap();
        let proxy = heap
            .create_proxy(
                &host,
                &mut budget,
                ProxyKind::Constructor,
                ProxySlots { target, handler },
            )
            .unwrap();
        let call = Call {
            args: &[],
            receiver: Value::Undefined,
            new_target: Some(proxy),
        };
        let step = finish(begin(
            &host,
            &mut budget,
            &mut heap,
            IteratorMethod::Constructor,
            call,
        ))
        .unwrap();
        let CallStep::Call { resume, .. } = step else {
            panic!("{step:?}")
        };
        (heap, proxy, resume)
    };
    let (mut left, proxy, next) = open();
    let (mut right, peer, _) = open();
    assert_eq!(proxy, peer);
    let count = right.slot_count().unwrap();
    let fuel = budget.used(Resource::Fuel);
    let reply = Ok(Value::Object(proxy));
    let out = finish(resume(&host, &mut budget, &mut right, next, reply));
    assert_eq!(right.slot_count().unwrap(), count, "{out:?}");
    assert!(matches!(out, Err(Fault::InvalidState)));
    assert_eq!(fuel, budget.used(Resource::Fuel));
    let answer = finish(resume(&host, &mut budget, &mut left, next, reply)).unwrap();
    let CallStep::Complete(BuiltinStep::Return(Value::Object(object))) = answer else {
        panic!("{answer:?}")
    };
    assert_eq!(left.prototype(object).unwrap(), Some(proxy));
}

/// An inherited setter's descriptor reply cannot stage a write on another
/// heap, even when both proxies have the same index and share a payer.
#[test]
fn inherited_setter_retains_proxy() {
    use jillclimb_call::{BuiltinStep, CallStep, OwnQuery, Source};
    use jillclimb_prototype_setter::{Setter, begin};

    let host = Provider::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut open = || {
        let mut heap = finish(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
        finish(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
        let target = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let slots = ProxySlots {
            target,
            handler: target,
        };
        let proxy = heap
            .create_proxy(&host, &mut budget, ProxyKind::Object, slots)
            .unwrap();
        let CallStep::Forward {
            args: Source::Own(OwnQuery::Attributes, object, _),
            resume,
            ..
        } = finish(begin(
            &host,
            &mut budget,
            &mut heap,
            Setter::IteratorTag(Value::Null),
            Value::Object(proxy),
        ))
        .unwrap()
        else {
            panic!()
        };
        assert_eq!(object, proxy);
        (heap, proxy, resume)
    };
    let (mut heap, proxy, reply) = open();
    let (mut peer, other, _) = open();
    assert_eq!(proxy, other);
    let slots = peer.slot_count().unwrap();
    let fuel = budget.used(Resource::Fuel);
    let wrong = finish(reply.resume(&host, &mut budget, &mut peer, Ok(Value::Undefined)));
    assert_eq!(slots, peer.slot_count().unwrap(), "{wrong:?}");
    assert!(matches!(wrong, Err(Fault::InvalidState)));
    assert_eq!(budget.used(Resource::Fuel), fuel);
    let CallStep::Call { resume, .. } =
        finish(reply.resume(&host, &mut budget, &mut heap, Ok(Value::Undefined))).unwrap()
    else {
        panic!()
    };
    let returned = Ok(Value::Boolean(true));
    assert!(matches!(
        finish(resume.resume(&host, &mut budget, &mut peer, returned)),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        finish(resume.resume(&host, &mut budget, &mut heap, returned)),
        Ok(CallStep::Complete(BuiltinStep::Return(Value::Undefined)))
    ));
}

/// A thrown iterator reply cannot finish the same numbered helper
/// in a different heap. Both calls still accept their own replies.
#[test]
fn buffered_reply_cannot_finish_another_heap() {
    use jillclimb_call::{BuiltinStep, Call, CallStep, WorkStep};
    use jillclimb_iterator_buffered::Method;
    use jillclimb_iterator_state::Command;
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut open = || {
            let mut heap = Heap::new();
            finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
            let iterator = heap
                .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
                .unwrap();
            let next = heap
                .create_object(
                    &host,
                    &mut budget,
                    ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call)),
                    None,
                )
                .unwrap();
            let mode = jillclimb_heap::BufferedMode::Chunks(NonZeroU32::MIN);
            let helper = heap
                .create_buffered_helper(&host, &mut budget, iterator, Some(next), mode, None)
                .unwrap();
            let call = Call {
                args: &[],
                receiver: Value::Object(helper),
                new_target: None,
            };
            let WorkStep::Run(CallStep::Call { resume, .. }) =
                finish(jillclimb_iterator_buffered::begin(
                    &host,
                    &mut budget,
                    &mut heap,
                    Method::Helper(Command::Next),
                    call,
                ))
                .unwrap()
            else {
                panic!()
            };
            (heap, helper, resume)
        };
        let (mut left, id, reply) = open();
        let (mut right, peer, other) = open();
        assert_eq!(id, peer);
        let before = right.kind(peer).unwrap();
        let fuel = budget.used(Resource::Fuel);
        let attempt =
            finish(reply.resume(&host, &mut budget, &mut right, &mut [], Err(Value::Null)));
        assert!(
            matches!(attempt, Err(Fault::InvalidState)),
            "{attempt:?} {:?}",
            right.kind(peer)
        );
        assert_eq!(right.kind(peer).unwrap(), before);
        assert_eq!(budget.used(Resource::Fuel), fuel);
        // A matching reply on its original heap cannot charge a different task.
        let mut other_budget = Budget::new(&policy);
        let attempt = finish(reply.resume(
            &host,
            &mut other_budget,
            &mut left,
            &mut [],
            Err(Value::Null),
        ));
        assert!(matches!(attempt, Err(Fault::InvalidState)));
        assert_eq!(other_budget.used(Resource::Fuel), 0);
        for (heap, resume) in [(&mut left, reply), (&mut right, other)] {
            assert!(matches!(
                finish(resume.resume(&host, &mut budget, heap, &mut [], Err(Value::Null))),
                Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Throw(
                    Value::Null
                ))))
            ));
            assert_eq!(
                heap.kind(id).unwrap(),
                ObjectKind::IteratorHelper(State::Completed)
            );
        }
    }
}

/// Parked enumeration claims authenticate the writable row even before
/// either cursor has published a pending or visited key.
#[test]
fn enumeration_claims_stay_with_their_slots() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
        let object = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let mut batch = heap.batch();
        let first = batch
            .start_for_in(&host, &mut budget, Some(object))
            .unwrap();
        let other = batch.start_for_in(&host, &mut budget, None).unwrap();
        batch.commit();
        let before = heap.for_in(first).unwrap();
        let swap = Some((first.0 as usize, other.0 as usize));
        let id = ObjectId::new(first.0);
        *host.swap.lock().unwrap() = swap;
        let claim = heap.claim_parked_token(id);
        let read = heap.for_in(first);
        assert_eq!(
            (claim, read),
            (Err(Fault::InvalidState), Err(Fault::InvalidState))
        );
        *host.swap.lock().unwrap() = swap;
        assert_eq!(heap.claim_parked_token(id), Ok(true));
        assert_eq!(heap.for_in(first), Ok(before));
        assert_eq!(heap.claim_parked_token(ObjectId::new(other.0)), Ok(true));
    }
}

/// Pending keys belonging to one cursor cannot be reordered on a later
/// host view. A rejected pop leaves the cursor on the original name.
#[test]
fn enumeration_keys_stay_with_their_slots() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 9, 3)).unwrap();
        let object = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let names =
            (*b"abc").map(|byte| heap.intern(&host, &mut budget, &[u16::from(byte)]).unwrap());
        let mut batch = heap.batch();
        let id = batch
            .start_for_in(&host, &mut budget, Some(object))
            .unwrap();
        batch.commit();
        let scan = jillclimb_heap::ForInScan::open(&heap, id).unwrap().unwrap();
        let mut queue = scan
            .stage(&host, &mut budget, &mut heap)
            .unwrap()
            .queue()
            .unwrap();
        for name in names {
            queue.append(PropertyKey::String(name)).unwrap();
        }
        let mut batch = queue.finish().unwrap();
        // A rejected pop must preserve the sealed queue.
        host.short_read.store(1, Relaxed);
        assert_eq!(finish(batch.pop()), Err(Fault::Capacity));
        assert_eq!(finish(batch.pop()), Ok(Some(names[0])));
        batch.commit(Some((object, names[0]))).unwrap();
        let mut scan = jillclimb_heap::ForInScan::open(&heap, id).unwrap().unwrap();
        let next = heap.for_in(id).unwrap().pending.unwrap().0 as usize;
        let swap = Some((next, next + 1));
        *host.swap.lock().unwrap() = swap;
        heap.claim_parked_token(object).unwrap();
        assert_eq!(
            finish(scan.pop(&host, &mut budget, &heap)),
            Err(Fault::InvalidState)
        );
        *host.swap.lock().unwrap() = swap;
        heap.claim_parked_token(object).unwrap();
        for name in &names[1..] {
            assert_eq!(finish(scan.pop(&host, &mut budget, &heap)), Ok(Some(*name)));
        }

        // The iterator read succeeds, then lending its pending key cancels the payer.
        let mut scan = jillclimb_heap::ForInScan::open(&heap, id).unwrap().unwrap();
        host.cancel_on_read.store(2, Relaxed);
        assert_eq!(
            finish(scan.pop(&host, &mut budget, &heap)),
            Err(Fault::Cancelled)
        );
        host.cancelled.store(false, Relaxed);

        // Spare storage still belongs to the stopped meter.
        let mut other = Budget::new(&policy);
        assert_eq!(
            heap.batch().start_for_in(&host, &mut other, Some(object)),
            Err(Fault::InvalidState)
        );
        assert_eq!(other.used(Resource::Fuel), 0);
        let batch = scan.stage(&host, &mut budget, &mut heap).unwrap();
        assert_eq!(batch.commit(None), Err(Fault::Cancelled));
        assert_eq!(heap.for_in(id), Ok(scan.saved()));
    }
}

/// A substituted list row cannot claim a sibling token or redirect its arguments.
#[test]
fn argument_rows_stay_with_their_slots() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
        let head = heap.extend_list(&host, &mut budget, None).unwrap();
        let first = heap
            .extend_list(&host, &mut budget, Some((head, Value::Null)))
            .unwrap();
        let other = heap
            .extend_list(&host, &mut budget, Some((head, Value::Undefined)))
            .unwrap();
        let swap = Some((first.index() as usize, other.index() as usize));
        let id = ObjectId::new(first.index());
        *host.swap.lock().unwrap() = swap;
        let claim = heap.claim_parked_token(id);
        let read = heap.first_argument(&host, &mut budget, first);
        assert_eq!(
            (claim, read),
            (Err(Fault::InvalidState), Err(Fault::InvalidState))
        );
        *host.swap.lock().unwrap() = swap;
        assert_eq!(heap.claim_parked_token(id), Ok(true));
        assert_eq!(
            heap.first_argument(&host, &mut budget, first),
            Ok(Value::Null)
        );
        assert_eq!(
            heap.claim_parked_token(ObjectId::new(other.index())),
            Ok(true)
        );
    }
}

/// Detached call arguments must return to their heap even if both prefixes have the same length.
#[test]
fn argument_handles_stay_with_their_heap() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut allocate = |value| {
            let mut heap = Heap::new();
            finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
            let empty = heap.extend_list(&host, &mut budget, None).unwrap();
            let list = heap
                .extend_list(&host, &mut budget, Some((empty, value)))
                .unwrap();
            (heap, list)
        };
        let (a, left) = allocate(Value::Null);
        let (mut b, right) = allocate(Value::Undefined);
        assert_eq!(left.index(), right.index());
        let clone = finish(a.duplicate(&host, &mut budget)).unwrap();
        assert_eq!(clone.argument_count(left), Err(Fault::InvalidState));
        let local = clone.argument_list(left.token()).unwrap();
        assert_eq!(
            clone.first_argument(&host, &mut budget, local),
            Ok(Value::Null)
        );
        {
            let mut batch = b.batch();
            assert!(matches!(
                batch.extend_list(&host, &mut budget, None),
                Err(Fault::InvalidState)
            ));
            assert!(matches!(
                batch.argument_list(right.token()),
                Err(Fault::InvalidState)
            ));
        }
        assert_eq!(
            b.first_argument(&host, &mut budget, left),
            Err(Fault::InvalidState)
        );
        let mut dst = [Value::Null];
        assert_eq!(
            b.copy_arguments(&host, &mut budget, left, &mut dst),
            Err(Fault::InvalidState)
        );
        assert_eq!(dst, [Value::Null]);
        assert!(matches!(
            b.extend_list(&host, &mut budget, Some((left, Value::Null))),
            Err(Fault::InvalidState)
        ));
        assert_eq!(b.slot_count(), Ok(2));
        assert_eq!(a.first_argument(&host, &mut budget, left), Ok(Value::Null));
        assert_eq!(
            b.first_argument(&host, &mut budget, right),
            Ok(Value::Undefined)
        );
    }
}

/// A new payer cannot publish or materialize a prefix after the heap's payer stops.
#[test]
fn argument_lists_keep_their_payer() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut peer = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
        let head = heap.extend_list(&host, &mut budget, None).unwrap();
        let list = heap
            .extend_list(&host, &mut budget, Some((head, Value::Null)))
            .unwrap();
        host.cancelled.store(true, Relaxed);
        assert_eq!(
            heap.first_argument(&host, &mut budget, list),
            Err(Fault::Cancelled)
        );
        host.cancelled.store(false, Relaxed);
        let mut dst = [Value::Undefined];
        assert_eq!(
            heap.copy_arguments(&host, &mut peer, list, &mut dst),
            Err(Fault::InvalidState)
        );
        assert_eq!(dst, [Value::Undefined]);
        assert_eq!(
            heap.first_argument(&host, &mut peer, list),
            Err(Fault::InvalidState)
        );
        for item in [None, Some((list, Value::Null))] {
            assert!(matches!(
                heap.extend_list(&host, &mut peer, item),
                Err(Fault::InvalidState)
            ));
        }
        assert_eq!(heap.slot_count(), Ok(2));
        assert_eq!(peer.used(Resource::Fuel), 0);
        assert_eq!(
            heap.first_argument(&host, &mut budget, list),
            Err(Fault::Cancelled)
        );
    }
}

/// Forking, cancellation and capacity refusal preserve every published
/// list prefix, and materialization keeps guest argument order.
#[test]
fn argument_list_prefixes() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 4, 0)).unwrap();
        let head = heap.extend_list(&host, &mut budget, None).unwrap();
        assert!(matches!(
            heap.check_value(head.token()),
            Err(Fault::InvalidState)
        ));
        assert_eq!(
            heap.argument_list(Value::Null).unwrap_err(),
            Fault::InvalidState
        );
        let first = heap
            .extend_list(&host, &mut budget, Some((head, Value::Null)))
            .unwrap();
        let n = Value::Number(42.0);
        let two = heap
            .extend_list(&host, &mut budget, Some((first, n)))
            .unwrap();
        let fork = heap
            .extend_list(&host, &mut budget, Some((head, n)))
            .unwrap();
        assert!(matches!(
            heap.extend_list(&host, &mut budget, Some((two, n))),
            Err(Fault::Capacity)
        ));
        assert_eq!(
            heap.first_argument(&host, &mut budget, head),
            Ok(Value::Undefined)
        );
        assert_eq!(heap.first_argument(&host, &mut budget, fork), Ok(n));
        let list = heap.argument_list(two.token()).unwrap();
        assert_eq!(heap.argument_count(list), Ok(2));
        assert_eq!(
            heap.first_argument(&host, &mut budget, list),
            Ok(Value::Null)
        );
        let mut output = [Value::Undefined; 2];
        assert_eq!(
            heap.copy_arguments(&host, &mut budget, list, &mut []),
            Err(Fault::InvalidState)
        );
        heap.copy_arguments(&host, &mut budget, list, &mut output)
            .unwrap();
        assert_eq!(output, [Value::Null, n]);
        host.cancelled.store(true, Relaxed);
        assert_eq!(
            heap.first_argument(&host, &mut budget, list),
            Err(Fault::Cancelled)
        );
        assert_eq!(heap.slot_count(), Ok(4));
    }
}

/// A move must refer directly to an earlier list. Each disposable record
/// needs a real callable and valid payload, and an appropriate stack kind.
#[test]
fn validate_disposable_slots() {
    let object = |kind| Record::Object {
        realm: jillclimb_value::RealmId::PRIMARY,
        kind,
        prototype: None,
        extensible: true,
    };
    let stack = |value| object(ObjectKind::DisposableStack(value));
    let root = ObjectId::new(0);
    let moved = ObjectId::new(1);
    let method = ObjectId::new(2);
    let future = ObjectId::new(4);
    let mut records = [
        stack(Stack::Original(List::new(Mode::Sync))),
        stack(Stack::Moved(root)),
        object(ObjectKind::host_function(HostCallable::Function)),
        Record::Resource {
            root,
            action: Action::Call(Method::Defer(method)),
        },
        stack(Stack::Moved(root)),
    ];
    check_image(&records, &[], true);
    for target in [moved, method, future, ObjectId::new(u32::MAX)] {
        records[4] = stack(Stack::Moved(target));
        check_image(&records, &[], false);
    }
    records[4] = stack(Stack::Moved(root));
    records[1] = stack(Stack::Moved(future));
    check_image(&records, &[], false);
    records[1] = stack(Stack::Moved(root));
    records[3] = Record::Resource {
        root: moved,
        action: Action::Call(Method::Defer(method)),
    };
    check_image(&records, &[], false);
    for action in [
        Action::Call(Method::Defer(root)),
        Action::Call(Method::Use {
            method,
            receiver: future,
        }),
        Action::Call(Method::Adopt {
            realm: jillclimb_value::RealmId::new(1),
            method,
            value: Value::Null,
        }),
        Action::Call(Method::Adopt {
            realm: jillclimb_value::RealmId::PRIMARY,
            method,
            value: Value::Object(future),
        }),
        Action::Call(Method::Adopt {
            realm: jillclimb_value::RealmId::PRIMARY,
            method,
            value: Value::String(StringId::new(1)),
        }),
        Action::Call(Method::Adopt {
            realm: jillclimb_value::RealmId::PRIMARY,
            method,
            value: Value::BigInt(jillclimb_value::BigIntSpace::fresh().unwrap().id(1)),
        }),
    ] {
        records[3] = Record::Resource { root, action };
        check_image(&records, &[], false);
    }
    for action in [
        Action::Fallback {
            method,
            receiver: moved,
        },
        Action::Empty,
    ] {
        records[3] = Record::Resource { root, action };
        records[0] = stack(Stack::Original(List::new(Mode::Sync)));
        check_image(&records, &[], false);
        records[0] = stack(Stack::Original(List::new(Mode::Async).disposed()));
        check_image(&records, &[], true);
    }
}

/// A transferred list keeps its local root, active owner, callbacks and values.
/// Matching restored slots cannot admit registrations or cursors from the source.
/// Internal links are hidden from guest references and rebuilt on restore.
#[test]
fn restore_disposable_aliases() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 8, 0)).unwrap();
    let root = heap
        .create_object(
            &host,
            &mut budget,
            ObjectKind::DisposableStack(Stack::Original(List::new(Mode::Async))),
            None,
        )
        .unwrap();
    let method = heap
        .create_object(
            &host,
            &mut budget,
            ObjectKind::host_function(HostCallable::Function),
            None,
        )
        .unwrap();
    let mut owners = vec![root];
    let actions = [
        Action::Fallback {
            method,
            receiver: root,
        },
        Action::Call(Method::Adopt {
            realm: jillclimb_value::RealmId::PRIMARY,
            method,
            value: Value::Object(root),
        }),
        Action::Empty,
    ];
    let Resources::Async(original) = heap.disposable_stack(root).unwrap().unwrap().resources()
    else {
        panic!("expected async list");
    };
    for registration in [
        Registration::Fallback {
            root: original,
            method,
            receiver: root,
        },
        Registration::Async(
            original,
            jillclimb_heap::Capture::Adopt {
                method,
                value: Value::Object(root),
            },
        ),
        Registration::Empty(original),
    ] {
        finish(heap.add_resource(&host, &mut budget, registration)).unwrap();
        let owner = *owners.last().unwrap();
        let id = heap
            .batch()
            .commit_stack_move(&host, &mut budget, owner, None)
            .unwrap();
        owners.push(id);
    }
    let (mut image, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut image, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    for &id in &owners {
        let stack = restored.disposable_stack(id).unwrap().unwrap();
        let live = heap.disposable_stack(id).unwrap().unwrap();
        assert_ne!(live, stack);
        assert_eq!(live.root(), stack.root());
        assert_eq!(live.mode(), stack.mode());
        assert_eq!(live.owner(), stack.owner());
        assert_eq!(stack.root(), root);
        assert_eq!(stack.owner(), owners.last().copied());
    }
    let owner = *owners.last().unwrap();
    let mut restored = restored;
    let fuel = resumed.used(Resource::Fuel);
    let bytes = resumed.used(Resource::MemoryBytes);
    assert_eq!(
        finish(restored.add_resource(&host, &mut resumed, Registration::Empty(original))),
        Err(Fault::InvalidState)
    );
    assert_eq!(resumed.used(Resource::Fuel), fuel);
    assert_eq!(resumed.used(Resource::MemoryBytes), bytes);
    let mut account = Budget::new(&policy);
    let mut duplicate = finish(heap.duplicate(&host, &mut account)).unwrap();
    assert_eq!(
        finish(duplicate.add_resource(&host, &mut account, Registration::Empty(original))),
        Err(Fault::InvalidState)
    );
    let mut prior = None;
    for (heap, budget) in [
        (&mut heap, &mut budget),
        (&mut restored, &mut resumed),
        (&mut duplicate, &mut account),
    ] {
        assert_eq!(
            heap.batch().commit_async_disposal(&host, budget, root),
            Err(Fault::InvalidState)
        );
        let mut next = heap
            .batch()
            .commit_async_disposal(&host, budget, owner)
            .unwrap();
        if let Some(foreign) = prior.replace(next.unwrap()) {
            assert_eq!(foreign.index(), next.unwrap().index());
            let fuel = budget.used(Resource::Fuel);
            assert_eq!(foreign.enter(&host, budget, heap), Err(Fault::InvalidState));
            assert_eq!(budget.used(Resource::Fuel), fuel);
        }
        for action in actions.iter().rev() {
            let key = next.unwrap();
            assert_eq!(
                heap.kind(ObjectId::new(key.index())),
                Err(Fault::InvalidState)
            );
            let fuel = budget.used(Resource::Fuel);
            let (capture, previous) = key.enter(&host, budget, heap).unwrap();
            assert_eq!(budget.used(Resource::Fuel), fuel + 1);
            assert_eq!(capture, *action);
            next = previous;
        }
        assert_eq!(next, None);
    }
}

/// Cancellation while validating an adopter's realm cannot enter it or
/// let a replacement payer continue a disposed list.
#[test]
fn adoption_checks_the_last_realm_borrow() {
    let host = Provider::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut heap = finish(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
    let primary = heap.realm();
    let (slots, units) = jillclimb_bootstrap::additional_capacity().unwrap();
    finish(heap.reserve(&host, &mut budget, slots, units)).unwrap();
    let batch =
        jillclimb_bootstrap::populate(&host, &mut budget, heap.batch(), NonZeroU32::MIN).unwrap();
    batch.commit();
    let realm = heap.realm();
    assert_ne!(primary, realm);
    finish(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
    let kind = ObjectKind::DisposableStack(Stack::Original(List::new(Mode::Sync)));
    let id = heap.create_object(&host, &mut budget, kind, None).unwrap();
    let method = heap.intrinsic(Intrinsic::DisposableStack).unwrap();
    let capture = jillclimb_heap::Capture::Adopt {
        method,
        value: Value::Object(id),
    };
    let registration = heap
        .disposable_stack(id)
        .unwrap()
        .unwrap()
        .resources()
        .register(capture);
    finish(heap.add_resource(&host, &mut budget, registration)).unwrap();
    heap.enter_realm(primary).unwrap();
    let next = heap.dispose_stack(&host, &mut budget, id).unwrap().unwrap();
    let fuel = budget.used(Resource::Fuel);
    host.cancel_on_read.store(2, Relaxed);
    assert_eq!(
        next.enter(&host, &mut budget, &mut heap),
        Err(Fault::Cancelled)
    );
    assert_eq!(budget.used(Resource::Fuel), fuel + 1);
    host.cancelled.store(false, Relaxed);
    let mut peer = Budget::new(&policy);
    assert_eq!(
        next.enter(&host, &mut peer, &mut heap),
        Err(Fault::InvalidState)
    );
    assert_eq!(peer.used(Resource::Fuel), 0);
    assert_eq!(
        next.enter(&host, &mut budget, &mut heap),
        Err(Fault::Cancelled)
    );
    assert_eq!(heap.realm(), primary);
}

/// Raw heap edits must not make another list's resource visible through a
/// cursor, nor let a stale registration append to a list of another brand.
#[test]
fn resource_storage_remains_checked() {
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
    let initial = ObjectKind::DisposableStack(Stack::Original(List::new(Mode::Async)));
    let first = heap
        .create_object(&host, &mut budget, initial, None)
        .unwrap();
    let second = heap
        .create_object(&host, &mut budget, initial, None)
        .unwrap();
    let Resources::Async(original) = heap.disposable_stack(first).unwrap().unwrap().resources()
    else {
        panic!("expected async list");
    };
    let empty = Registration::Empty(original);
    finish(heap.add_resource(&host, &mut budget, empty)).unwrap();
    let with_entry = heap.kind(first).unwrap();
    assert_eq!(
        heap.replace_kind(&host, &mut budget, second, with_entry),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.batch()
            .commit_async_disposal(&host, &mut budget, second),
        Ok(None)
    );
    let sync = ObjectKind::DisposableStack(Stack::Original(List::new(Mode::Sync)));
    assert_eq!(
        heap.replace_kind(&host, &mut budget, first, sync),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.create_object(
            &host,
            &mut budget,
            ObjectKind::DisposableStack(Stack::Moved(first)),
            None
        ),
        Err(Fault::InvalidState)
    );
    let cursor = heap
        .batch()
        .commit_async_disposal(&host, &mut budget, first)
        .unwrap();
    assert_eq!(
        cursor
            .unwrap()
            .enter(&host, &mut budget, &mut heap)
            .unwrap()
            .0,
        Action::Empty
    );
    assert!(matches!(
        heap.batch()
            .commit_async_disposal(&host, &mut budget, first),
        Err(Fault::InvalidState)
    ));
    assert_eq!(
        heap.replace_kind(&host, &mut budget, first, initial),
        Err(Fault::InvalidState)
    );
    finish(heap.add_resource(&host, &mut budget, empty)).unwrap();
    assert_eq!(heap.slot_count().unwrap(), 3);

    // Even though raw slot edits cannot change the list, a cursor used
    // with another arena must still check the stored owner and mode.
    let mut budget = Budget::new(&Policy::default());
    let mut other = Heap::new();
    finish(other.reserve(&host, &mut budget, 3, 0)).unwrap();
    assert_eq!(
        other.create_object(&host, &mut budget, sync, None),
        Ok(first)
    );
    assert_eq!(
        other.create_object(&host, &mut budget, initial, None),
        Ok(second)
    );
    assert_eq!(
        finish(other.add_resource(&host, &mut budget, empty)),
        Err(Fault::InvalidState)
    );
    let Resources::Async(root) = other.disposable_stack(second).unwrap().unwrap().resources()
    else {
        panic!("expected async list");
    };
    finish(other.add_resource(&host, &mut budget, Registration::Empty(root))).unwrap();
    assert_eq!(
        cursor.unwrap().enter(&host, &mut budget, &mut other),
        Err(Fault::InvalidState)
    );
}

/// A forged alias without a live transfer would become the owner only
/// after snapshot admission rebuilt the stack from insertion order.
#[test]
fn alias_requires_transfer() {
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
    let kind = ObjectKind::DisposableStack(Stack::Original(List::new(Mode::Sync)));
    let root = heap.create_object(&host, &mut budget, kind, None).unwrap();
    let other = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let alias = ObjectKind::DisposableStack(Stack::Moved(root));
    assert_eq!(
        heap.replace_kind(&host, &mut budget, other, alias),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.batch().commit_kind(&host, &mut budget, other, alias),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.prepare_generator_close(&host, &mut budget, other)
            .map(|_| ()),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.edit_async_generator(
            &host,
            &mut budget,
            other,
            jillclimb_heap::AsyncGenerator::SuspendedStart
        )
        .map(|_| ()),
        Err(Fault::InvalidState)
    );
    assert_eq!(heap.kind(other), Ok(ObjectKind::Ordinary));
    assert_eq!(
        heap.disposable_stack(root).unwrap().unwrap().owner(),
        Some(root)
    );
}

/// Reserved aliases and cleanup cursors cannot change owners on a fresh account.
#[test]
fn disposal_requires_the_live_payer() {
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::default());
    let mut other = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 4, 0)).unwrap();
    let sync = ObjectKind::DisposableStack(Stack::Original(List::new(Mode::Sync)));
    let root = heap.create_object(&host, &mut budget, sync, None).unwrap();
    let kind = ObjectKind::DisposableStack(Stack::Original(List::new(Mode::Async)));
    let asynchronous = heap.create_object(&host, &mut budget, kind, None).unwrap();
    let Resources::Async(list) = heap
        .disposable_stack(asynchronous)
        .unwrap()
        .unwrap()
        .resources()
    else {
        panic!("expected async list");
    };
    assert_eq!(
        finish(heap.add_resource(&host, &mut other, Registration::Empty(list))),
        Err(Fault::InvalidState)
    );
    finish(heap.add_resource(&host, &mut budget, Registration::Empty(list))).unwrap();
    let before = heap.slot_count().unwrap();
    assert_eq!(
        heap.batch()
            .commit_stack_move(&host, &mut other, root, None),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.batch()
            .commit_async_disposal(&host, &mut other, asynchronous),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.dispose_stack(&host, &mut other, root),
        Err(Fault::InvalidState)
    );
    assert_eq!(other.used(Resource::Fuel), 0);
    assert_eq!(heap.slot_count().unwrap(), before);
    assert_eq!(heap.dispose_stack(&host, &mut budget, root), Ok(None));
    let cursor = heap
        .batch()
        .commit_async_disposal(&host, &mut budget, asynchronous)
        .unwrap()
        .unwrap();
    assert_eq!(
        cursor.enter(&host, &mut budget, &mut heap).unwrap().0,
        Action::Empty
    );
}

/// A reserved slot is paid storage even before it holds the first cleanup list.
#[test]
fn constructors_keep_the_heap_payer() {
    let host = Provider::default();
    let mut owner = Budget::new(&Policy::default());
    let mut peer = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut owner, 3, 0)).unwrap();
    for mode in [Mode::Sync, Mode::Async] {
        let kind = ObjectKind::DisposableStack(Stack::Original(List::new(mode)));
        let before = heap.slot_count().unwrap();
        assert_eq!(
            heap.create_object(&host, &mut peer, kind, None),
            Err(Fault::InvalidState)
        );
        assert_eq!(peer.used(Resource::Fuel), 0);
        assert_eq!(heap.slot_count().unwrap(), before);
        let id = heap.create_object(&host, &mut owner, kind, None).unwrap();
        assert_eq!(
            heap.disposable_stack(id).unwrap().unwrap().owner(),
            Some(id)
        );
    }

    // Direct boxing bypasses generic kind validation but shares insertion.
    assert_eq!(
        heap.create_wrapper(
            &host,
            &mut peer,
            jillclimb_heap::WrapperData::Boolean(true),
            None
        ),
        Err(Fault::InvalidState)
    );
    // Cancellation stays with the funding account after the host clears its flag.
    host.cancelled.store(true, Relaxed);
    assert_eq!(owner.check(&host), Err(Fault::Cancelled));
    host.cancelled.store(false, Relaxed);
    let before = heap.slot_count().unwrap();
    assert_eq!(
        heap.create_object(&host, &mut peer, ObjectKind::Ordinary, None),
        Err(Fault::InvalidState)
    );
    assert_eq!(peer.used(Resource::Fuel), 0);
    assert_eq!(heap.slot_count().unwrap(), before);
}

/// Staged list identities can be reused after rollback. Neither
/// registration nor a cleanup cursor may escape an enclosing batch.
#[test]
fn unpublished_stack_cannot_provide_handles() {
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
    let kind = ObjectKind::DisposableStack(Stack::Original(List::new(Mode::Async)));
    let uncommitted;
    {
        let mut batch = heap.batch();
        uncommitted = batch.create_object(&host, &mut budget, kind, None).unwrap();
        assert_eq!(
            batch.disposable_stack(uncommitted),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            batch
                .batch()
                .commit_async_disposal(&host, &mut budget, uncommitted),
            Err(Fault::InvalidState)
        );
    }
    let committed = heap.create_object(&host, &mut budget, kind, None).unwrap();
    assert_eq!(uncommitted, committed);
    assert_eq!(
        heap.batch()
            .commit_async_disposal(&host, &mut budget, committed),
        Ok(None)
    );
}

/// Failed, dropped and cancelled growth requests leave the list intact.
/// A retry after a recoverable failure appends exactly one record.
#[test]
fn failed_resource_registration() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
        let initial = ObjectKind::DisposableStack(Stack::Original(List::new(Mode::Async)));
        let root = heap
            .create_object(&host, &mut budget, initial, None)
            .unwrap();
        let Resources::Async(original) = heap.disposable_stack(root).unwrap().unwrap().resources()
        else {
            panic!("expected async list");
        };
        let empty = Registration::Empty(original);
        let memory = budget.used(Resource::MemoryBytes);
        for request in [
            Request::Refuse,
            Request::Short,
            Request::Long,
            Request::Delay,
        ] {
            *host.slots.lock().unwrap() = request;
            {
                let mut task = pin!(heap.add_resource(&host, &mut budget, empty));
                let result = task.as_mut().poll(&mut Context::from_waker(Waker::noop()));
                match request {
                    Request::Refuse => assert!(matches!(result, Poll::Ready(Err(Fault::Host(_))))),
                    Request::Short | Request::Long => {
                        assert_eq!(result, Poll::Ready(Err(Fault::Capacity)))
                    }
                    Request::Delay => assert!(result.is_pending()),
                    Request::Ready => unreachable!(),
                }
            }
            assert_eq!(heap.kind(root).unwrap(), initial);
            assert_eq!(heap.slot_count().unwrap(), 1);
            assert_eq!(budget.used(Resource::MemoryBytes), memory);
            assert_eq!(host.live.load(Relaxed), 1);
        }
        *host.slots.lock().unwrap() = Request::Ready;
        finish(heap.add_resource(&host, &mut budget, empty)).unwrap();
        let retained = heap.disposable_stack(root).unwrap();
        let memory = budget.used(Resource::MemoryBytes);
        *host.slots.lock().unwrap() = Request::Delay;
        {
            let mut task = pin!(heap.add_resource(&host, &mut budget, empty));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(task.as_mut().poll(&mut cx).is_pending());
            host.cancelled.store(true, Relaxed);
            assert_eq!(task.poll(&mut cx), Poll::Ready(Err(Fault::Cancelled)));
        }
        assert_eq!(heap.disposable_stack(root).unwrap(), retained);
        assert_eq!(heap.slot_count().unwrap(), 2);
        assert_eq!(budget.used(Resource::MemoryBytes), memory);
        assert_eq!(host.live.load(Relaxed), 1);
    }
}

/// The raw JSON brand must retain the same immutable, validated spelling
/// trusted by the stringifier even when all quotas are disabled.
#[test]
fn validate_raw_json() {
    let image = |text: &str, extensible, writable, enumerable, configurable, valid| {
        let units: Vec<_> = "rawJSON"
            .encode_utf16()
            .chain(text.encode_utf16())
            .collect();
        let records = [
            Record::String { end: 7 },
            Record::String {
                end: units.len().try_into().unwrap(),
            },
            Record::Object {
                realm: jillclimb_value::RealmId::PRIMARY,
                kind: ObjectKind::RawJson,
                prototype: None,
                extensible,
            },
            Record::Property {
                owner: ObjectId::new(2),
                key: PropertyKey::String(StringId::new(0)),
                descriptor: Some(Descriptor {
                    configurable,
                    enumerable,
                    kind: Kind::Data {
                        writable,
                        value: Value::String(StringId::new(1)),
                    },
                }),
            },
        ];
        check_image(&records, &units, valid);
    };
    for text in ["12e999", "null", "true", "false", r#""\ud800""#] {
        image(text, false, false, true, false, true);
    }
    for text in [" {}", "[]", "01", "true ", "900,1", "NaN", "\tfalse", ""] {
        image(text, false, false, true, false, false);
    }
    image("true", true, false, true, false, false);
    image("true", false, true, true, false, false);
    image("true", false, false, false, false, false);
    image("true", false, false, true, true, false);
}

/// Iterator cursors must reference a real segmenter and land on a boundary
/// in its original UTF-16 input, including at the end of iteration.
#[test]
fn validate_segment_iterator() {
    let object = |kind| Record::Object {
        realm: jillclimb_value::RealmId::PRIMARY,
        kind,
        prototype: None,
        extensible: true,
    };
    let grapheme = "graphemeena\u{301}x";
    let image = |text: &str, locale, granularity, segmenter, index, valid| {
        let units: Vec<_> = text.encode_utf16().collect();
        let records = [
            Record::String { end: 8 },
            Record::String { end: 10 },
            Record::String { end: 13 },
            object(ObjectKind::Segmenter {
                locale: StringId::new(locale),
                granularity: StringId::new(granularity),
            }),
            object(ObjectKind::Segments {
                segmenter: ObjectId::new(segmenter),
                input: StringId::new(2),
            }),
            object(ObjectKind::SegmentIterator {
                segments: ObjectId::new(4),
                index,
            }),
        ];
        check_image(&records, &units, valid);
    };
    for i in 0..=4 {
        image(grapheme, 1, 0, 3, i, matches!(i, 0 | 2 | 3));
    }
    image(grapheme, 1, 0, 3, usize::MAX, false);
    image(grapheme, 1, 0, 4, 0, false);
    image(grapheme, 0, 0, 3, 0, false);
    image(grapheme, 1, 1, 3, 0, false);

    // The same index belongs to the Greek profile only. A snapshot
    // cannot request a language alias or an unsupported profile.
    image("sentenceelΑ;α", 1, 0, 3, 2, true);
    image("sentenceenΑ;α", 1, 0, 3, 2, false);
    image("sentenceELΑ;α", 1, 0, 3, 0, false);
    image("sentencezzΑ;α", 1, 0, 3, 0, false);

    // Interleaved profiles on the same input must not share boundaries.
    let sentence = |locale| {
        object(ObjectKind::Segmenter {
            locale: StringId::new(locale),
            granularity: StringId::new(0),
        })
    };
    let parts = |segmenter| {
        object(ObjectKind::Segments {
            segmenter: ObjectId::new(segmenter),
            input: StringId::new(3),
        })
    };
    let cursor = |segments, index| {
        object(ObjectKind::SegmentIterator {
            segments: ObjectId::new(segments),
            index,
        })
    };
    let units: Vec<_> = "sentenceelenΑ;α".encode_utf16().collect();
    for (english, valid) in [(3, true), (2, false)] {
        check_image(
            &[
                Record::String { end: 8 },
                Record::String { end: 10 },
                Record::String { end: 12 },
                Record::String { end: 15 },
                sentence(1),
                sentence(2),
                parts(4),
                parts(5),
                cursor(6, 3),
                cursor(7, english),
                cursor(6, 2),
            ],
            &units,
            valid,
        );
    }
}

/// Spare capacity for new bindings still belongs to the reserving account.
#[test]
fn binding_slots_keep_the_payer() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut owner = Budget::new(&policy);
    let mut peer = Budget::new(&policy);
    let mut heap = Heap::new();
    let slots = 2 * Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 6;
    finish(heap.reserve(&host, &mut owner, slots, 2)).unwrap();
    assert_eq!(
        heap.initialize_roots(&host, &mut peer),
        Err(Fault::InvalidState)
    );
    heap.initialize_roots(&host, &mut owner).unwrap();
    let global = heap
        .create_object(&host, &mut owner, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::Global, global).unwrap();
    let text = heap.intern(&host, &mut owner, &[97, 98]).unwrap();
    let count = heap.slot_count().unwrap();
    let scope = NonZeroU32::MIN;
    let mut batch = heap.batch();
    assert_eq!(
        batch.append_roots(&host, &mut peer, scope),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        batch.create_export(&host, &mut peer, 1, None),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        batch.create_symbol(&host, &mut peer, Some(text)),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        batch.registered_symbol(&host, &mut peer, text),
        Err(Fault::InvalidState)
    );
    assert_eq!(peer.used(Resource::Fuel), 0);
    assert_eq!(batch.slot_count(), Ok(count));
    assert_eq!(
        batch.find_registered_symbol(&host, &mut owner, text),
        Ok(None)
    );
    let symbol = batch.registered_symbol(&host, &mut owner, text).unwrap();
    batch.create_export(&host, &mut owner, 1, None).unwrap();
    batch.append_roots(&host, &mut owner, scope).unwrap();
    batch.commit();
    assert_eq!(heap.symbol_key(symbol), Ok(Some(text)));
    owner.invalidate();
    assert_eq!(
        heap.create_symbol(&host, &mut peer, None),
        Err(Fault::InvalidState)
    );
    assert_eq!(peer.used(Resource::Fuel), 0);
}

/// Losing a registration from the searched suffix never permits a duplicate.
/// Its predecessor and tail checks survive rollback and restore.
#[test]
fn registered_symbol_positions() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 12, 6)).unwrap();
    let prefix = heap.intern(&host, &mut budget, &[65, 65]).unwrap();
    let object = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let a = heap.intern(&host, &mut budget, &[65, 66]).unwrap();
    let first = heap.registered_symbol(&host, &mut budget, a).unwrap();
    let b = heap.intern(&host, &mut budget, &[65, 67]).unwrap();
    let last = heap.registered_symbol(&host, &mut budget, b).unwrap();
    heap.batch()
        .registered_symbol(&host, &mut budget, prefix)
        .unwrap();
    let (mut packet, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut packet, &checkpoint, &policy, 1).unwrap();
    let mut copy = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.reconcile(&resumed).unwrap();
    input.finish().unwrap();
    for (heap, budget) in [(&mut heap, &mut budget), (&mut copy, &mut resumed)] {
        let count = heap.slot_count().unwrap();
        for (key, id) in [(a, first), (b, last)] {
            let swap = Some((prefix.index() as usize, id.index() as usize));
            *host.swap.lock().unwrap() = swap;
            heap.replace_kind(&host, budget, object, ObjectKind::Ordinary)
                .unwrap();
            assert_eq!(
                heap.registered_symbol(&host, budget, key),
                Err(Fault::InvalidState)
            );
            assert_eq!(heap.slot_count().unwrap(), count);
            *host.swap.lock().unwrap() = swap;
            heap.replace_kind(&host, budget, object, ObjectKind::Ordinary)
                .unwrap();
            assert_eq!(heap.registered_symbol(&host, budget, key), Ok(id));
        }
        assert_eq!(heap.find_registered_symbol(&host, budget, prefix), Ok(None));
    }
}

/// A moved symbol cannot redirect registry lookup or gain weak eligibility.
#[test]
fn symbol_positions() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 5, 1)).unwrap();
    let name = heap.intern(&host, &mut budget, &[65]).unwrap();
    let registered = heap.registered_symbol(&host, &mut budget, name).unwrap();
    let unique = heap.create_symbol(&host, &mut budget, Some(name)).unwrap();
    let object = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let swap = Some((unique.index() as usize, registered.index() as usize));
    *host.swap.lock().unwrap() = swap;
    heap.replace_kind(&host, &mut budget, object, ObjectKind::Ordinary)
        .unwrap();
    let symbol = Value::Symbol(registered);
    assert!(matches!(heap.weak_target(symbol), Err(Fault::InvalidState)));
    assert_eq!(heap.symbol_key(unique), Err(Fault::InvalidState));
    assert_eq!(
        heap.registered_symbol(&host, &mut budget, name),
        Err(Fault::InvalidState)
    );
    let mut data = Packet::default();
    let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
    assert!(matches!(
        heap.write_snapshot(&mut out),
        Err(SnapshotError::Fault(Fault::InvalidState))
    ));
    *host.swap.lock().unwrap() = swap;
    heap.replace_kind(&host, &mut budget, object, ObjectKind::Ordinary)
        .unwrap();
    assert!(matches!(heap.weak_target(symbol), Ok(None)));
    assert_eq!(
        heap.registered_symbol(&host, &mut budget, name),
        Ok(registered)
    );
}

/// Eligibility belongs to the receiving heap, even if a suspended constructor
/// or a copied slot brings the same symbol or object number from another heap.
#[test]
fn weak_object_publication_uses_the_live_heap() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut source_budget = Budget::new(&policy);
    let mut source = Heap::new();
    finish(source.reserve(&host, &mut source_budget, 3, 1)).unwrap();
    let key = source.intern(&host, &mut source_budget, &[65]).unwrap();
    let symbol = source
        .create_symbol(&host, &mut source_budget, Some(key))
        .unwrap();
    let target = source.weak_target(Value::Symbol(symbol)).unwrap().unwrap();
    let kind = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call));
    let cleanup = source
        .create_object(&host, &mut source_budget, kind, None)
        .unwrap();

    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 4, 1)).unwrap();
    let key = heap.intern(&host, &mut budget, &[65]).unwrap();
    assert_eq!(heap.registered_symbol(&host, &mut budget, key), Ok(symbol));
    let object = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    assert_eq!(object, cleanup);
    let count = heap.slot_count().unwrap();
    for stale in [
        ObjectKind::WeakRef(target),
        ObjectKind::FinalizationRegistry { cleanup },
    ] {
        assert_eq!(
            heap.create_object(&host, &mut budget, stale, None),
            Err(Fault::InvalidState)
        );
        assert_eq!(heap.slot_count().unwrap(), count);
        assert_eq!(
            heap.replace_kind(&host, &mut budget, object, stale),
            Err(Fault::InvalidState)
        );
    }
    let valid = heap.weak_target(Value::Object(object)).unwrap().unwrap();
    let kind = ObjectKind::WeakRef(valid);
    let id = heap.create_object(&host, &mut budget, kind, None).unwrap();
    assert_eq!(
        heap.batch()
            .commit_kind(&host, &mut budget, id, ObjectKind::Ordinary),
        Err(Fault::InvalidState)
    );

    let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) = Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    assert_eq!(restored.kind(id).unwrap(), kind);
}

/// Copying a registry's slots must neither transfer membership to another
/// receiver nor hide a registration until snapshot admission rebuilds links.
#[test]
fn registry_links_belong_to_the_receiver() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 4, 0)).unwrap();
    let kind = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call));
    let cleanup = heap.create_object(&host, &mut budget, kind, None).unwrap();
    let empty = ObjectKind::FinalizationRegistry { cleanup };
    let owner = heap.create_object(&host, &mut budget, empty, None).unwrap();
    let token = Value::Object(cleanup);
    let registry = heap.registry(&mut budget, owner).unwrap().unwrap();
    assert_eq!(
        finish(registry.register(&host, token, Value::Null, token)),
        Ok(Some(()))
    );
    let copy = heap.kind(owner).unwrap();
    let other = heap.create_object(&host, &mut budget, copy, None).unwrap();
    assert_eq!(
        heap.replace_kind(&host, &mut budget, owner, empty),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.batch()
            .commit_kind(&host, &mut budget, owner, ObjectKind::Ordinary),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.prepare_generator_close(&host, &mut budget, owner)
            .map(|_| ()),
        Err(Fault::InvalidState)
    );
    let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) = Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
    let mut restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    for (heap, budget) in [(&mut heap, &mut budget), (&mut restored, &mut resumed)] {
        for (id, expected) in [(other, false), (owner, true), (owner, false)] {
            let registry = heap.registry(budget, id).unwrap().unwrap();
            assert_eq!(registry.unregister(&host, token), Ok(Some(expected)));
        }
    }
}

/// Substituting a cell for the same token from a different registry must
/// leave both registrations intact once the host restores the right order.
#[test]
fn unregister_checks_the_cell_it_removes() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 5, 0)).unwrap();
    let kind = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call));
    let cleanup = heap.create_object(&host, &mut budget, kind, None).unwrap();
    let empty = ObjectKind::FinalizationRegistry { cleanup };
    let owner = heap.create_object(&host, &mut budget, empty, None).unwrap();
    let other = heap.create_object(&host, &mut budget, empty, None).unwrap();
    let token = Value::Object(cleanup);
    let first = heap.slot_count().unwrap() as usize;
    for id in [owner, other] {
        let registry = heap.registry(&mut budget, id).unwrap().unwrap();
        assert_eq!(
            finish(registry.register(&host, token, Value::Null, token)),
            Ok(Some(()))
        );
    }
    // A second payer cannot take a live cutoff or publish a new head.
    let mut fresh = Budget::new(&policy);
    assert!(matches!(
        heap.registry(&mut fresh, owner),
        Err(Fault::InvalidState)
    ));
    assert_eq!(fresh.used(Resource::Fuel), 0);
    for wrong in [first + 1, other.index() as usize] {
        let swap = Some((first, wrong));
        *host.swap.lock().unwrap() = swap;
        let registry = heap.registry(&mut budget, owner).unwrap().unwrap();
        assert_eq!(registry.unregister(&host, token), Err(Fault::InvalidState));
        *host.swap.lock().unwrap() = swap;
        assert_eq!(
            heap.replace_kind(&host, &mut budget, cleanup, kind),
            Err(Fault::InvalidState)
        );
    }
    for id in [owner, other] {
        let registry = heap.registry(&mut budget, id).unwrap().unwrap();
        assert_eq!(registry.unregister(&host, token), Ok(Some(true)));
    }
}

/// A duplicate has identical tokens and slot numbers, but removing its
/// registration must never consume the original one.
#[test]
fn unregister_checks_the_issuing_heap() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
    let kind = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call));
    let cleanup = heap.create_object(&host, &mut budget, kind, None).unwrap();
    let empty = ObjectKind::FinalizationRegistry { cleanup };
    let owner = heap.create_object(&host, &mut budget, empty, None).unwrap();
    let token = Value::Object(cleanup);
    let index = heap.slot_count().unwrap() as usize;
    let registry = heap.registry(&mut budget, owner).unwrap().unwrap();
    assert_eq!(
        finish(registry.register(&host, token, Value::Null, token)),
        Ok(Some(()))
    );
    let mut payer = Budget::new(&policy);
    let mut copy = finish(heap.duplicate(&host, &mut payer)).unwrap();
    // A rejected write borrows the host's mutable view without changing
    // the cleanup function. Swap only the cell in and out of that view.
    let exchange = |heap: &mut Heap<Provider>, budget: &mut Budget| {
        assert_eq!(
            heap.replace_kind(&host, budget, cleanup, kind),
            Err(Fault::InvalidState)
        );
    };
    *host.exchange.lock().unwrap() = Some((index, HeapSlot::default()));
    exchange(&mut heap, &mut budget);
    let registry = copy.registry(&mut payer, owner).unwrap().unwrap();
    let removed = registry.unregister(&host, token);
    exchange(&mut copy, &mut payer);
    exchange(&mut heap, &mut budget);
    *host.exchange.lock().unwrap() = None;
    for (heap, budget) in [(&mut heap, &mut budget), (&mut copy, &mut payer)] {
        let registry = heap.registry(budget, owner).unwrap().unwrap();
        assert_eq!(registry.unregister(&host, token), Ok(Some(true)));
    }
    assert_eq!(removed, Err(Fault::InvalidState));
}

/// Both registration chains must publish against the head they will
/// extend. Replaying an empty owner hides a successful append until restore.
#[test]
fn registration_requires_its_predecessor() {
    for disposable in [false, true] {
        let host = Provider::default();
        let mut budget = Budget::new(&Policy::default());
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 5, 0)).unwrap();
        let callable = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call));
        let cleanup = heap
            .create_object(&host, &mut budget, callable, None)
            .unwrap();
        let kind = if disposable {
            ObjectKind::DisposableStack(Stack::Original(List::new(Mode::Sync)))
        } else {
            ObjectKind::FinalizationRegistry { cleanup }
        };
        let owner = heap
            .batch()
            .create_object(&host, &mut budget, kind, None)
            .unwrap();
        let swap = Some((owner.index() as usize, 4));
        *host.swap.lock().unwrap() = swap;
        assert_eq!(
            heap.create_object(&host, &mut budget, kind, None),
            Ok(owner)
        );
        let register = |heap: &mut Heap<Provider>, budget: &mut Budget| {
            if disposable {
                let stack = heap.disposable_stack(owner).unwrap().unwrap();
                let call = stack
                    .resources()
                    .register(jillclimb_heap::Capture::Defer(cleanup));
                finish(heap.add_resource(&host, budget, call)).map(Some)
            } else {
                let token = Value::Object(cleanup);
                let registry = heap.registry(budget, owner).unwrap().unwrap();
                finish(registry.register(&host, token, Value::Null, token))
            }
        };
        assert_eq!(register(&mut heap, &mut budget), Ok(Some(())));
        let count = heap.slot_count().unwrap();
        *host.swap.lock().unwrap() = swap;
        assert_eq!(register(&mut heap, &mut budget), Err(Fault::InvalidState));
        assert_eq!(heap.slot_count().unwrap(), count);
        *host.swap.lock().unwrap() = swap;
        assert_eq!(
            heap.replace_kind(&host, &mut budget, cleanup, callable),
            Err(Fault::InvalidState)
        );
        assert_eq!(register(&mut heap, &mut budget), Ok(Some(())));
    }
}

// Matching stack and slot numbers cannot authorize another heap's cleanup.
#[test]
fn cleanup_rejects_another_heaps_registration() {
    let host = Provider::default();
    let policy = Policy::default();
    let [
        (mut heap, mut budget, root, method, marker),
        (mut peer, mut payer, other, peer_method, _),
    ] = [false, true].map(|second| {
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        let prefix = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
        finish(heap.reserve(&host, &mut budget, prefix + 5, 0)).unwrap();
        for _ in 0..prefix {
            heap.create_object(&host, &mut budget, ObjectKind::Ordinary, None)
                .unwrap();
        }
        let marker = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let methods = [FunctionMethod::Call, FunctionMethod::Apply].map(|method| {
            heap.create_object(
                &host,
                &mut budget,
                ObjectKind::Builtin(Builtin::Function(method)),
                None,
            )
            .unwrap()
        });
        let method = methods[usize::from(second)];
        let kind = ObjectKind::DisposableStack(Stack::Original(List::new(Mode::Sync)));
        let root = heap.create_object(&host, &mut budget, kind, None).unwrap();
        let resources = heap.disposable_stack(root).unwrap().unwrap().resources();
        let call = resources.register(jillclimb_heap::Capture::Defer(method));
        finish(heap.add_resource(&host, &mut budget, call)).unwrap();
        (heap, budget, root, method, marker)
    });
    assert_eq!(root, other);
    let mut funding = Budget::new(&policy);
    let mut duplicate = finish(heap.duplicate(&host, &mut funding)).unwrap();
    let cursor = heap
        .dispose_stack(&host, &mut budget, root)
        .unwrap()
        .unwrap();
    let exchange = |heap: &mut Heap<Provider>, budget: &mut Budget, slot| {
        *host.exchange.lock().unwrap() = Some((cursor.index() as usize, slot));
        heap.replace_kind(&host, budget, marker, ObjectKind::Ordinary)
            .unwrap();
        host.exchange.lock().unwrap().take().unwrap().1
    };
    for (source, meter, expected) in [
        (&mut peer, &mut payer, peer_method),
        (&mut duplicate, &mut funding, method),
    ] {
        let row = exchange(source, meter, HeapSlot::default());
        exchange(source, meter, row);
        let local = exchange(&mut heap, &mut budget, row);
        assert_eq!(
            cursor.enter(&host, &mut budget, &mut heap),
            Err(Fault::InvalidState)
        );
        let mut retry = Budget::new(&policy);
        assert!(matches!(
            finish(heap.duplicate(&host, &mut retry)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(retry.used(Resource::MemoryBytes), 0);
        exchange(&mut heap, &mut budget, local);
        assert_eq!(
            cursor.enter(&host, &mut budget, &mut heap),
            Ok((Method::Defer(method), None))
        );
        assert_eq!(
            source
                .dispose_stack(&host, meter, root)
                .unwrap()
                .unwrap()
                .enter(&host, meter, source),
            Ok((Method::Defer(expected), None))
        );
    }
}

/// A replay of the empty stack at its own address must not issue cleanup
/// while the registered stack is still live.
#[test]
fn disposal_requires_the_registered_stack() {
    for mode in [Mode::Sync, Mode::Async] {
        let host = Provider::default();
        let mut budget = Budget::new(&Policy::default());
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 5, 0)).unwrap();
        let method_kind = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call));
        let method = heap
            .create_object(&host, &mut budget, method_kind, None)
            .unwrap();
        let kind = ObjectKind::DisposableStack(Stack::Original(List::new(mode)));
        let root = heap
            .batch()
            .create_object(&host, &mut budget, kind, None)
            .unwrap();
        let swap = Some((root.index() as usize, 4));
        *host.swap.lock().unwrap() = swap;
        assert_eq!(heap.create_object(&host, &mut budget, kind, None), Ok(root));
        let resources = heap.disposable_stack(root).unwrap().unwrap().resources();
        let call = resources.register(jillclimb_heap::Capture::Defer(method));
        finish(heap.add_resource(&host, &mut budget, call)).unwrap();
        let dispose = |heap: &mut Heap<Provider>, budget: &mut Budget, id| match mode {
            Mode::Sync => heap.dispose_stack(&host, budget, id).map(|cursor| {
                cursor.map(|cursor| Action::Call(cursor.enter(&host, budget, heap).unwrap().0))
            }),
            Mode::Async => heap
                .batch()
                .commit_async_disposal(&host, budget, id)
                .map(|cursor| cursor.map(|cursor| cursor.enter(&host, budget, heap).unwrap().0)),
        };
        *host.swap.lock().unwrap() = swap;
        let replay = dispose(&mut heap, &mut budget, root);
        *host.swap.lock().unwrap() = swap;
        assert_eq!(
            heap.replace_kind(&host, &mut budget, method, method_kind),
            Err(Fault::InvalidState)
        );
        assert_eq!(replay, Err(Fault::InvalidState));
        // Transfer must roll back the new alias if its list changed.
        let count = heap.slot_count().unwrap();
        *host.swap.lock().unwrap() = swap;
        assert_eq!(
            heap.batch()
                .commit_stack_move(&host, &mut budget, root, None),
            Err(Fault::InvalidState)
        );
        assert_eq!(heap.slot_count().unwrap(), count);
        *host.swap.lock().unwrap() = swap;
        assert_eq!(
            heap.replace_kind(&host, &mut budget, method, method_kind),
            Err(Fault::InvalidState)
        );
        let alias = heap
            .batch()
            .commit_stack_move(&host, &mut budget, root, None)
            .unwrap();
        // A missing current alias cannot authorize disposal of the list.
        let displaced = Some((alias.index() as usize, 4));
        *host.swap.lock().unwrap() = displaced;
        assert_eq!(
            dispose(&mut heap, &mut budget, alias),
            Err(Fault::InvalidState)
        );
        *host.swap.lock().unwrap() = displaced;
        assert_eq!(
            heap.replace_kind(&host, &mut budget, method, method_kind),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            dispose(&mut heap, &mut budget, alias),
            Ok(Some(Action::Call(Method::Defer(method))))
        );
    }
}

/// Even a predecessor from the same stack cannot replace the latest
/// resource. Otherwise a single swap can suppress every later cleanup.
#[test]
fn same_stack_displacement() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 4, 0)).unwrap();
    let kind = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call));
    let method = heap.create_object(&host, &mut budget, kind, None).unwrap();
    let stack = ObjectKind::DisposableStack(Stack::Original(List::new(Mode::Async)));
    let root = heap.create_object(&host, &mut budget, stack, None).unwrap();
    let Resources::Async(list) = heap.disposable_stack(root).unwrap().unwrap().resources() else {
        panic!("expected async list");
    };
    let first = heap.slot_count().unwrap() as usize;
    finish(heap.add_resource(&host, &mut budget, Registration::Empty(list))).unwrap();
    let call = Registration::Async(list, jillclimb_heap::Capture::Defer(method));
    finish(heap.add_resource(&host, &mut budget, call)).unwrap();
    let (mut image, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut image, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    for (mut heap, mut budget) in [(heap, budget), (restored, resumed)] {
        let head = heap
            .batch()
            .commit_async_disposal(&host, &mut budget, root)
            .unwrap()
            .unwrap();
        let swap = Some((first, first + 1));
        *host.swap.lock().unwrap() = swap;
        assert_eq!(
            heap.replace_kind(&host, &mut budget, method, kind),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            head.enter(&host, &mut budget, &mut heap),
            Err(Fault::InvalidState)
        );
        let mut data = Packet::default();
        let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
        assert_eq!(
            heap.write_snapshot(&mut out),
            Err(SnapshotError::Fault(Fault::InvalidState))
        );
        *host.swap.lock().unwrap() = swap;
        assert_eq!(
            heap.replace_kind(&host, &mut budget, method, kind),
            Err(Fault::InvalidState)
        );
        // A callable replacement cannot redirect an already registered cleanup.
        let other = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Eval));
        assert_eq!(
            heap.replace_kind(&host, &mut budget, method, other),
            Err(Fault::InvalidState)
        );
        assert_eq!(heap.kind(method).unwrap(), kind);
        let (action, previous) = head.enter(&host, &mut budget, &mut heap).unwrap();
        assert_eq!(action, Action::Call(Method::Defer(method)));
        assert_eq!(
            previous.unwrap().enter(&host, &mut budget, &mut heap),
            Ok((Action::Empty, None))
        );
    }
}

/// Moving an older registration to the head cannot hide a newer token
/// until restore reconstructs the list from the serialized cells.
#[test]
fn same_registry_displacement() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 4, 0)).unwrap();
    let kind = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call));
    let cleanup = heap.create_object(&host, &mut budget, kind, None).unwrap();
    let empty = ObjectKind::FinalizationRegistry { cleanup };
    let owner = heap.create_object(&host, &mut budget, empty, None).unwrap();
    let first = heap.slot_count().unwrap() as usize;
    for id in [cleanup, owner] {
        let token = Value::Object(id);
        let registry = heap.registry(&mut budget, owner).unwrap().unwrap();
        assert_eq!(
            finish(registry.register(&host, token, Value::Null, token)),
            Ok(Some(()))
        );
    }
    let (mut image, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut image, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    for (mut heap, mut budget) in [(heap, budget), (restored, resumed)] {
        let swap = Some((first, first + 1));
        *host.swap.lock().unwrap() = swap;
        assert_eq!(
            heap.replace_kind(&host, &mut budget, cleanup, kind),
            Err(Fault::InvalidState)
        );
        let registry = heap.registry(&mut budget, owner).unwrap().unwrap();
        assert_eq!(
            registry.unregister(&host, Value::Object(owner)),
            Err(Fault::InvalidState)
        );
        let mut data = Packet::default();
        let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
        assert_eq!(
            heap.write_snapshot(&mut out),
            Err(SnapshotError::Fault(Fault::InvalidState))
        );
        *host.swap.lock().unwrap() = swap;
        assert_eq!(
            heap.replace_kind(&host, &mut budget, cleanup, kind),
            Err(Fault::InvalidState)
        );
        for id in [cleanup, owner] {
            let registry = heap.registry(&mut budget, owner).unwrap().unwrap();
            assert_eq!(
                registry.unregister(&host, Value::Object(id)),
                Ok(Some(true))
            );
        }
    }
}

/// A method can project only an earlier direct function. Binding it must
/// preserve its constructor eligibility through proxies and restore.
#[test]
fn host_method_proxy_roles() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 11, 0)).unwrap();
    let [context, binding, html] = [
        ObjectKind::Ordinary,
        ObjectKind::host_function(HostCallable::Function),
        ObjectKind::host_function(HostCallable::HtmlDda),
    ]
    .map(|kind| heap.create_object(&host, &mut budget, kind, None).unwrap());
    let method =
        |binding, context, constructor| ObjectKind::host_method(binding, context, 0, constructor);
    let methods = [
        (true, ProxyKind::Constructor, ProxyKind::Function),
        (false, ProxyKind::Function, ProxyKind::Constructor),
    ]
    .map(|(constructor, expected, wrong)| {
        let direct = heap
            .create_object(
                &host,
                &mut budget,
                method(binding, context, constructor),
                None,
            )
            .unwrap();
        let count = heap.slot_count().unwrap();
        let next = ObjectId::new(count);
        for (grant, receiver) in [
            (context, context),
            (html, context),
            (direct, context),
            (next, context),
            (binding, next),
        ] {
            assert_eq!(
                heap.create_object(
                    &host,
                    &mut budget,
                    method(grant, receiver, constructor),
                    None
                ),
                Err(Fault::InvalidState)
            );
            assert_eq!(heap.slot_count().unwrap(), count);
        }
        let target = heap
            .create_bound_function(&host, &mut budget, direct, None, Value::Undefined, &[])
            .unwrap();
        (target, direct, expected, wrong)
    });
    let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) = Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.reconcile(&resumed).unwrap();
    input.finish().unwrap();
    for (mut heap, mut budget) in [(heap, budget), (restored, resumed)] {
        for (target, direct, expected, wrong) in methods {
            assert_eq!(heap.constructor_target(target), Ok(direct));
            let slots = ProxySlots {
                target,
                handler: context,
            };
            assert_eq!(
                heap.create_proxy(&host, &mut budget, wrong, slots),
                Err(Fault::InvalidState)
            );
            heap.create_proxy(&host, &mut budget, expected, slots)
                .unwrap();
        }
    }
}

/// Even a same-position private row from a second heap cannot substitute
/// another receiver, constructor target or bound argument.
#[test]
fn bound_capture_heap() {
    let host = Provider::default();
    let policy = Policy::default();
    let kind = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call));
    let [
        (mut heap, mut budget, target, first),
        (mut peer, mut payer, other, second),
    ] = [false, true].map(|foreign| {
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 5, 0)).unwrap();
        let a = heap.create_object(&host, &mut budget, kind, None).unwrap();
        let b = heap.create_object(&host, &mut budget, kind, None).unwrap();
        let target = if foreign { b } else { a };
        let value = Value::Object(target);
        let bound = heap
            .create_bound_function(&host, &mut budget, target, None, value, &[value])
            .unwrap();
        (heap, budget, target, bound)
    });
    assert_eq!(first, second);
    assert_ne!(target, other);
    for index in [0, 1] {
        let exchange = |heap: &mut Heap<Provider>, budget: &mut Budget, slot| {
            let at = (first.index() + 1 + index) as usize;
            *host.exchange.lock().unwrap() = Some((at, slot));
            assert_eq!(
                heap.replace_kind(&host, budget, target, kind),
                Err(Fault::InvalidState)
            );
            host.exchange.lock().unwrap().take().unwrap().1
        };
        let row = exchange(&mut peer, &mut payer, HeapSlot::default());
        exchange(&mut peer, &mut payer, row);
        let saved = exchange(&mut heap, &mut budget, row);
        assert_eq!(heap.bound_argument(first, index), Err(Fault::InvalidState));
        if index == 0 {
            assert_eq!(heap.constructor_target(first), Err(Fault::InvalidState));
        }
        let mut data = Packet::default();
        let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
        assert_eq!(
            heap.write_snapshot(&mut out),
            Err(SnapshotError::Fault(Fault::InvalidState))
        );
        exchange(&mut heap, &mut budget, saved);
        assert_eq!(heap.bound_argument(first, index), Ok(Value::Object(target)));
        assert_eq!(heap.constructor_target(first), Ok(target));
    }
    let mut meter = Budget::new(&policy);
    let copy = finish(heap.duplicate(&host, &mut meter)).unwrap();
    assert_eq!(copy.bound_argument(first, 1), Ok(Value::Object(target)));
    assert_eq!(copy.constructor_target(first), Ok(target));
}

/// Swapping even same-role host rows cannot redirect a live or restored
/// binding or duration. Refuse to persist moved captures, then retry in place.
#[test]
fn immutable_capture_positions() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 11, 0)).unwrap();
    let kind = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call));
    let target = heap.create_object(&host, &mut budget, kind, None).unwrap();
    let mut bind = |value| {
        heap.create_bound_function(&host, &mut budget, target, None, value, &[value])
            .unwrap()
    };
    let first = bind(Value::Undefined);
    let other = bind(Value::Null);
    let duration = Duration::new([1.0; 10]).unwrap();
    let x = heap
        .create_duration(&host, &mut budget, duration, None)
        .unwrap();
    let y = heap
        .create_duration(&host, &mut budget, Duration::new([2.0; 10]).unwrap(), None)
        .unwrap();
    let (mut records, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut records, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    for (mut heap, mut budget) in [(heap, budget), (restored, resumed)] {
        for index in [0, 1] {
            let at = |id: ObjectId| (id.index() + 1 + index) as usize;
            let swap = Some((at(first), at(other)));
            *host.swap.lock().unwrap() = swap;
            assert_eq!(
                heap.replace_kind(&host, &mut budget, target, kind),
                Err(Fault::InvalidState)
            );
            assert_eq!(heap.bound_argument(first, index), Err(Fault::InvalidState));
            if index == 0 {
                assert_eq!(heap.constructor_target(first), Err(Fault::InvalidState));
            }
            let mut data = Packet::default();
            let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
            assert_eq!(
                heap.write_snapshot(&mut out),
                Err(SnapshotError::Fault(Fault::InvalidState))
            );
            *host.swap.lock().unwrap() = swap;
            assert_eq!(
                heap.replace_kind(&host, &mut budget, target, kind),
                Err(Fault::InvalidState)
            );
            assert_eq!(heap.bound_argument(first, index), Ok(Value::Undefined));
            assert_eq!(heap.bound_argument(other, index), Ok(Value::Null));
            assert_eq!(heap.constructor_target(first), Ok(target));
        }
        let tails = Some(((x.index() + 1) as usize, (y.index() + 1) as usize));
        *host.swap.lock().unwrap() = tails;
        assert_eq!(
            heap.replace_kind(&host, &mut budget, target, kind),
            Err(Fault::InvalidState)
        );
        assert_eq!(heap.duration(x), Err(Fault::InvalidState));
        *host.swap.lock().unwrap() = tails;
        assert_eq!(
            heap.replace_kind(&host, &mut budget, target, kind),
            Err(Fault::InvalidState)
        );
        assert_eq!(heap.duration(x), Ok(duration));
    }
}

/// Nested bindings preserve object aliases, the exact receiver and private
/// argument order across a snapshot. No private slot becomes a guest object.
#[test]
fn restored_bound_function() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 8, 0)).unwrap();
    let kind = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call));
    let target = heap.create_object(&host, &mut budget, kind, None).unwrap();
    let other = heap.create_object(&host, &mut budget, kind, None).unwrap();
    let receiver = Value::Number(-0.0);
    let args = [Value::Object(target), Value::Null];
    let first = heap
        .create_bound_function(&host, &mut budget, target, None, receiver, &args)
        .unwrap();
    let outer = heap
        .create_bound_function(&host, &mut budget, first, None, Value::Object(first), &[])
        .unwrap();
    // Replaying the outer header would make the inner target itself,
    // while its private receiver would still cache the original target.
    let observation = heap.kind(outer).unwrap();
    assert_eq!(
        heap.replace_kind(&host, &mut budget, first, observation),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.replace_kind(&host, &mut budget, target, observation),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.create_object(&host, &mut budget, observation, None),
        Err(Fault::InvalidState)
    );
    assert_eq!(heap.constructor_target(first).unwrap(), target);
    // A valid earlier target and the correct count would still invalidate
    // both cached constructor targets, which are rebuilt on restore.
    let retargeted = ObjectKind::BoundFunction {
        target: other,
        count: 2,
    };
    assert_eq!(
        heap.batch()
            .commit_kind(&host, &mut budget, first, retargeted),
        Err(Fault::InvalidState)
    );
    assert_eq!(heap.constructor_target(outer).unwrap(), target);
    // Even the non-bound leaf must retain [[Call]] after binding.
    assert_eq!(
        heap.replace_kind(&host, &mut budget, target, ObjectKind::Ordinary),
        Err(Fault::InvalidState)
    );
    assert_eq!(heap.kind(target).unwrap(), kind);
    let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) = Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    assert_eq!(restored.constructor_target(outer).unwrap(), target);
    assert_eq!(
        restored.kind(outer).unwrap(),
        ObjectKind::BoundFunction {
            target: first,
            count: 0
        }
    );
    assert_eq!(
        restored.bound_argument(outer, 0).unwrap(),
        Value::Object(first)
    );
    assert_eq!(
        restored.kind(first).unwrap(),
        ObjectKind::BoundFunction { target, count: 2 }
    );
    assert!(
        restored
            .bound_argument(first, 0)
            .unwrap()
            .same_value(receiver)
    );
    assert_eq!(restored.bound_argument(first, 1).unwrap(), args[0]);
    assert_eq!(restored.bound_argument(first, 2).unwrap(), args[1]);
    assert!(matches!(
        restored.kind(ObjectId::new(first.index() + 1)),
        Err(Fault::InvalidState)
    ));
}

/// Shortening length cannot leave a live index outside the array in a snapshot.
#[test]
fn array_kind_cannot_hide_indices() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 8, 8)).unwrap();
    let empty = ObjectKind::Array {
        length: 0,
        writable: true,
    };
    let array = heap.create_object(&host, &mut budget, empty, None).unwrap();
    let key = PropertyKey::String(heap.intern_str(&host, &mut budget, "0").unwrap());
    assert!(
        heap.define(
            &host,
            &mut budget,
            array,
            key,
            Descriptor::data(Value::Undefined).into()
        )
        .unwrap()
    );
    let result = heap.replace_kind(&host, &mut budget, array, empty);
    let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) = Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
    let mut restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    assert_eq!(result, Err(Fault::InvalidState));
    assert_eq!(
        heap.replace_kind(&host, &mut budget, array, ObjectKind::Ordinary),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.batch().commit_kind(&host, &mut budget, array, empty),
        Err(Fault::InvalidState)
    );
    let ordinary = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    assert_eq!(
        heap.replace_kind(&host, &mut budget, ordinary, empty),
        Err(Fault::InvalidState)
    );
    assert!(
        restored
            .own(&host, &mut resumed, array, key)
            .unwrap()
            .is_some()
    );
    assert!(
        restored
            .set_array_length(&host, &mut resumed, array, 0)
            .unwrap()
    );
    assert!(
        restored
            .own(&host, &mut resumed, array, key)
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        restored.kind(array),
        Ok(ObjectKind::Array {
            length: 0,
            writable: true
        })
    ));
}

/// A writable view can replay a discarded array at the same address. Both
/// growth and truncation must recheck length and writability before commit.
#[test]
fn length_change_requires_the_observed_array() {
    for stale in [
        ObjectKind::Ordinary,
        ObjectKind::Array {
            length: 1,
            writable: true,
        },
        ObjectKind::Array {
            length: 2,
            writable: false,
        },
    ] {
        for length in [0, 3] {
            let host = Provider::default();
            let mut budget = Budget::new(&Policy::default());
            let mut heap = Heap::new();
            finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
            let id = heap
                .batch()
                .create_object(&host, &mut budget, stale, None)
                .unwrap();
            // Keep the abandoned row in spare storage when its id is reused.
            let swap = Some((id.index() as usize, 2));
            *host.swap.lock().unwrap() = swap;
            let original = ObjectKind::Array {
                length: 2,
                writable: true,
            };
            assert_eq!(
                heap.create_object(&host, &mut budget, original, None),
                Ok(id)
            );
            *host.swap.lock().unwrap() = swap;
            assert_eq!(
                heap.set_array_length(&host, &mut budget, id, length),
                Err(Fault::InvalidState)
            );
            assert_eq!(heap.kind(id), Ok(stale));
            *host.swap.lock().unwrap() = swap;
            heap.create_object(&host, &mut budget, ObjectKind::Ordinary, None)
                .unwrap();
            assert_eq!(heap.kind(id), Ok(original));
            assert!(
                heap.set_array_length(&host, &mut budget, id, length)
                    .unwrap()
            );
        }
    }
}

/// Replaying an array's length or writability, or a different kind at
/// the same address, cannot redirect the append. The real owner can retry.
#[test]
fn indexed_append_requires_the_observed_owner() {
    let array = ObjectKind::Array {
        length: 0,
        writable: true,
    };
    for (original, stale) in [
        (
            array,
            ObjectKind::Array {
                length: 0,
                writable: false,
            },
        ),
        (
            array,
            ObjectKind::Array {
                length: 1,
                writable: true,
            },
        ),
        (ObjectKind::Ordinary, ObjectKind::Arguments { mapped: true }),
    ] {
        let host = Provider::default();
        let mut budget = Budget::new(&Policy::default());
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 8, 4)).unwrap();
        let key = PropertyKey::String(heap.intern_index(&host, &mut budget, 2).unwrap());
        let id = heap
            .batch()
            .create_object(&host, &mut budget, stale, None)
            .unwrap();
        let swap = Some((id.index() as usize, 7));
        *host.swap.lock().unwrap() = swap;
        assert_eq!(
            heap.create_object(&host, &mut budget, original, None),
            Ok(id)
        );
        let descriptor = Descriptor::data(Value::Null).into();
        *host.swap.lock().unwrap() = swap;
        assert_eq!(
            heap.define(&host, &mut budget, id, key, descriptor),
            Err(Fault::InvalidState)
        );
        assert_eq!(heap.kind(id), Ok(stale));
        *host.swap.lock().unwrap() = swap;
        heap.create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        assert!(
            heap.define(&host, &mut budget, id, key, descriptor)
                .unwrap()
        );
        let expected = if original == array {
            ObjectKind::Array {
                length: 3,
                writable: true,
            }
        } else {
            original
        };
        assert_eq!(heap.kind(id), Ok(expected));
    }
}

/// Appending a private field cannot replace a replayed predecessor.
#[test]
fn private_append_requires_observed_head() {
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 8, 4)).unwrap();
    let ordinary = ObjectKind::Ordinary;
    let id = heap
        .batch()
        .create_object(&host, &mut budget, ordinary, None)
        .unwrap();
    let swap = Some((id.index() as usize, 7));
    *host.swap.lock().unwrap() = swap;
    assert_eq!(
        heap.create_object(&host, &mut budget, ordinary, None),
        Ok(id)
    );
    let name = |n| jillclimb_value::PrivateId::new(n).unwrap();
    assert!(
        heap.add_private_field(&host, &mut budget, id, name(1), Value::Null)
            .unwrap()
    );
    *host.swap.lock().unwrap() = swap;
    assert_eq!(
        heap.add_private_field(&host, &mut budget, id, name(2), Value::Null),
        Err(Fault::InvalidState)
    );
    *host.swap.lock().unwrap() = swap;
    heap.create_object(&host, &mut budget, ordinary, None)
        .unwrap();
    assert!(
        heap.add_private_field(&host, &mut budget, id, name(2), Value::Null)
            .unwrap()
    );
    for n in [1, 2] {
        assert!(
            heap.private(&host, &mut budget, id, name(n))
                .unwrap()
                .is_some()
        );
    }
}

/// Rebranding an ordinary object as a string wrapper would hide a live
/// property behind a virtual index and make its snapshot unrestorable.
#[test]
fn indexed_string_kind_is_permanent() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 8, 8)).unwrap();
    let text = heap.intern_str(&host, &mut budget, "x").unwrap();
    let kind = ObjectKind::String(text);
    let ordinary = ObjectKind::Ordinary;
    let id = heap
        .create_object(&host, &mut budget, ordinary, None)
        .unwrap();
    let key = PropertyKey::String(heap.intern_index(&host, &mut budget, 0).unwrap());
    let data = Descriptor::data(Value::Null);
    assert!(
        heap.define(&host, &mut budget, id, key, data.into())
            .unwrap()
    );
    let changed = heap.replace_kind(&host, &mut budget, id, kind);
    let (mut packet, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut packet, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    assert_eq!(changed, Err(Fault::InvalidState));
    assert!(matches!(
        restored.own(&host, &mut resumed, id, key),
        Ok(Some(Descriptor {
            kind: Kind::Data {
                value: Value::Null,
                ..
            },
            ..
        }))
    ));
    let wrapper = heap.create_object(&host, &mut budget, kind, None).unwrap();
    assert_eq!(
        heap.replace_kind(&host, &mut budget, wrapper, ordinary),
        Err(Fault::InvalidState)
    );
}

/// Interleaved cursors resume at the same key with the same fuel and
/// allocation costs, even when a prototype was created after the cursors.
#[test]
fn restored_enumeration() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 12, 12)).unwrap();
        let text = heap
            .intern(&host, &mut budget, &[0xd800, 0xdc00, 0xdfff])
            .unwrap();
        let child = heap
            .create_object(&host, &mut budget, ObjectKind::String(text), None)
            .unwrap();
        let a = finish(jillclimb_enumerate::start(
            &host,
            &mut budget,
            &mut heap,
            Value::Object(child),
        ))
        .unwrap();
        let b = finish(jillclimb_enumerate::start(
            &host,
            &mut budget,
            &mut heap,
            Value::Object(child),
        ))
        .unwrap();
        let parent = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        assert!(
            heap.set_prototype(&host, &mut budget, child, Some(parent))
                .unwrap()
        );
        for name in ["0", "length", "x", "y"] {
            let id = heap.intern_str(&host, &mut budget, name).unwrap();
            assert!(
                heap.define(
                    &host,
                    &mut budget,
                    parent,
                    PropertyKey::String(id),
                    Descriptor::data(Value::Null).into()
                )
                .unwrap()
            );
        }
        let mut cursors = [a, b];
        for expected in [
            Some("0"),
            Some("1"),
            Some("2"),
            Some("x"),
            Some("y"),
            None,
            None,
        ] {
            for cursor in cursors {
                let (packet, checkpoint) = Packet::capture(&host, &budget, &heap);
                let mut data = packet.clone();
                let (mut input, mut resumed) =
                    Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
                let mut restored =
                    finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
                input.finish().unwrap();
                assert_eq!(Packet::capture(&host, &resumed, &restored).0.0, packet.0);
                assert_eq!(restored.check_value(cursor), Err(Fault::InvalidState));
                let original = finish(jillclimb_enumerate::next(
                    &host,
                    &mut budget,
                    &mut heap,
                    cursor,
                ))
                .unwrap();
                let result = finish(jillclimb_enumerate::next(
                    &host,
                    &mut resumed,
                    &mut restored,
                    cursor,
                ))
                .unwrap();
                assert_eq!(result, original);
                if let Some(expected) = expected {
                    let Value::String(key) = result else {
                        panic!("missing key")
                    };
                    assert!(
                        restored
                            .string(key)
                            .unwrap()
                            .iter()
                            .copied()
                            .eq(expected.encode_utf16())
                    );
                } else {
                    assert_eq!(result, Value::Undefined);
                }
                assert_eq!(
                    Packet::capture(&host, &resumed, &restored).0.0,
                    Packet::capture(&host, &budget, &heap).0.0
                );
                for &resource in Resource::ALL {
                    assert_eq!(resumed.used(resource), budget.used(resource));
                }
            }
            cursors.reverse();
        }
    }
}

/// Failed, dropped or cancelled growth while enumerating virtual keys must
/// release both provisional buffers and leave the cursor at its first key.
#[test]
fn enumeration_storage_faults() {
    for policy in [Policy::default(), Policy::permissive()] {
        for slots in [true, false] {
            for (request, cancel) in [
                (Request::Short, false),
                (Request::Long, false),
                (Request::Refuse, false),
                (Request::Delay, false),
                (Request::Delay, true),
            ] {
                let host = Provider::default();
                let mut budget = Budget::new(&policy);
                let mut heap = Heap::new();
                finish(heap.reserve(&host, &mut budget, 3, 2)).unwrap();
                let text = heap.intern(&host, &mut budget, &[0xd800, 0x0020]).unwrap();
                let object = heap
                    .create_object(&host, &mut budget, ObjectKind::String(text), None)
                    .unwrap();
                let cursor = finish(jillclimb_enumerate::start(
                    &host,
                    &mut budget,
                    &mut heap,
                    Value::Object(object),
                ))
                .unwrap();
                let (packet, _) = Packet::capture(&host, &budget, &heap);
                let Value::Object(slot) = cursor else {
                    panic!("missing cursor")
                };
                let id = jillclimb_heap::ForInId(slot.index());
                let initial = heap.for_in(id).unwrap();
                let old = budget.used(Resource::MemoryBytes);
                let target = if slots { &host.slots } else { &host.units };
                *target.lock().unwrap() = request;
                {
                    let mut step = pin!(jillclimb_enumerate::next(
                        &host,
                        &mut budget,
                        &mut heap,
                        cursor
                    ));
                    let mut cx = Context::from_waker(Waker::noop());
                    let poll = step.as_mut().poll(&mut cx);
                    match request {
                        Request::Short | Request::Long => {
                            assert_eq!(poll, Poll::Ready(Err(Fault::Capacity)))
                        }
                        Request::Refuse => {
                            assert!(matches!(poll, Poll::Ready(Err(Fault::Host(_)))))
                        }
                        Request::Delay => {
                            assert!(poll.is_pending());
                            if cancel {
                                host.cancelled.store(true, Relaxed);
                                assert_eq!(step.poll(&mut cx), Poll::Ready(Err(Fault::Cancelled)));
                            }
                        }
                        Request::Ready => unreachable!(),
                    }
                }
                assert_eq!(host.live.load(Relaxed), 2);
                assert_eq!(budget.used(Resource::MemoryBytes), old);
                assert_eq!(heap.for_in(id).unwrap(), initial);
                if cancel {
                    host.cancelled.store(false, Relaxed);
                    assert_eq!(budget.check(&host), Err(Fault::Cancelled));
                    continue;
                }
                assert_eq!(Packet::capture(&host, &budget, &heap).0.0, packet.0);
                *target.lock().unwrap() = Request::Ready;
                let Value::String(name) = finish(jillclimb_enumerate::next(
                    &host,
                    &mut budget,
                    &mut heap,
                    cursor,
                ))
                .unwrap() else {
                    panic!("missing first key")
                };
                assert_eq!(heap.string(name).unwrap(), [48]);
            }
        }
    }
}

/// Relative time slots roundtrip without heap links. Invalid style tags,
/// flags and noncanonical digit names abort restore without leaking storage.
#[test]
fn restored_relative_time_format() {
    use jillclimb_numbering_system::System;
    use jillclimb_relative_style::{Locale, Numeric, Options, Style};

    for (locale, prefix) in [
        (Locale::English, &[79, 2][..]),
        (Locale::German, &[79, 0x82, 2, 2, b'd', b'e'][..]),
    ] {
        let kind = ObjectKind::RelativeTimeFormat(Options {
            locale,
            style: Style::Narrow,
            numeric: Numeric::Auto,
            system: System::Mathbold,
            extension: true,
        });
        for policy in [Policy::default(), Policy::permissive()] {
            let host = Provider::default();
            let mut budget = Budget::new(&policy);
            let mut heap = Heap::new();
            finish(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
            let id = heap.create_object(&host, &mut budget, kind, None).unwrap();
            let (saved, checkpoint) = Packet::capture(&host, &budget, &heap);
            drop(heap);
            let mut packet = saved.clone();
            let (mut input, mut staging) =
                Decoder::new(&host, &mut packet, &checkpoint, &policy, 1).unwrap();
            let heap = finish(Heap::read_snapshot(&host, &mut staging, &mut input)).unwrap();
            input.finish().unwrap();
            assert_eq!(heap.kind(id).unwrap(), kind);
            assert_eq!(Packet::capture(&host, &staging, &heap).0.0, saved.0);
            drop(heap);

            let start = saved.0.iter().position(|a| *a == Atom::U8(79)).unwrap();
            let expected = prefix
                .iter()
                .copied()
                .chain([1, 1, 8])
                .chain("mathbold".bytes())
                .map(Atom::U8)
                .collect::<Vec<_>>();
            assert!(saved.0.range(start..start + expected.len()).eq(&expected));
            let tail = prefix.len();
            let mut invalid = vec![
                (1, 3),
                (1, 0x83),
                (1, prefix[1] ^ 0x80),
                (tail, 2),
                (tail + 1, 2),
                (tail + 2, 0),
                (tail + 2, 9),
                (tail + 3, b'M'),
                (tail + 3, b'?'),
            ];
            if locale == Locale::German {
                invalid.extend([(2, 1), (2, 3), (3, 0), (3, 255), (4, b'D'), (4, b'?')]);
            }
            for (index, byte) in invalid {
                let mut packet = saved.clone();
                packet.0[start + index] = Atom::U8(byte);
                let (mut input, mut staging) =
                    Decoder::new(&host, &mut packet, &checkpoint, &policy, 1).unwrap();
                let error = finish(Heap::read_snapshot(&host, &mut staging, &mut input));
                let expected = if (index, byte) == (2, 3) {
                    // The named locale carries its own version byte.
                    SnapshotError::Version
                } else if (tail..tail + 2).contains(&index) || (index, byte) == (1, 2) {
                    // Removing the named-locale bit exposes its version as a flag.
                    SnapshotError::Record(SnapshotRecordError::Flag)
                } else {
                    SnapshotError::Invalid
                };
                assert_eq!(error.err(), Some(expected), "{locale:?}, {index}, {byte}");
                assert_eq!(staging.used(Resource::MemoryBytes), 0);
                assert_eq!(host.live.load(Relaxed), 0);
            }
        }
    }
}

/// Restored duration formats must be valid, already-resolved styles.
/// Reject corrupt tags and inconsistent neighboring units without leaks.
#[test]
fn restored_duration_format() {
    use jillclimb_duration_style::{Builder, Locale, Style};
    use jillclimb_numbering_system::System;

    for &locale in Locale::ALL {
        let mut builder = Builder::new(locale, System::Latn, true, Style::Digital);
        for _ in jillclimb_duration::Unit::ALL {
            builder.push(None, None).unwrap();
        }
        let kind = ObjectKind::DurationFormat(builder.finish(Some(9)).unwrap());
        for policy in [Policy::default(), Policy::permissive()] {
            let host = Provider::default();
            let mut budget = Budget::new(&policy);
            let mut heap = Heap::new();
            finish(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
            let id = heap.create_object(&host, &mut budget, kind, None).unwrap();
            let (saved, checkpoint) = Packet::capture(&host, &budget, &heap);
            drop(heap);
            let mut packet = saved.clone();
            let (mut input, mut staging) =
                Decoder::new(&host, &mut packet, &checkpoint, &policy, 1).unwrap();
            let heap = finish(Heap::read_snapshot(&host, &mut staging, &mut input)).unwrap();
            input.finish().unwrap();
            assert_eq!(heap.kind(id).unwrap(), kind);
            assert_eq!(Packet::capture(&host, &staging, &heap).0.0, saved.0);
            drop(heap);

            let start = saved.0.iter().position(|a| *a == Atom::U8(77)).unwrap();
            let extra = if locale == Locale::English {
                assert_eq!(saved.0[start + 1], Atom::U8(1));
                0
            } else {
                assert_eq!(saved.0[start + 1], Atom::U8(0x81));
                assert_eq!(saved.0[start + 2], Atom::U8(2));
                2 + locale.name().len()
            };
            let invalid = (0..30 + extra).map(|index| (index, 254))
            .chain((extra > 0).then_some((2, 1))) // Named English.
            .chain([
            (3, b'L'), // Noncanonical system name.
            (9, 3),    // Numeric year.
            (19, 3),   // Unpadded minutes after numeric hours.
            (21, 0),   // Textual seconds after numeric minutes.
            (24, 1),   // Fractional milliseconds displayed separately.
            (25, 4),   // Two-digit microseconds.
            (29, 10),  // Too many fractional digits.
        ].map(|(index, byte)| (index + extra, byte)));
            for (index, byte) in invalid {
                let mut packet = saved.clone();
                packet.0[start + index] = Atom::U8(byte);
                let (mut input, mut staging) =
                    Decoder::new(&host, &mut packet, &checkpoint, &policy, 1).unwrap();
                let result = finish(Heap::read_snapshot(&host, &mut staging, &mut input));
                let expected = if index == 1 || (extra > 0 && index == 2 && byte != 1) {
                    SnapshotError::Version
                } else if byte == 254
                    && (index == extra + 7
                        || (index >= extra + 10 && (index - extra).is_multiple_of(2)))
                {
                    // Extension flag followed by ten (style, always) pairs.
                    SnapshotError::Record(SnapshotRecordError::Flag)
                } else {
                    SnapshotError::Invalid
                };
                assert_eq!(result.err(), Some(expected), "field {index}");
                assert_eq!(staging.used(Resource::MemoryBytes), 0);
                assert_eq!(host.live.load(Relaxed), 0);
            }
        }
    }
}

/// Date patterns and named zones must belong to their current revisions.
/// Malformed or partial records release all staging storage.
#[test]
fn restored_named_zone() {
    use jillclimb_date_style::{Mode, Options, Settings, TimeZone};

    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 2, 2)).unwrap();
        let locale = heap.intern_str(&host, &mut budget, "en").unwrap();
        let time_zone = TimeZone::parse(&b"Asia/Katmandu".map(u16::from)).unwrap();
        let options = Options::resolve(
            Settings {
                time_zone,
                ..Settings::default()
            },
            Mode::Constructor,
        )
        .unwrap();
        let kind = ObjectKind::DateTimeFormat {
            locale,
            options,
            bound: None,
        };
        let object = heap.create_object(&host, &mut budget, kind, None).unwrap();
        let (saved, checkpoint) = Packet::capture(&host, &budget, &heap);
        drop(heap);
        let mut data = saved.clone();
        let (mut input, mut staging) =
            Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
        let heap = finish(Heap::read_snapshot(&host, &mut staging, &mut input)).unwrap();
        input.finish().unwrap();
        assert_eq!(heap.kind(object).unwrap(), kind);
        assert_eq!(Packet::capture(&host, &staging, &heap).0.0, saved.0);
        drop(heap);

        let start = saved.0.iter().position(|a| *a == Atom::U8(24)).unwrap();
        assert_eq!(saved.0[start + 3], Atom::U8(5));
        assert_eq!(saved.0[start + 4], Atom::U8(2));
        for end in start + 3..saved.0.len() {
            let mut data = saved.clone();
            data.0.truncate(end);
            let (mut input, mut staging) =
                Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
            assert!(matches!(
                finish(Heap::read_snapshot(&host, &mut staging, &mut input)),
                Err(SnapshotError::Incomplete)
            ));
            assert_eq!(staging.used(Resource::MemoryBytes), 0);
            assert_eq!(host.live.load(Relaxed), 0);
        }
        let TimeZone::Named(utc) = TimeZone::UTC else {
            panic!("UTC is named")
        };
        for (offset, value) in [
            (3, Atom::U8(0)),
            (3, Atom::U8(1)),
            (3, Atom::U8(2)),
            (3, Atom::U8(3)),
            (3, Atom::U8(4)),
            (3, Atom::U8(6)),
            (4, Atom::U8(3)),
            (5, Atom::U32(0)),
            (6, Atom::U16(utc.token())),
            (6, Atom::U16(u16::MAX)),
        ] {
            let mut data = saved.clone();
            data.0[start + offset] = value;
            let (mut input, mut staging) =
                Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
            let result = finish(Heap::read_snapshot(&host, &mut staging, &mut input));
            if offset == 3 || offset == 5 {
                assert!(matches!(result, Err(SnapshotError::Version)));
            } else {
                assert!(matches!(result, Err(SnapshotError::Invalid)));
            }
            assert_eq!(staging.used(Resource::MemoryBytes), 0);
            assert_eq!(host.live.load(Relaxed), 0);
        }
    }
}

/// Collators derive their locale from the same options that drive comparisons.
/// Reject invalid selectors and non-mutual cached function links before restore.
#[test]
fn restored_collator() {
    use jillclimb_collator_style::{
        CaseFirst, Collation, Locale, Options, Order, Sensitivity, Settings, Usage,
    };
    let options = Options {
        settings: Settings {
            case_first: CaseFirst::Upper,
            numeric: false,
            ignore_punctuation: true,
            order: Order::new(Locale::English, Usage::Locale(Collation::Emoji)).unwrap(),
            sensitivity: Sensitivity::Case,
        },
        retain_case_first: true,
        retain_numeric: true,
    };
    let mut locale = String::new();
    options.write_locale(&mut locale).unwrap();
    assert_eq!(locale, "en-u-co-emoji-kf-upper-kn-false");
    assert!(locale.len() <= Options::LOCALE_WIDTH);
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let fresh = ObjectKind::Collator {
            options,
            bound: None,
        };
        let prepare = || {
            let mut budget = Budget::new(&policy);
            let mut heap = Heap::new();
            finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
            let collator = heap.create_object(&host, &mut budget, fresh, None).unwrap();
            let other = heap.create_object(&host, &mut budget, fresh, None).unwrap();
            (heap, budget, collator, other)
        };
        // Cancellation retires the payer but must not publish a function.
        let (mut heap, mut budget, collator, _) = prepare();
        let slots = heap.slot_count().unwrap();
        let edit = heap
            .format_binding(&host, &mut budget, collator, None)
            .unwrap();
        host.cancel_on_write.store(true, Relaxed);
        assert!(matches!(edit.commit(), Err(Fault::Cancelled)));
        host.cancelled.store(false, Relaxed);
        assert_eq!(heap.kind(collator).unwrap(), fresh);
        assert_eq!(heap.slot_count().unwrap(), slots);
        drop(heap);
        // A short write on a live payer leaves the same slot retryable.
        let (mut heap, mut budget, collator, other) = prepare();
        let edit = heap
            .format_binding(&host, &mut budget, collator, None)
            .unwrap();
        host.short_write.store(1, Relaxed);
        assert!(matches!(edit.commit(), Err(Fault::Capacity)));
        assert_eq!(heap.kind(collator).unwrap(), fresh);
        // Equal options do not authorize writing the other owner's row.
        let edit = heap
            .format_binding(&host, &mut budget, collator, None)
            .unwrap();
        let swap = Some((collator.index() as usize, other.index() as usize));
        *host.swap.lock().unwrap() = swap;
        assert!(matches!(edit.commit(), Err(Fault::InvalidState)));
        *host.swap.lock().unwrap() = swap;
        assert_eq!(
            heap.replace_kind(&host, &mut budget, collator, ObjectKind::Ordinary),
            Err(Fault::InvalidState)
        );
        assert_eq!(heap.kind(other).unwrap(), fresh);
        let callable = ObjectKind::FormatFunction(collator);
        let function = heap
            .format_binding(&host, &mut budget, collator, None)
            .unwrap()
            .commit()
            .unwrap();
        let cached = ObjectKind::Collator {
            options,
            bound: Some(function),
        };
        assert_eq!(heap.kind(collator).unwrap(), cached);
        assert!(matches!(
            heap.replace_kind(
                &host,
                &mut budget,
                function,
                ObjectKind::FormatFunction(other)
            ),
            Err(Fault::InvalidState)
        ));
        let (saved, checkpoint) = Packet::capture(&host, &budget, &heap);
        drop(heap);
        let mut data = saved.clone();
        let (mut input, mut restored) =
            Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
        let heap = finish(Heap::read_snapshot(&host, &mut restored, &mut input)).unwrap();
        input.finish().unwrap();
        assert_eq!(heap.kind(collator).unwrap(), cached);
        assert_eq!(heap.kind(function).unwrap(), callable);
        assert_eq!(heap.kind(other).unwrap(), fresh);
        assert_eq!(Packet::capture(&host, &restored, &heap).0.0, saved.0);
        drop(heap);

        let start = saved.0.iter().position(|a| *a == Atom::U8(52)).unwrap();
        let target = saved.0.iter().position(|a| *a == Atom::U8(25)).unwrap();
        for (index, atom) in [
            (start + 2, Atom::U32(other.index())),
            (start + 3, Atom::U8(6)),
            (start + 4, Atom::U8(4)),
            (start + 5, Atom::U8(2)),
            (start + 6, Atom::U8(2)),
            (start + 7, Atom::U8(3)),
            (start + 8, Atom::U8(2)),
            (start + 9, Atom::U8(2)),
            (target + 1, Atom::U32(other.index())),
        ] {
            let mut data = saved.clone();
            data.0[index] = atom;
            let (mut input, mut staging) =
                Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
            let expected = if atom == Atom::U8(2) {
                SnapshotError::Record(SnapshotRecordError::Flag)
            } else {
                SnapshotError::Invalid
            };
            assert_eq!(
                finish(Heap::read_snapshot(&host, &mut staging, &mut input)).err(),
                Some(expected)
            );
            assert_eq!(staging.used(Resource::MemoryBytes), 0);
            assert_eq!(host.live.load(Relaxed), 0);
        }
    }
}

/// The compact English prefix remains unambiguous. A localized record
/// must name an installed locale and an order available to that locale.
#[test]
fn localized_collator() {
    use jillclimb_collator_style::{CaseFirst, Collation, Locale, Options, Order, Settings, Usage};
    let options = Options {
        settings: Settings {
            order: Order::new(Locale::German, Usage::Locale(Collation::Phonebook)).unwrap(),
            case_first: CaseFirst::Upper,
            ..Settings::default()
        },
        retain_case_first: true,
        retain_numeric: true,
    };
    let mut locale = String::new();
    options.write_locale(&mut locale).unwrap();
    assert_eq!(locale, "de-u-co-phonebk-kf-upper-kn-false");
    assert!(locale.len() <= Options::LOCALE_WIDTH);
    let mut longest = options;
    longest.settings.order =
        Order::new(Locale::Lingala, Usage::Locale(Collation::Phonetic)).unwrap();
    locale.clear();
    longest.write_locale(&mut locale).unwrap();
    assert_eq!(locale, "ln-u-co-phonetic-kf-upper-kn-false");
    assert!(locale.len() <= Options::LOCALE_WIDTH);
    longest.settings.order =
        Order::new(Locale::TraditionalChinese, Usage::Locale(Collation::Stroke)).unwrap();
    locale.clear();
    longest.write_locale(&mut locale).unwrap();
    assert_eq!(locale, "zh-Hant-u-co-stroke-kf-upper-kn-false");
    assert_eq!(locale.len(), Options::LOCALE_WIDTH);
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
        let kind = ObjectKind::Collator {
            options,
            bound: None,
        };
        heap.create_object(&host, &mut budget, kind, None).unwrap();
        let (packet, checkpoint) = Packet::capture(&host, &budget, &heap);
        drop(heap);
        let start = packet.0.iter().position(|a| *a == Atom::U8(52)).unwrap();
        assert_eq!(packet.0[start + 2], Atom::U8(0x87));
        assert_eq!(packet.0[start + 3], Atom::U8(1));
        for (offset, token) in [
            (2, 7),
            (2, 0x89),
            (2, 0x8a),
            (2, 0x8b),
            (2, 0x8c),
            (2, 0x8d),
            (2, 0xff),
            (3, 0),
            (3, 2),
            (3, 3),
            (3, 6),
            (3, 0xff),
        ] {
            let mut data = packet.clone();
            data.0[start + offset] = Atom::U8(token);
            let (mut input, mut staging) =
                Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
            assert!(matches!(
                finish(Heap::read_snapshot(&host, &mut staging, &mut input)),
                Err(SnapshotError::Invalid)
            ));
            assert_eq!(staging.used(Resource::MemoryBytes), 0);
            assert_eq!(host.live.load(Relaxed), 0);
        }
    }
}

/// Formatter slots round-trip through typed options. Reject forged cache
/// references, locale spellings and fields without retaining any storage.
#[test]
fn restored_date_formatter() {
    use jillclimb_date_style::{Mode, Options, Settings, Style, TimeZone};

    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let name = "en-u-ca-gregory-hc-h12-nu-mathbold";
        finish(heap.reserve(&host, &mut budget, 4, name.len())).unwrap();
        let locale = heap.intern_str(&host, &mut budget, name).unwrap();
        let options = Options::resolve(
            Settings {
                time_zone: TimeZone::from_minutes(-1439).unwrap(),
                time_style: Some(Style::Full),
                numbering_system: jillclimb_date_style::NumberingSystem::Mathbold,
                ..Settings::default()
            },
            Mode::Constructor,
        )
        .unwrap();
        let fresh = ObjectKind::DateTimeFormat {
            locale,
            options,
            bound: None,
        };
        let formatter = heap.create_object(&host, &mut budget, fresh, None).unwrap();
        let other = heap.create_object(&host, &mut budget, fresh, None).unwrap();
        let callable = ObjectKind::FormatFunction(formatter);
        let function = heap
            .format_binding(&host, &mut budget, formatter, None)
            .unwrap()
            .commit()
            .unwrap();
        let cached = ObjectKind::DateTimeFormat {
            locale,
            options,
            bound: Some(function),
        };
        assert_eq!(heap.kind(formatter).unwrap(), cached);
        let (saved, checkpoint) = Packet::capture(&host, &budget, &heap);
        drop(heap);

        let mut data = saved.clone();
        let (mut input, mut restored) =
            Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
        let heap = finish(Heap::read_snapshot(&host, &mut restored, &mut input)).unwrap();
        input.finish().unwrap();
        assert_eq!(heap.kind(formatter).unwrap(), cached);
        assert_eq!(heap.kind(function).unwrap(), callable);
        assert_eq!(heap.kind(other).unwrap(), fresh);
        assert_eq!(Packet::capture(&host, &restored, &heap).0.0, saved.0);
        drop(heap);

        let start = saved.0.iter().position(|a| *a == Atom::U8(24)).unwrap();
        let function_tag = saved.0.iter().position(|a| *a == Atom::U8(25)).unwrap();
        let digit = saved
            .0
            .iter()
            .position(|a| *a == Atom::U16(u16::from(b'2')))
            .unwrap();
        for (index, replacement) in [
            (digit, Atom::U16(u16::from(b'1'))), // locale disagrees with h12
            (start + 1, Atom::U32(function.index())),
            (start + 3, Atom::U32(other.index())),
            (start + 6, Atom::U16(1440)), // offset outside ±23:59
            (start + 7, Atom::U8(4)),     // invalid fraction
            (start + 7, Atom::U8(1)),     // component conflicts with style
            (start + 8, Atom::U8(255)),   // oversized field
            (start + 9, Atom::U8(b'G')),  // noncanonical calendar
            (function_tag + 1, Atom::U32(other.index())),
            (function_tag + 1, Atom::U32(function.index())),
        ] {
            let mut data = saved.clone();
            data.0[index] = replacement;
            let (mut input, mut staging) =
                Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
            assert!(matches!(
                finish(Heap::read_snapshot(&host, &mut staging, &mut input)),
                Err(SnapshotError::Invalid)
            ));
            assert_eq!(staging.used(Resource::MemoryBytes), 0);
            assert_eq!(host.live.load(Relaxed), 0);
        }
    }
}

/// A formatter's captured locale must agree with its options even before
/// the first access to its bound function.
#[test]
fn formatter_capture() {
    use jillclimb_date_style::{Mode, Options, Settings};

    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 4, 4)).unwrap();
        let en = heap.intern_str(&host, &mut budget, "en").unwrap();
        let de = heap.intern_str(&host, &mut budget, "de").unwrap();
        let formatters = |locale| {
            [
                ObjectKind::DateTimeFormat {
                    locale,
                    options: Options::resolve(Settings::default(), Mode::Constructor).unwrap(),
                    bound: None,
                },
                ObjectKind::NumberFormat {
                    locale,
                    options: jillclimb_number_style::Options::default(),
                    bound: None,
                },
            ]
        };
        // Temporary rendering settings have no snapshot representation.
        let temporary = ObjectKind::DateTimeFormat {
            locale: en,
            options: Options::resolve(Settings::default(), Mode::Date).unwrap(),
            bound: None,
        };
        assert_eq!(
            heap.create_object(&host, &mut budget, temporary, None),
            Err(Fault::InvalidState)
        );
        for (valid, invalid) in formatters(en).into_iter().zip(formatters(de)) {
            let slots = heap.slot_count().unwrap();
            let live = budget.used(Resource::MemoryBytes);
            assert_eq!(
                heap.create_object(&host, &mut budget, invalid, None),
                Err(Fault::InvalidState)
            );
            assert_eq!(heap.slot_count().unwrap(), slots);
            assert_eq!(budget.used(Resource::MemoryBytes), live);
            let id = heap.create_object(&host, &mut budget, valid, None).unwrap();
            assert_eq!(
                heap.replace_kind(&host, &mut budget, id, invalid),
                Err(Fault::InvalidState)
            );
            assert_eq!(
                heap.replace_kind(&host, &mut budget, id, ObjectKind::Ordinary),
                Err(Fault::InvalidState)
            );
            let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
            let (mut input, mut restored) =
                Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
            let copy = finish(Heap::read_snapshot(&host, &mut restored, &mut input)).unwrap();
            input.finish().unwrap();
            assert_eq!(copy.kind(id), Ok(valid));
        }
    }
}

/// Number formatter locale keywords must agree with the system in use.
/// Cached functions can point only to their own formatter.
#[test]
fn number_formatter_links() {
    use jillclimb_number_style::{Locale, Options};
    use jillclimb_numbering_system::System;

    let object = |kind| Record::Object {
        realm: jillclimb_value::RealmId::PRIMARY,
        kind,
        prototype: None,
        extensible: true,
    };
    let image = |locale, text: &str, system, bound, target, valid| {
        let units: Vec<u16> = text.encode_utf16().collect();
        check_image(
            &[
                Record::String {
                    end: units.len().try_into().unwrap(),
                },
                object(ObjectKind::NumberFormat {
                    locale: StringId::new(0),
                    options: Options {
                        locale,
                        system,
                        ..Options::default()
                    },
                    bound,
                }),
                object(ObjectKind::FormatFunction(ObjectId::new(target))),
            ],
            &units,
            valid,
        );
    };
    let bound = Some(ObjectId::new(2));
    for &locale in Locale::ALL {
        for name in jillclimb_numbering_system::available() {
            let units: Vec<_> = name.encode_utf16().collect();
            let system = System::parse(&units).unwrap();
            let extended = format!("{}-u-nu-{name}", locale.name());
            image(locale, &extended, system, bound, 1, true);
            image(locale, locale.name(), system, bound, 1, true);
            if locale != Locale::English {
                image(locale, system.locale(), system, bound, 1, false);
                image(Locale::English, &extended, system, bound, 1, false);
            }
        }
    }
    for bad in [
        "en-u-nu-arab",
        "en-u-nu-LATN",
        "EN",
        "en-US",
        "en-u-nu-latn-x-a",
    ] {
        image(Locale::English, bad, System::Latn, bound, 1, false);
    }
    image(Locale::English, "en", System::Latn, None, 1, false);
    image(
        Locale::English,
        "en",
        System::Latn,
        Some(ObjectId::new(1)),
        1,
        false,
    );
    image(Locale::English, "en", System::Latn, bound, 2, false);
}

async fn list_output(
    op: ListOp,
    host: &Provider,
    budget: &mut Budget,
    heap: &mut Heap<Provider>,
    resume: jillclimb_locale_array::Resume,
    tag: Value,
    tags: &mut [Value],
) -> Result<Value, Fault<ParseBoolError>> {
    use jillclimb_call::{BuiltinStep, CallStep, WorkStep};
    use jillclimb_list_format::{Output, render, resolved};
    let format = jillclimb_list_style::Format::default();
    match op {
        ListOp::Locale => {
            let result =
                pin!(resume.resume(host, budget, heap, tags, Ok(Value::Undefined))).await?;
            let WorkStep::Run(CallStep::Complete(BuiltinStep::Return(value))) = result else {
                panic!("{result:?}")
            };
            Ok(value)
        }
        ListOp::Text => {
            pin!(render(
                host,
                budget,
                heap,
                format,
                Output::Text,
                &[tag, tag]
            ))
            .await
        }
        ListOp::Parts => {
            pin!(render(
                host,
                budget,
                heap,
                format,
                Output::Parts,
                &[tag, tag]
            ))
            .await
        }
        ListOp::Options => pin!(resolved(host, budget, heap, format)).await,
    }
}

/// Interrupt both list services at each output reservation. A typed
/// failure or dropped future leaves no partial result or pending request.
#[test]
fn interrupted_list_growth() {
    use jillclimb_call::{Call, WorkStep};
    use jillclimb_locale_array::Service;
    for policy in [Policy::default(), Policy::permissive()] {
        for op in [ListOp::Locale, ListOp::Text, ListOp::Parts, ListOp::Options] {
            for strings in [true, false] {
                for (request, cancel) in [
                    (Request::Refuse, false),
                    (Request::Short, false),
                    (Request::Long, false),
                    (Request::Delay, false),
                    (Request::Delay, true),
                ] {
                    let host = Provider::default();
                    let mut budget = Budget::new(&policy);
                    let mut heap = Heap::new();
                    let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
                    finish(heap.reserve(&host, &mut budget, roots + 3, 5)).unwrap();
                    heap.initialize_roots(&host, &mut budget).unwrap();
                    let proto = heap
                        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
                        .unwrap();
                    heap.install_intrinsic(Intrinsic::ObjectPrototype, proto)
                        .unwrap();
                    let array = heap
                        .create_object(
                            &host,
                            &mut budget,
                            ObjectKind::Array {
                                length: 0,
                                writable: true,
                            },
                            Some(proto),
                        )
                        .unwrap();
                    heap.install_intrinsic(Intrinsic::ArrayPrototype, array)
                        .unwrap();
                    let id = heap.intern_str(&host, &mut budget, "IW-il").unwrap();
                    let tag = Value::String(id);
                    let call = Call {
                        args: &[tag],
                        receiver: Value::Null,
                        new_target: None,
                    };
                    let start =
                        finish(Service::Canonical.begin(&host, &mut budget, &mut heap, call))
                            .unwrap();
                    let WorkStep::Prepare { slots: 1, resume } = start else {
                        panic!("{start:?}")
                    };
                    let mut tags = [Value::Null];
                    let slots = heap.slot_count().unwrap();
                    let bytes = budget.used(Resource::MemoryBytes);
                    let target = if strings { &host.units } else { &host.slots };
                    *target.lock().unwrap() = request;
                    {
                        let mut run = pin!(list_output(
                            op,
                            &host,
                            &mut budget,
                            &mut heap,
                            resume,
                            tag,
                            &mut tags
                        ));
                        let mut cx = Context::from_waker(Waker::noop());
                        let poll = run.as_mut().poll(&mut cx);
                        match request {
                            Request::Refuse => {
                                assert!(matches!(poll, Poll::Ready(Err(Fault::Host(_)))))
                            }
                            Request::Short | Request::Long => {
                                assert!(matches!(poll, Poll::Ready(Err(Fault::Capacity))))
                            }
                            Request::Delay => {
                                assert!(poll.is_pending());
                                assert_eq!(host.live.load(Relaxed), if strings { 4 } else { 3 });
                                if cancel {
                                    host.cancelled.store(true, Relaxed);
                                    assert!(matches!(
                                        run.poll(&mut cx),
                                        Poll::Ready(Err(Fault::Cancelled))
                                    ));
                                    host.cancelled.store(false, Relaxed);
                                }
                            }
                            Request::Ready => unreachable!(),
                        }
                    }
                    *target.lock().unwrap() = Request::Ready;
                    assert_eq!(tags, [Value::Null]);
                    assert_eq!(host.live.load(Relaxed), 2);
                    assert_eq!(heap.slot_count().unwrap(), slots);
                    assert_eq!(heap.string(id).unwrap(), b"IW-il".map(u16::from));
                    assert_eq!(budget.used(Resource::MemoryBytes), bytes);
                    let result = finish(list_output(
                        op,
                        &host,
                        &mut budget,
                        &mut heap,
                        resume,
                        tag,
                        &mut tags,
                    ));
                    if cancel {
                        assert_eq!(result, Err(Fault::Cancelled));
                    } else {
                        result.unwrap();
                    }
                    drop(heap);
                    assert_eq!(host.live.load(Relaxed), 0);
                }
            }
        }
    }
}

/// English keeps its two tokens. Every named formatter round-trips
/// and rejects malformed tokens without retaining staged heap storage.
#[test]
fn restored_list_options() {
    for &locale in jillclimb_list_style::Locale::ALL {
        list_options(locale);
    }
}

fn list_options(locale: jillclimb_list_style::Locale) {
    use jillclimb_list_style::{Format, Locale, Style, Type};

    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        for kind in [Type::Conjunction, Type::Disjunction, Type::Unit] {
            for style in [Style::Long, Style::Short, Style::Narrow] {
                let mut budget = Budget::new(&policy);
                let mut heap = Heap::new();
                finish(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
                let slot = ObjectKind::ListFormat(Format::new(kind, style).with_locale(locale));
                let object = heap.create_object(&host, &mut budget, slot, None).unwrap();
                let (saved, checkpoint) = Packet::capture(&host, &budget, &heap);
                drop(heap);
                let mut data = saved.clone();
                let (mut input, mut resumed) =
                    Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
                let heap = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
                input.finish().unwrap();
                assert_eq!(heap.kind(object).unwrap(), slot);
                assert_eq!(Packet::capture(&host, &resumed, &heap).0.0, saved.0);
                drop(heap);
                let start = saved.0.iter().position(|a| *a == Atom::U8(78)).unwrap();
                let mut expected = if locale == Locale::English {
                    vec![kind.tag()]
                } else {
                    let mut named = vec![
                        0x80 | kind.tag(),
                        2,
                        u8::try_from(locale.name().len()).unwrap(),
                    ];
                    named.extend(locale.name().bytes());
                    named
                };
                expected.push(style.tag());
                assert!(
                    saved
                        .0
                        .iter()
                        .skip(start + 1)
                        .take(expected.len())
                        .copied()
                        .eq(expected.iter().copied().map(Atom::U8))
                );
                let reject = |mut invalid: Packet, error| {
                    let (mut input, mut staging) =
                        Decoder::new(&host, &mut invalid, &checkpoint, &policy, 1).unwrap();
                    let result = finish(Heap::read_snapshot(&host, &mut staging, &mut input));
                    assert_eq!(result.err(), Some(error));
                    assert_eq!(staging.used(Resource::MemoryBytes), 0);
                    assert_eq!(host.live.load(Relaxed), 0);
                };
                for i in [start + 1, start + expected.len()] {
                    for value in [Atom::U8(3), Atom::U8(0x83), Atom::U8(255), Atom::U16(0)] {
                        let mut invalid = saved.clone();
                        invalid.0[i] = value;
                        let error = if i + 1 == saved.0.len() && matches!(value, Atom::U16(_)) {
                            SnapshotError::Incomplete
                        } else if matches!(value, Atom::U16(_)) {
                            SnapshotError::Record(SnapshotRecordError::FieldType)
                        } else {
                            SnapshotError::Invalid
                        };
                        reject(invalid, error);
                    }
                }
                if locale != Locale::English {
                    for (offset, value) in [(2, 1), (3, 0), (3, 255), (4, 255), (4, b'E')] {
                        let mut invalid = saved.clone();
                        invalid.0[start + offset] = Atom::U8(value);
                        reject(invalid, SnapshotError::Invalid);
                    }
                    let mut named_english = saved.clone();
                    named_english.0[start + 3] = Atom::U8(2);
                    named_english.0[start + 4] = Atom::U8(b'e');
                    named_english.0[start + 5] = Atom::U8(b'n');
                    reject(named_english, SnapshotError::Invalid);
                    let mut unknown = saved.clone();
                    unknown.0[start + 2] = Atom::U8(0);
                    reject(unknown, SnapshotError::Version);
                }
            }
        }
    }
}

/// Each option variant round-trips through stable fields. Reject malformed
/// payloads even when no quotas are active and release all staged storage.
#[test]
fn restored_number_options() {
    for &locale in jillclimb_number_style::Locale::ALL {
        number_options(locale);
    }
}

fn number_options(resolved: jillclimb_number_style::Locale) {
    use jillclimb_number_style::{
        CompactDisplay, CurrencyDisplay, CurrencySign, DigitOptions, Grouping, Notation, Options,
        Precision, Range, RoundingMode, Sign, Style, TrailingZero, UnitDisplay,
    };
    use jillclimb_number_unit::{Currency, Unit};

    let currency = Style::Currency {
        code: Currency::parse(&b"EUR".map(u16::from)).unwrap(),
        display: CurrencyDisplay::NarrowSymbol,
        sign: CurrencySign::Accounting,
    };
    let unit = Style::Unit {
        unit: Unit::parse(&b"mile-scandinavian-per-mile-scandinavian".map(u16::from)).unwrap(),
        display: UnitDisplay::Long,
    };
    let significant = Range { min: 1, max: 21 };
    let fraction = Range { min: 100, max: 100 };
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        for (style, precision, increment) in [
            (Style::Decimal, Precision::Fraction(fraction), 5000),
            (Style::Percent, Precision::Significant(significant), 1),
            (
                currency,
                Precision::More {
                    fraction,
                    significant,
                },
                1,
            ),
            (
                unit,
                Precision::Less {
                    fraction,
                    significant,
                },
                1,
            ),
        ] {
            let mut budget = Budget::new(&policy);
            let mut heap = Heap::new();
            let name = resolved.name();
            finish(heap.reserve(&host, &mut budget, 2, name.len())).unwrap();
            let locale = heap.intern_str(&host, &mut budget, name).unwrap();
            let options = Options {
                locale: resolved,
                style,
                notation: Notation::Compact(CompactDisplay::Long),
                digits: DigitOptions::new(21, precision, increment).unwrap(),
                mode: RoundingMode::HalfEven,
                sign: Sign::Negative,
                grouping: Grouping::Off,
                trailing: TrailingZero::StripIfInteger,
                ..Options::default()
            };
            let kind = ObjectKind::NumberFormat {
                locale,
                options,
                bound: None,
            };
            let object = heap.create_object(&host, &mut budget, kind, None).unwrap();
            let (saved, checkpoint) = Packet::capture(&host, &budget, &heap);
            drop(heap);

            let mut data = saved.clone();
            let (mut input, mut resumed) =
                Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
            let heap = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
            input.finish().unwrap();
            assert_eq!(heap.kind(object).unwrap(), kind);
            assert_eq!(Packet::capture(&host, &resumed, &heap).0.0, saved.0);
            drop(heap);

            let start = saved.0.iter().position(|a| *a == Atom::U8(26)).unwrap();
            assert_eq!(
                saved.0[start + 3],
                Atom::U8(if name == "en" { 1 } else { 2 })
            );
            let reject = |mut data: Packet, expected| {
                let (mut input, mut staging) =
                    Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
                assert_eq!(
                    finish(Heap::read_snapshot(&host, &mut staging, &mut input)).err(),
                    Some(expected)
                );
                assert_eq!(staging.used(Resource::MemoryBytes), 0);
                assert_eq!(host.live.load(Relaxed), 0);
            };
            for i in start + 1..saved.0.len() {
                let mut truncated = saved.clone();
                truncated.0.truncate(i);
                reject(truncated, SnapshotError::Incomplete);
                let mut invalid = saved.clone();
                invalid.0[i] = match saved.0[i] {
                    Atom::U8(_) => Atom::U8(u8::MAX),
                    Atom::U16(_) => Atom::U16(u16::MAX),
                    _ => Atom::U32(u32::MAX),
                };
                let expected = match i - start {
                    2 => SnapshotError::Record(SnapshotRecordError::Flag),
                    3 => SnapshotError::Version,
                    _ => SnapshotError::Invalid,
                };
                reject(invalid, expected);
            }
            for (i, field) in saved.0.iter().enumerate().skip(start) {
                let replacement = match field {
                    Atom::U8(b'l') => Atom::U8(b'L'),
                    Atom::U8(b'E') => Atom::U8(b'e'),
                    Atom::U16(1) => Atom::U16(2), // requires fixed fraction precision
                    _ => continue,
                };
                let mut noncanonical = saved.clone();
                noncanonical.0[i] = replacement;
                reject(noncanonical, SnapshotError::Invalid);
            }
        }
    }
}

/// Plural slots round-trip with both active precisions. Unsupported
/// tags, invalid bounds and incompatible increments release staging.
#[test]
fn restored_plural_options() {
    for locale in [
        jillclimb_number_style::PluralLocale::ENGLISH,
        jillclimb_number_style::PluralLocale::lookup(&b"pt-PT".map(u16::from)).unwrap(),
    ] {
        plural_options(locale);
    }
}

fn plural_options(locale: jillclimb_number_style::PluralLocale) {
    use jillclimb_number_style::{
        CompactDisplay, DigitOptions, Notation, PluralKind, PluralOptions, Precision, Range,
        RoundingMode, TrailingZero,
    };
    let precision = Precision::More {
        fraction: Range { min: 2, max: 100 },
        significant: Range { min: 1, max: 21 },
    };
    let kind = ObjectKind::PluralRules(PluralOptions {
        locale,
        kind: PluralKind::Ordinal,
        notation: Notation::Compact(CompactDisplay::Long),
        mode: RoundingMode::HalfFloor,
        trailing: TrailingZero::StripIfInteger,
        digits: DigitOptions::new(21, precision, 1).unwrap(),
    });
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
        let id = heap.create_object(&host, &mut budget, kind, None).unwrap();
        let (saved, checkpoint) = Packet::capture(&host, &budget, &heap);
        drop(heap);
        let mut data = saved.clone();
        let (mut input, mut resumed) =
            Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
        let heap = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
        input.finish().unwrap();
        assert_eq!(heap.kind(id).unwrap(), kind);
        assert_eq!(Packet::capture(&host, &resumed, &heap).0.0, saved.0);
        drop(heap);

        let tag = saved.0.iter().position(|a| *a == Atom::U8(74)).unwrap();
        assert_eq!(
            saved.0[tag + 1],
            Atom::U8(if locale.name() == "en" { 1 } else { 2 })
        );
        for i in tag + 1..saved.0.len() {
            let mut invalid = saved.clone();
            invalid.0[i] = if matches!(saved.0[i], Atom::U16(_)) {
                Atom::U16(2)
            } else {
                Atom::U8(u8::MAX)
            };
            let (mut input, mut staging) =
                Decoder::new(&host, &mut invalid, &checkpoint, &policy, 1).unwrap();
            assert!(matches!(
                finish(Heap::read_snapshot(&host, &mut staging, &mut input)),
                Err(SnapshotError::Invalid | SnapshotError::Version)
            ));
            assert_eq!(staging.used(Resource::MemoryBytes), 0);
            assert_eq!(host.live.load(Relaxed), 0);
        }
    }
}

/// Only a fresh object may capture a canonical Locale tag. Failed and
/// cancelled publications retire both staged slots.
#[test]
fn live_locale_tags() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 3, 2)).unwrap();
        let shell = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        for text in ["EN", "iw", "e-", "en"] {
            let mut batch = heap.batch();
            let tag = batch.intern_str(&host, &mut budget, text).unwrap();
            host.cancel_on_write.store(text == "en", Relaxed);
            let result = batch.commit_locale(&host, &mut budget, tag, None);
            if text == "en" {
                assert!(matches!(result, Err(Fault::Cancelled)));
            } else {
                assert!(matches!(result, Err(Fault::InvalidState)));
            }
            assert_eq!(heap.slot_count().unwrap(), 1);
            host.cancelled.store(false, Relaxed);
        }
        assert_eq!(budget.check(&host), Err(Fault::Cancelled));
        let mut budget = Budget::new(&policy);
        let mut heap = finish(heap.duplicate(&host, &mut budget)).unwrap();
        let tag = heap.intern_str(&host, &mut budget, "en").unwrap();
        let kind = ObjectKind::Locale(tag);
        assert!(matches!(
            heap.create_object(&host, &mut budget, kind, None),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            heap.replace_kind(&host, &mut budget, shell, kind),
            Err(Fault::InvalidState)
        ));
        let locale = heap
            .batch()
            .commit_locale(&host, &mut budget, tag, None)
            .unwrap();
        assert!(matches!(
            heap.replace_kind(&host, &mut budget, locale, ObjectKind::Ordinary),
            Err(Fault::InvalidState)
        ));
        let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
        let (mut input, mut resumed) =
            Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
        let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
        input.finish().unwrap();
        assert_eq!(restored.kind(locale).unwrap(), kind);
    }
}

/// A Locale retains a canonical string handle. Reject wrong slot kinds,
/// malformed spelling and noncanonical locale tags.
#[test]
fn restored_locale() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let name = "zh-Hant-TW-u-ca-gregory-kn";
        finish(heap.reserve(&host, &mut budget, 2, name.len())).unwrap();
        let tag = heap.intern_str(&host, &mut budget, name).unwrap();
        let kind = ObjectKind::Locale(tag);
        let object = heap
            .batch()
            .commit_locale(&host, &mut budget, tag, None)
            .unwrap();
        let (saved, checkpoint) = Packet::capture(&host, &budget, &heap);
        drop(heap);

        let mut data = saved.clone();
        let (mut input, mut resumed) =
            Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
        let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
        input.finish().unwrap();
        assert_eq!(restored.kind(object).unwrap(), kind);
        assert_eq!(Packet::capture(&host, &resumed, &restored).0.0, saved.0);
        drop(restored);

        for bad in [
            Atom::U16(0xd800),
            Atom::U16(0x5a),
            Atom::U32(object.index()),
        ] {
            let mut data = saved.clone();
            if matches!(bad, Atom::U16(_)) {
                *data
                    .0
                    .iter_mut()
                    .find(|v| matches!(v, Atom::U16(_)))
                    .unwrap() = bad;
            } else {
                *data.0.back_mut().unwrap() = bad;
            }
            let (mut input, mut staging) =
                Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
            assert!(matches!(
                finish(Heap::read_snapshot(&host, &mut staging, &mut input)),
                Err(SnapshotError::Invalid)
            ));
            assert_eq!(staging.used(Resource::MemoryBytes), 0);
            assert_eq!(host.live.load(Relaxed), 0);
        }
    }
}

/// A standalone heap cannot verify the pattern. Even when a caller links
/// it, the object must own the permanent, non-enumerable index property.
#[test]
fn regexp_last_index() {
    let policy = Policy::permissive();
    for (name, configurable, enumerable, writable, valid) in [
        ("lastIndex", false, false, true, true),
        ("lastIndex", false, false, false, true),
        ("lastIndex", false, true, true, false),
        ("lastIndex", true, false, true, false),
        ("lastindex", false, false, true, false),
    ] {
        let host = Provider::default();
        let mut live = Budget::new(&policy);
        let units = "a+yg"
            .encode_utf16()
            .chain(name.encode_utf16())
            .collect::<Vec<_>>();
        let object = ObjectId::new(3);
        let rows = [
            Record::String { end: 2 },
            Record::String { end: 4 },
            Record::String {
                end: units.len().try_into().unwrap(),
            },
            Record::Object {
                realm: jillclimb_value::RealmId::PRIMARY,
                kind: ObjectKind::RegExp {
                    source: StringId::new(0),
                    flags: StringId::new(1),
                    legacy: true,
                },
                prototype: None,
                extensible: true,
            },
            Record::Property {
                owner: object,
                key: PropertyKey::String(StringId::new(2)),
                descriptor: Some(Descriptor {
                    configurable,
                    enumerable,
                    kind: Kind::Data {
                        writable,
                        value: Value::Object(object),
                    },
                }),
            },
        ];
        live.charge(
            &host,
            Resource::MemoryBytes,
            rows.len() * size_of::<HeapSlot>() + size_of_val(units.as_slice()),
        )
        .unwrap();
        let (records, checkpoint) = encode_heap_records(&host, &live, &rows, &units);
        for linked in [false, true] {
            let mut tape = records.clone();
            let (mut input, mut budget) =
                Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
            let result = if linked {
                finish(Heap::stage_snapshot(
                    &host,
                    &mut budget,
                    &mut input,
                    |kind| Ok(matches!(kind, ObjectKind::RegExp { .. })),
                ))
            } else {
                finish(Heap::read_snapshot(&host, &mut budget, &mut input))
            };
            if linked && valid {
                let heap = result.unwrap();
                input.finish().unwrap();
                assert_eq!(Packet::capture(&host, &budget, &heap).0.0, records.0);
            } else {
                assert!(matches!(result, Err(SnapshotError::Invalid)));
                assert_eq!(budget.used(Resource::MemoryBytes), 0);
            }
            assert_eq!(host.live.load(Relaxed), 0);
        }
    }
}

/// Copying matcher slots cannot create an object without its permanent
/// property. A failed publication leaves both owners usable after restore.
#[test]
fn matcher_brand_is_fixed() {
    let policy = Policy::permissive();
    let host = Provider::default();
    let mut live = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut live, 6, 22)).unwrap();
    let source = heap.intern_str(&host, &mut live, "a+").unwrap();
    let flags = heap.intern_str(&host, &mut live, "yg").unwrap();
    let ordinary = heap
        .create_object(&host, &mut live, ObjectKind::Ordinary, None)
        .unwrap();
    let matcher = heap
        .batch()
        .commit_matcher(&host, &mut live, None, source, flags, true)
        .unwrap();
    let kind = heap.kind(matcher).unwrap();
    assert_eq!(
        heap.create_object(&host, &mut live, kind, None),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.replace_kind(&host, &mut live, ordinary, kind),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.batch()
            .commit_kind(&host, &mut live, matcher, ObjectKind::Ordinary),
        Err(Fault::InvalidState)
    );
    let (mut tape, checkpoint) = Packet::capture(&host, &live, &heap);
    let (mut input, mut budget) = Decoder::new(&host, &mut tape, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::stage_snapshot(
        &host,
        &mut budget,
        &mut input,
        |kind| Ok(matches!(kind, ObjectKind::RegExp { .. })),
    ))
    .unwrap();
    input.reconcile(&budget).unwrap();
    input.finish().unwrap();
    assert_eq!(restored.kind(ordinary).unwrap(), ObjectKind::Ordinary);
    assert_eq!(restored.kind(matcher).unwrap(), kind);
}

/// A species matcher may be an ordinary object. Its identity and the
/// subject must predate the iterator even when it is exhausted.
#[test]
fn regexp_iterator_identities() {
    let object = |kind| Record::Object {
        realm: jillclimb_value::RealmId::PRIMARY,
        kind,
        prototype: None,
        extensible: true,
    };
    let image = |matcher, subject, valid| {
        let records = [
            object(ObjectKind::Ordinary),
            Record::String { end: 2 },
            object(ObjectKind::RegExpStringIterator {
                regexp: ObjectId::new(matcher),
                input: StringId::new(subject),
                global: true,
                unicode: true,
                done: true,
            }),
            object(ObjectKind::Ordinary),
            Record::String { end: 4 },
        ];
        check_image(&records, &[0xd834, 0xdd1e, 65, 66], valid);
    };
    image(0, 1, true);
    for matcher in [1, 2, 3, u32::MAX] {
        image(matcher, 1, false);
    }
    for subject in [0, 2, 4, u32::MAX] {
        image(0, subject, false);
    }
}

/// A live iterator cannot acquire a later matcher or replay a finished capture.
#[test]
fn regexp_iterator_capture() {
    let policy = Policy::default();
    let host = Provider::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
    let input = heap.intern(&host, &mut budget, &[0xd800]).unwrap();
    let first = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let capture = |regexp, input| jillclimb_heap::RegExpIteration {
        regexp,
        input,
        global: false,
        unicode: true,
    };
    for invalid in [
        capture(ObjectId::new(1), input),
        capture(first, StringId::new(first.index())),
    ] {
        assert_eq!(
            heap.create_regexp_iterator(&host, &mut budget, invalid, None),
            Err(Fault::InvalidState)
        );
    }
    let id = heap
        .create_regexp_iterator(&host, &mut budget, capture(first, input), None)
        .unwrap();
    let active = heap.kind(id).unwrap();
    let later = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let replacement = ObjectKind::RegExpStringIterator {
        regexp: later,
        input,
        global: false,
        unicode: true,
        done: false,
    };
    assert_eq!(
        heap.replace_kind(&host, &mut budget, id, replacement),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.replace_kind(&host, &mut budget, later, active),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.create_object(&host, &mut budget, active, None),
        Err(Fault::InvalidState)
    );
    assert_eq!(heap.kind(id).unwrap(), active);
    heap.batch()
        .commit_regexp(&host, &mut budget, None, None, Some(id))
        .unwrap();
    assert_eq!(
        heap.replace_kind(&host, &mut budget, id, active),
        Err(Fault::InvalidState)
    );
    let (mut stream, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut reader, mut resumed) =
        Decoder::new(&host, &mut stream, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut reader)).unwrap();
    reader.finish().unwrap();
    assert!(matches!(restored.kind(id).unwrap(),
        ObjectKind::RegExpStringIterator { regexp, done: true, .. } if regexp == first));
}

/// Aliases to a species matcher and a virtual lone-surrogate subject
/// survive restore. Each of the three serialized flags must be Boolean.
#[test]
fn regexp_iterator_flags() {
    let policy = Policy::default();
    let host = Provider::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
    let input = heap.intern(&host, &mut budget, &[0xdc00]).unwrap();
    let regexp = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    for done in [false, true] {
        let capture = jillclimb_heap::RegExpIteration {
            regexp,
            input,
            global: !done,
            unicode: true,
        };
        let iter = heap
            .create_regexp_iterator(&host, &mut budget, capture, None)
            .unwrap();
        if done {
            heap.batch()
                .commit_regexp(&host, &mut budget, None, None, Some(iter))
                .unwrap();
        }
    }
    let (data, checkpoint) = Packet::capture(&host, &budget, &heap);
    let mut stream = data.clone();
    let (mut reader, mut resumed) =
        Decoder::new(&host, &mut stream, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut reader)).unwrap();
    reader.finish().unwrap();
    for index in 1..3 {
        assert_eq!(
            heap.object_at(index).unwrap(),
            restored.object_at(index).unwrap()
        );
    }
    assert_eq!(restored.string(input).unwrap(), [0xdc00]);
    for relative in 1..=3 {
        let mut bad = data.clone();
        let index = bad.0.len() - relative;
        bad.0[index] = Atom::U8(2);
        let (mut reader, mut resumed) =
            Decoder::new(&host, &mut bad, &checkpoint, &policy, 1).unwrap();
        let live = host.live.load(Relaxed);
        let result = finish(Heap::read_snapshot(&host, &mut resumed, &mut reader));
        assert!(matches!(
            result,
            Err(SnapshotError::Record(SnapshotRecordError::Flag))
        ));
        assert_eq!(resumed.used(Resource::MemoryBytes), 0);
        assert_eq!(host.live.load(Relaxed), live);
    }
}

/// Joint input slots are private and contiguous. Restore checks capture
/// order, key uniqueness, liveness and the one permitted lazy forward link.
#[test]
fn joint_iterator_images() {
    let first = ObjectId::new(0);
    let object = |kind| Record::Object {
        realm: jillclimb_value::RealmId::PRIMARY,
        kind,
        prototype: None,
        extensible: true,
    };
    let method = || object(ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call)));
    let owner = |state, kind, count| {
        object(ObjectKind::JointIterator(JointIterator {
            state,
            kind,
            count,
        }))
    };
    let zip = JointKind::Zip(ZipMode::Longest);
    let keyed = JointKind::Keyed(ZipMode::Shortest);
    let start = GeneratorState::SuspendedStart;
    let pause = GeneratorState::SuspendedYield;
    let live = JointItem {
        object: first,
        method: Some(first),
        key: None,
        padding: Value::Undefined,
        done: false,
    };
    let item = Record::JointItem;
    let finished = JointItem { done: true, ..live };
    let named = JointItem {
        key: Some(PropertyKey::String(StringId::new(1))),
        ..live
    };
    check_image(
        &[method(), owner(pause, zip, 2), item(finished), item(live)],
        &[],
        true,
    );
    check_image(
        &[
            method(),
            owner(start, zip, 1),
            item(JointItem {
                method: None,
                ..live
            }),
        ],
        &[],
        true,
    );
    for (index, target, next, valid) in [
        (0, 3, Some(first), true),
        (1, 3, Some(first), false),
        (0, 2, Some(first), false),
        (0, 3, None, false),
        (0, 3, Some(ObjectId::new(3)), false),
    ] {
        let kind = JointKind::Concat(Some(ActiveIterator {
            index,
            iterator: ObjectId::new(target),
            next: next.unwrap_or(ObjectId::new(u32::MAX)),
        }));
        check_edited_image(
            &[
                method(),
                owner(pause, kind, 1),
                item(live),
                object(ObjectKind::Ordinary),
            ],
            &[],
            valid,
            |packet| {
                // Only the wire format can express an absent active method.
                if next.is_none() {
                    let i = packet
                        .0
                        .iter()
                        .position(|atom| matches!(atom, Atom::U32(u32::MAX)))
                        .unwrap();
                    assert!(matches!(packet.0[i - 1], Atom::U8(1)));
                    packet.0[i - 1] = Atom::U8(0);
                    packet.0.remove(i);
                }
            },
        );
    }
    for records in [
        vec![method(), item(live)],
        vec![method(), owner(start, zip, u32::MAX)],
        vec![method(), owner(start, zip, 1), owner(start, zip, 0)],
        vec![method(), owner(start, zip, 1), item(finished)],
        vec![method(), owner(pause, zip, 1), item(finished)],
        vec![method(), owner(start, keyed, 1), item(live)],
        vec![
            method(),
            Record::String { end: 0 },
            owner(start, keyed, 2),
            item(named),
            item(named),
        ],
        vec![
            method(),
            owner(start, zip, 1),
            item(JointItem {
                object: ObjectId::new(1),
                ..live
            }),
        ],
        vec![
            method(),
            owner(start, zip, 1),
            item(JointItem {
                padding: Value::BigInt(BigIntId::ZERO),
                ..live
            }),
        ],
        vec![
            method(),
            owner(start, JointKind::Concat(None), 1),
            item(JointItem {
                method: None,
                ..live
            }),
        ],
    ] {
        check_image(&records, &[], false);
    }
}

/// Invalid later captures roll back the whole helper even with quotas
/// disabled. Private slots stay inaccessible to guest object handles.
#[test]
fn joint_iterator_publication() {
    let host = Provider::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = finish(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
        finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
        let cursor = heap.slot_count().unwrap();
        let source = JointItem {
            object: heap.intrinsic(Intrinsic::ObjectPrototype).unwrap(),
            method: None,
            key: None,
            padding: Value::Undefined,
            done: false,
        };
        let kind = JointKind::Zip(ZipMode::Shortest);
        let failed = finish(
            heap.create_joint_iterator(&host, &mut budget, kind, 2, |i| {
                Ok(if i == 0 {
                    source
                } else {
                    JointItem {
                        object: ObjectId::new(cursor),
                        ..source
                    }
                })
            }),
        );
        assert_eq!(failed, Err(Fault::InvalidState));
        assert_eq!(heap.slot_count().unwrap(), cursor);
        let id = finish(heap.create_joint_iterator(&host, &mut budget, kind, 2, |_| Ok(source)))
            .unwrap();
        assert_eq!(id.index(), cursor);
        assert_eq!(heap.joint_item(id, 1).unwrap().object, source.object);
        assert_eq!(heap.joint_item(id, 2).unwrap_err(), Fault::InvalidState);
        assert_eq!(
            heap.kind(ObjectId::new(cursor + 1)).unwrap_err(),
            Fault::InvalidState
        );
        assert_eq!(
            heap.finish_joint_item(&host, &mut budget, id, 0)
                .unwrap_err(),
            Fault::InvalidState
        );
    }
}

/// Extending one helper must never authorize finishing the next helper's input.
#[test]
fn joint_capture_owner() {
    let policy = Policy::permissive();
    let host = Provider::default();
    let mut budget = Budget::new(&policy);
    let mut heap = finish(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
    finish(heap.reserve(&host, &mut budget, 4, 0)).unwrap();
    let source = JointItem {
        object: heap.intrinsic(Intrinsic::ObjectPrototype).unwrap(),
        method: None,
        key: None,
        padding: Value::Undefined,
        done: false,
    };
    let kind = JointKind::Zip(ZipMode::Shortest);
    let [first, second] = [(), ()].map(|()| {
        finish(heap.create_joint_iterator(&host, &mut budget, kind, 1, |_| Ok(source))).unwrap()
    });
    let forged = ObjectKind::JointIterator(JointIterator {
        state: GeneratorState::Executing,
        kind,
        count: 3,
    });
    let edit = heap.replace_kind(&host, &mut budget, first, forged);
    let write = heap.finish_joint_item(&host, &mut budget, first, 2);
    assert!(!heap.joint_item(second, 0).unwrap().done);
    assert_eq!(edit, Err(Fault::InvalidState));
    assert_eq!(write, Err(Fault::InvalidState));
    assert_eq!(
        heap.create_object(&host, &mut budget, forged, None),
        Err(Fault::InvalidState)
    );
    let live = budget.used(Resource::MemoryBytes);
    assert_eq!(
        heap.batch()
            .commit_kind(&host, &mut budget, second, ObjectKind::Ordinary),
        Err(Fault::InvalidState)
    );
    heap.batch()
        .commit_joint(&host, &mut budget, first, JointStep::Enter)
        .unwrap();
    // Only the live payer can mark an input done and skip its close.
    let mut peer = Budget::new(&policy);
    assert_eq!(
        heap.finish_joint_item(&host, &mut peer, first, 0),
        Err(Fault::InvalidState)
    );
    assert!(!heap.joint_item(first, 0).unwrap().done);
    // A missing next method defers the guest error until stepping, but
    // the live zip cannot yield even before that input has finished.
    assert_eq!(
        heap.batch()
            .commit_joint(&host, &mut budget, first, JointStep::YieldZip),
        Err(Fault::InvalidState)
    );
    let swap = Some((first.index() as usize + 1, second.index() as usize + 1));
    *host.swap.lock().unwrap() = swap;
    let spent = budget.used(Resource::Fuel);
    assert_eq!(
        heap.finish_joint_item(&host, &mut budget, first, 0),
        Err(Fault::InvalidState)
    );
    assert_eq!(heap.joint_item(second, 0).unwrap_err(), Fault::InvalidState);
    *host.swap.lock().unwrap() = swap;
    heap.finish_joint_item(&host, &mut budget, first, 0)
        .unwrap();
    assert!(heap.joint_item(first, 0).unwrap().done);
    assert!(!heap.joint_item(second, 0).unwrap().done);
    assert_eq!(budget.used(Resource::Fuel), spent + 1);
    assert_eq!(budget.used(Resource::MemoryBytes), live);
    // A fresh meter cannot restart the second helper after its payer stops.
    let before = heap.kind(second).unwrap();
    host.cancel_on_write.store(true, Relaxed);
    assert_eq!(
        heap.batch()
            .commit_joint(&host, &mut budget, second, JointStep::Enter),
        Err(Fault::Cancelled)
    );
    host.cancelled.store(false, Relaxed);
    assert_eq!(
        heap.batch()
            .commit_joint(&host, &mut peer, second, JointStep::Enter),
        Err(Fault::InvalidState)
    );
    assert_eq!(peer.used(Resource::Fuel), 0);
    assert_eq!(heap.kind(second), Ok(before));
}

/// Equal positions cannot authorize finishing a duplicate's live zip input.
#[test]
fn joint_capture_heap() {
    let policy = Policy::permissive();
    let host = Provider::default();
    let mut budget = Budget::new(&policy);
    let mut heap = finish(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
    finish(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
    let item = JointItem {
        object: heap.intrinsic(Intrinsic::ObjectPrototype).unwrap(),
        method: Some(heap.intrinsic(Intrinsic::FunctionPrototype).unwrap()),
        key: None,
        padding: Value::Undefined,
        done: false,
    };
    let kind = JointKind::Zip(ZipMode::Shortest);
    let id = finish(heap.create_joint_iterator(&host, &mut budget, kind, 1, |_| Ok(item))).unwrap();
    let mut payer = Budget::new(&policy);
    let mut copy = finish(heap.duplicate(&host, &mut payer)).unwrap();
    heap.batch()
        .commit_joint(&host, &mut budget, id, JointStep::Enter)
        .unwrap();
    // Each writable view swaps this row with the held slot. The first two
    // writes substitute the peer row, the next two return both originals.
    let index = id.index() as usize + 1;
    *host.exchange.lock().unwrap() = Some((index, HeapSlot::default()));
    copy.batch()
        .commit_joint(&host, &mut payer, id, JointStep::Enter)
        .unwrap();
    let spent = budget.used(Resource::Fuel);
    assert_eq!(
        heap.finish_joint_item(&host, &mut budget, id, 0),
        Err(Fault::InvalidState)
    );
    assert_eq!(heap.joint_item(id, 0).unwrap_err(), Fault::InvalidState);
    heap.finish_joint_item(&host, &mut budget, id, 0).unwrap();
    assert_eq!(budget.used(Resource::Fuel), spent + 1);
    assert!(heap.joint_item(id, 0).unwrap().done);
    copy.batch()
        .commit_joint(&host, &mut payer, id, JointStep::YieldZip)
        .unwrap();
    *host.exchange.lock().unwrap() = None;
    assert!(!copy.joint_item(id, 0).unwrap().done);
    // Restore rejects a yielded shortest zip with a finished input.
    let (mut packet, checkpoint) = Packet::capture(&host, &payer, &copy);
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut packet, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.reconcile(&resumed).unwrap();
    input.finish().unwrap();
    assert!(!restored.joint_item(id, 0).unwrap().done);
}

/// Only longest zip can yield with an exhausted input, and never with all of them.
#[test]
fn zip_live_inputs() {
    let policy = Policy::permissive();
    let host = Provider::default();
    let mut budget = Budget::new(&policy);
    let mut heap = finish(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
    finish(heap.reserve(&host, &mut budget, 10, 0)).unwrap();
    let source = JointItem {
        object: heap.intrinsic(Intrinsic::ObjectPrototype).unwrap(),
        method: Some(heap.intrinsic(Intrinsic::FunctionPrototype).unwrap()),
        key: None,
        padding: Value::Undefined,
        done: false,
    };

    for mode in [ZipMode::Shortest, ZipMode::Strict, ZipMode::Longest] {
        let id =
            finish(
                heap.create_joint_iterator(&host, &mut budget, JointKind::Zip(mode), 2, |_| {
                    Ok(source)
                }),
            )
            .unwrap();
        heap.batch()
            .commit_joint(&host, &mut budget, id, JointStep::Enter)
            .unwrap();
        heap.finish_joint_item(&host, &mut budget, id, 1).unwrap();
        if mode == ZipMode::Longest {
            heap.batch()
                .commit_joint(&host, &mut budget, id, JointStep::YieldZip)
                .unwrap();
            let (mut packet, checkpoint) = Packet::capture(&host, &budget, &heap);
            let (mut input, mut resumed) =
                Decoder::new(&host, &mut packet, &checkpoint, &policy, 1).unwrap();
            heap = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
            input.reconcile(&resumed).unwrap();
            input.finish().unwrap();
            budget = resumed;
            heap.batch()
                .commit_joint(&host, &mut budget, id, JointStep::Enter)
                .unwrap();
            heap.finish_joint_item(&host, &mut budget, id, 0).unwrap();
        }
        let before = heap.kind(id).unwrap();
        let slots = heap.slot_count().unwrap();
        let mut batch = heap.batch();
        batch
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        assert_eq!(
            batch.commit_joint(&host, &mut budget, id, JointStep::YieldZip),
            Err(Fault::InvalidState)
        );
        assert_eq!(heap.slot_count().unwrap(), slots);
        assert_eq!(heap.kind(id).unwrap(), before);
        heap.batch()
            .commit_joint(&host, &mut budget, id, JointStep::Complete)
            .unwrap();
    }
}

/// Reject malformed ownership, ranges, registry collisions, aliases to the
/// wrong kind and cycles even under a fully permissive policy.
#[test]
fn hostile_heap_records() {
    let object = |prototype: Option<u32>| Record::Object {
        realm: jillclimb_value::RealmId::PRIMARY,
        kind: ObjectKind::Ordinary,
        prototype: prototype.map(ObjectId::new),
        extensible: true,
    };
    let string = || Record::String { end: 0 };
    let name = StringId::new(0);
    let property = |owner, value| Record::Property {
        owner: ObjectId::new(owner),
        key: PropertyKey::String(name),
        descriptor: Some(Descriptor::data(value)),
    };
    let bound = |target, count| Record::Object {
        realm: jillclimb_value::RealmId::PRIMARY,
        kind: ObjectKind::BoundFunction {
            target: ObjectId::new(target),
            count,
        },
        prototype: None,
        extensible: true,
    };
    let callable = || Record::Object {
        realm: jillclimb_value::RealmId::PRIMARY,
        kind: ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call)),
        prototype: None,
        extensible: true,
    };
    let receiver = || Record::BoundArgument(Value::Undefined);
    let cursor = || Record::ForIn(Some(ObjectId::new(1)));
    let key = |role| Record::ForInKey {
        owner: 2,
        name,
        role,
    };
    for records in [
        vec![receiver()],
        vec![bound(0, 0), receiver()],
        vec![bound(2, 0), receiver(), callable()],
        vec![object(None), bound(0, 0), receiver()],
        vec![callable(), bound(0, u32::MAX), receiver()],
        vec![callable(), bound(0, 1), receiver()],
        vec![callable(), bound(0, 1), receiver(), object(None)],
        vec![callable(), bound(0, 0), receiver(), receiver()],
        vec![
            callable(),
            bound(0, 0),
            Record::BoundArgument(Value::Object(ObjectId::new(1))),
        ],
        vec![
            callable(),
            bound(0, 0),
            Record::BoundArgument(Value::String(StringId::new(0))),
        ],
        vec![
            callable(),
            bound(0, 1),
            receiver(),
            Record::BoundArgument(Value::BigInt(
                jillclimb_value::BigIntSpace::fresh().unwrap().id(u32::MAX),
            )),
        ],
        vec![object(Some(1)), Record::ForIn(None)],
        vec![object(None), cursor()],
        vec![
            string(),
            object(None),
            cursor(),
            property(1, Value::Object(ObjectId::new(2))),
        ],
        vec![string(), object(None), cursor(), property(2, Value::Null)],
        vec![string(), object(None), key(KeyRole::Visited)],
        vec![
            string(),
            object(None),
            Record::ForIn(None),
            key(KeyRole::Pending),
        ],
        vec![string(), object(None), cursor(), key(KeyRole::Consumed)],
        vec![
            string(),
            object(None),
            cursor(),
            key(KeyRole::Visited),
            key(KeyRole::Visited),
        ],
        vec![
            string(),
            object(None),
            cursor(),
            key(KeyRole::Pending),
            key(KeyRole::Pending),
            key(KeyRole::Visited),
        ],
        vec![
            string(),
            object(None),
            cursor(),
            key(KeyRole::Visited),
            key(KeyRole::Pending),
        ],
        vec![
            string(),
            object(None),
            cursor(),
            key(KeyRole::Pending),
            key(KeyRole::Consumed),
            key(KeyRole::Visited),
        ],
        vec![object(Some(1)), object(Some(0))],
        vec![object(Some(1)), object(Some(2)), object(Some(1))],
        vec![object(Some(3))],
        vec![Record::Root(None)],
        vec![Record::String { end: 1 }],
        vec![string(), string()],
        vec![Record::RegisteredSymbol(StringId::new(1)), string()],
        vec![
            string(),
            Record::RegisteredSymbol(name),
            Record::RegisteredSymbol(name),
        ],
        vec![string(), object(None), property(0, Value::Null)],
        vec![
            string(),
            object(None),
            property(1, Value::Null),
            property(1, Value::Null),
        ],
        vec![
            string(),
            object(None),
            property(1, Value::Object(ObjectId::new(0))),
        ],
    ] {
        check_image(&records, &[], false);
    }
}

/// Neither boxed integers nor primitive property values can be restored
/// into a standalone heap without an integer store.
#[test]
fn missing_bigint_store() {
    for number in [0, 1, u32::MAX] {
        let id = jillclimb_value::BigIntSpace::fresh().unwrap().id(number);
        let object = |kind| Record::Object {
            realm: jillclimb_value::RealmId::PRIMARY,
            kind,
            prototype: None,
            extensible: true,
        };
        check_image(&[object(ObjectKind::BigInt(id))], &[], false);
        let rows = [
            Record::String { end: 0 },
            object(ObjectKind::Ordinary),
            Record::Property {
                owner: ObjectId::new(1),
                key: PropertyKey::String(StringId::new(0)),
                descriptor: Some(Descriptor::data(Value::BigInt(id))),
            },
        ];
        check_image(&rows, &[], false);
    }
}

/// A boxed integer is recognized only when the linked store confirms
/// the precise identity carried by the object record.
#[test]
fn linked_integer_wrapper() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
    let id = jillclimb_value::BigIntSpace::fresh().unwrap().id(5);
    let object = heap
        .create_object(&host, &mut budget, ObjectKind::BigInt(id), None)
        .unwrap();
    let (data, checkpoint) = Packet::capture(&host, &budget, &heap);
    for accepted in [
        Some(jillclimb_value::BigIntSpace::fresh().unwrap().id(4)),
        None,
        Some(id),
    ] {
        let mut stream = data.clone();
        let (mut input, mut budget) =
            Decoder::new(&host, &mut stream, &checkpoint, &policy, 1).unwrap();
        let space = input.claim_integers().unwrap();
        let id = space.id(id.index());
        let accepted = accepted.map(|v| space.id(v.index()));
        let checks = AtomicUsize::new(0);
        let result = finish(Heap::stage_snapshot(
            &host,
            &mut budget,
            &mut input,
            |kind| {
                checks.fetch_add(1, Relaxed);
                assert_eq!(kind, ObjectKind::BigInt(id));
                Ok(accepted.ok_or(Fault::Capacity)? == id)
            },
        ));
        assert_eq!(checks.load(Relaxed), 1);
        if accepted == Some(id) {
            let heap = result.unwrap();
            input.finish().unwrap();
            assert!(matches!(heap.kind(object).unwrap(), ObjectKind::BigInt(value) if value == id));
        } else {
            let expected = match accepted {
                Some(_) => SnapshotError::Record(SnapshotRecordError::Reference),
                None => SnapshotError::Fault(Fault::Capacity),
            };
            assert_eq!(result.err(), Some(expected));
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
    }
}

/// Every restore allocation can fail, supply invalid capacity, suspend or
/// be dropped. Nothing escapes on error, and the same snapshot is retryable.
#[test]
fn restore_storage_boundaries() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 2, 4)).unwrap();
        let name = heap.intern(&host, &mut budget, &[1, 2]).unwrap();
        let longer = heap
            .write_string(&host, &mut budget, Some(name), 2, |_, suffix, _| {
                suffix.copy_from_slice(&[3, 4]);
                Ok(2)
            })
            .unwrap();
        let (packet, checkpoint) = Packet::capture(&host, &budget, &heap);
        drop(heap);
        let mut bad = packet.clone();
        bad.0[1] = Atom::U32(u32::MAX);
        *host.slots.lock().unwrap() = Request::Refuse;
        let (mut input, mut staging) =
            Decoder::new(&host, &mut bad, &checkpoint, &policy, 1).unwrap();
        assert!(matches!(
            finish(Heap::read_snapshot(&host, &mut staging, &mut input)),
            Err(SnapshotError::Invalid)
        ));
        *host.slots.lock().unwrap() = Request::Ready;
        for target in [&host.slots, &host.units] {
            for request in [
                Request::Refuse,
                Request::Short,
                Request::Long,
                Request::Delay,
            ] {
                for cancel in [false, true] {
                    let mut data = packet.clone();
                    let (mut input, mut staging) =
                        Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
                    *target.lock().unwrap() = request;
                    {
                        let mut restore =
                            pin!(Heap::read_snapshot(&host, &mut staging, &mut input));
                        let mut cx = Context::from_waker(Waker::noop());
                        let poll = restore.as_mut().poll(&mut cx);
                        match request {
                            Request::Refuse => assert!(matches!(
                                poll,
                                Poll::Ready(Err(SnapshotError::Fault(Fault::Host(_))))
                            )),
                            Request::Short | Request::Long => assert!(matches!(
                                poll,
                                Poll::Ready(Err(SnapshotError::Fault(Fault::Capacity)))
                            )),
                            Request::Delay => {
                                assert!(poll.is_pending());
                                if cancel {
                                    host.cancelled.store(true, Relaxed);
                                    assert!(matches!(
                                        restore.poll(&mut cx),
                                        Poll::Ready(Err(SnapshotError::Fault(Fault::Cancelled)))
                                    ));
                                    host.cancelled.store(false, Relaxed);
                                }
                            }
                            Request::Ready => unreachable!(),
                        }
                    }
                    *target.lock().unwrap() = Request::Ready;
                    assert_eq!(host.live.load(Relaxed), 0);
                    assert_eq!(staging.used(Resource::MemoryBytes), 0);
                }
            }
        }
        let mut data = packet;
        let (mut input, mut staging) =
            Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
        let restored = finish(Heap::read_snapshot(&host, &mut staging, &mut input)).unwrap();
        input.finish().unwrap();
        assert_eq!(restored.string(name).unwrap(), [1, 2]);
        assert_eq!(restored.string(longer).unwrap(), [1, 2, 3, 4]);
    }
}

fn finish<F>(future: F) -> F::Output
where
    F: Future,
{
    let Poll::Ready(value) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("expected immediate result")
    };
    value
}

/// Failed growth at either host boundary releases all staged data and
/// reservations and leaves the old string and its handle usable on retry.
#[test]
fn failed_growth() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        finish(heap.reserve(&host, &mut budget, 1, 2)).unwrap();
        let text = heap.intern(&host, &mut budget, &[0xd800, 0x7f]).unwrap();
        let bytes = budget.used(Resource::MemoryBytes);
        for target in [&host.slots, &host.units] {
            for request in [
                Request::Refuse,
                Request::Short,
                Request::Long,
                Request::Delay,
            ] {
                *target.lock().unwrap() = request;
                {
                    let mut task = pin!(heap.reserve(&host, &mut budget, 5, 2));
                    let value = task.as_mut().poll(&mut Context::from_waker(Waker::noop()));
                    match request {
                        Request::Refuse => {
                            assert!(matches!(value, Poll::Ready(Err(Fault::Host(_)))))
                        }
                        Request::Delay => assert!(value.is_pending()),
                        Request::Short | Request::Long => {
                            assert_eq!(value, Poll::Ready(Err(Fault::Capacity)))
                        }
                        Request::Ready => unreachable!(),
                    }
                }
                *target.lock().unwrap() = Request::Ready;
                assert_eq!(host.live.load(Relaxed), 2);
                assert_eq!(budget.used(Resource::MemoryBytes), bytes);
                assert_eq!(heap.string(text).unwrap(), [0xd800, 0x7f]);
            }
        }
        finish(heap.reserve(&host, &mut budget, 5, 2)).unwrap();
        assert_eq!(
            heap.intern(&host, &mut budget, &[0xd800, 0x7f]).unwrap(),
            text
        );
        drop(heap);
        assert_eq!(host.live.load(Relaxed), 0);
    }
}

/// Only a fresh wrapper may capture a symbol or string in the receiving heap.
#[test]
fn boxed_primitive_links() {
    use jillclimb_heap::WrapperData;

    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 3, 2)).unwrap();
        let stale = heap
            .batch()
            .create_symbol(&host, &mut budget, None)
            .unwrap();
        let text = heap.batch().intern_str(&host, &mut budget, "ab").unwrap();
        let shell = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        assert_eq!(stale.index(), shell.index());
        assert_eq!(text.index(), shell.index());
        for forged in [ObjectKind::Symbol(stale), ObjectKind::String(text)] {
            assert!(matches!(
                heap.create_object(&host, &mut budget, forged, None),
                Err(Fault::InvalidState)
            ));
            assert!(matches!(
                heap.replace_kind(&host, &mut budget, shell, forged),
                Err(Fault::InvalidState)
            ));
        }
        assert!(matches!(
            heap.create_wrapper(&host, &mut budget, WrapperData::Symbol(stale), None),
            Err(Fault::InvalidState)
        ));
        assert_eq!(heap.slot_count().unwrap(), 1);
        let symbol = heap.create_symbol(&host, &mut budget, None).unwrap();
        let wrapper = heap
            .create_wrapper(&host, &mut budget, WrapperData::Symbol(symbol), None)
            .unwrap();
        assert!(matches!(
            heap.replace_kind(&host, &mut budget, wrapper, ObjectKind::Ordinary),
            Err(Fault::InvalidState)
        ));
        let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
        let (mut input, mut resumed) =
            Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
        let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
        input.finish().unwrap();
        assert_eq!(restored.kind(shell).unwrap(), ObjectKind::Ordinary);
        assert_eq!(restored.kind(wrapper).unwrap(), ObjectKind::Symbol(symbol));
    }
}

/// Nested operations retain the original keys and partial descriptors
/// across guest mutations. Expired cursors and out-of-order release fail.
#[test]
fn nested_key_snapshots() {
    let host = Provider::default();
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    finish(heap.reserve(&host, &mut budget, 12, 0)).unwrap();
    let object = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let numeric = PropertyKey::String(heap.intern_index(&host, &mut budget, 1).unwrap());
    let id = heap.create_symbol(&host, &mut budget, None).unwrap();
    let symbol = PropertyKey::Symbol(id);
    for key in [symbol, numeric] {
        assert!(
            heap.define(
                &host,
                &mut budget,
                object,
                key,
                Descriptor::data(Value::Null).into()
            )
            .unwrap()
        );
    }
    let bytes = budget.used(Resource::MemoryBytes);
    let mut outer = finish(jillclimb_heap::snapshot_keys(
        &host,
        &mut budget,
        &mut heap,
        object,
        &[],
    ))
    .unwrap();
    assert!(heap.has_work());
    let mut data = Packet::default();
    let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
    assert!(matches!(
        heap.write_snapshot(&mut out),
        Err(SnapshotError::Busy)
    ));
    assert!(matches!(
        finish(heap.duplicate(&host, &mut budget)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(
        outer.next(&host, &mut budget, &heap).unwrap(),
        Some(numeric)
    );
    outer
        .stage(
            &host,
            &mut budget,
            &mut heap,
            Partial::value(Value::Number(17.0)),
        )
        .unwrap();
    let mut inner = finish(jillclimb_heap::snapshot_keys(
        &host,
        &mut budget,
        &mut heap,
        object,
        &[Value::Symbol(id)],
    ))
    .unwrap();
    assert_eq!(
        outer.release(&mut budget, &mut heap),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        inner.next(&host, &mut budget, &heap).unwrap(),
        Some(numeric)
    );
    assert_eq!(inner.next(&host, &mut budget, &heap).unwrap(), None);
    inner.release(&mut budget, &mut heap).unwrap();
    assert!(heap.delete(&host, &mut budget, object, symbol).unwrap());
    let another = finish(jillclimb_heap::snapshot_keys(
        &host,
        &mut budget,
        &mut heap,
        object,
        &[],
    ))
    .unwrap();
    assert_eq!(
        inner.release(&mut budget, &mut heap),
        Err(Fault::InvalidState)
    );
    another.release(&mut budget, &mut heap).unwrap();
    assert_eq!(outer.next(&host, &mut budget, &heap).unwrap(), Some(symbol));
    assert_eq!(outer.next(&host, &mut budget, &heap).unwrap(), None);
    outer.rewind();
    assert_eq!(
        outer.next(&host, &mut budget, &heap).unwrap(),
        Some(numeric)
    );
    let update = outer.staged(&heap).unwrap().unwrap();
    assert!(update.enumerable.is_none());
    assert!(matches!(
        update.change,
        jillclimb_property::Change::Data {
            value: Value::Number(17.0),
            writable: None
        }
    ));
    outer.release(&mut budget, &mut heap).unwrap();
    assert!(!heap.has_work());
    assert_eq!(budget.used(Resource::MemoryBytes), bytes);
}

/// A failed or cancelled scratch or virtual-key allocation never publishes
/// a frame or a partial reservation, including with optional quotas off.
#[test]
fn failed_key_snapshots() {
    for policy in [Policy::default(), Policy::permissive()] {
        for slots in [true, false] {
            let host = Provider::default();
            let mut heap = Heap::new();
            let mut budget = Budget::new(&policy);
            finish(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
            let id = heap.intern(&host, &mut budget, &[0xd800]).unwrap();
            let object = heap
                .create_object(&host, &mut budget, ObjectKind::String(id), None)
                .unwrap();
            let bytes = budget.used(Resource::MemoryBytes);
            let target = if slots { &host.slots } else { &host.units };
            for request in [
                Request::Refuse,
                Request::Short,
                Request::Long,
                Request::Delay,
            ] {
                *target.lock().unwrap() = request;
                {
                    let mut task = pin!(jillclimb_heap::snapshot_keys(
                        &host,
                        &mut budget,
                        &mut heap,
                        object,
                        &[]
                    ));
                    let result = task.as_mut().poll(&mut Context::from_waker(Waker::noop()));
                    match request {
                        Request::Ready => panic!(),
                        Request::Refuse => {
                            assert!(matches!(result, Poll::Ready(Err(Fault::Host(_)))))
                        }
                        Request::Short | Request::Long => {
                            assert!(matches!(result, Poll::Ready(Err(Fault::Capacity))))
                        }
                        Request::Delay => assert!(result.is_pending()),
                    }
                }
                assert!(!heap.has_work());
                assert_eq!(host.live.load(Relaxed), 1);
                assert_eq!(budget.used(Resource::MemoryBytes), bytes);
            }
            *target.lock().unwrap() = Request::Ready;
            let frame = finish(jillclimb_heap::snapshot_keys(
                &host,
                &mut budget,
                &mut heap,
                object,
                &[],
            ))
            .unwrap();
            host.cancelled.store(true, Relaxed);
            assert!(budget.check(&host).is_err());
            frame.release(&mut budget, &mut heap).unwrap();
            assert!(!heap.has_work());
        }
    }
}

/// A second budget must neither spend fuel nor change a live key frame.
#[test]
fn key_frames_spend_only_their_own_fuel() {
    let host = Provider::default();
    let mut heap = Heap::new();
    let mut owner = Budget::new(&Policy::default());
    let mut peer = Budget::new(&Policy::default());
    let key = PropertyKey::String(heap.intern(&host, &mut owner, &[0x61]).unwrap());
    let mut list = jillclimb_heap::KeyBuilder::begin(&host, &mut owner, &mut heap).unwrap();
    finish(list.push(&host, &mut owner, &mut heap, key)).unwrap();
    let mut keys = list.keys();
    assert_eq!(keys.next(&host, &mut peer, &heap), Err(Fault::InvalidState));
    host.cancelled.store(true, Relaxed);
    assert_eq!(
        finish(keys.next_funded(&host, &mut peer, &heap)),
        Err(Fault::InvalidState)
    );
    host.cancelled.store(false, Relaxed);
    peer.check(&host).unwrap();
    assert_eq!(
        finish(keys.next_funded(&host, &mut owner, &heap)),
        Ok(Some(key))
    );
    assert_eq!(
        keys.stage(&host, &mut peer, &mut heap, Partial::value(Value::Null)),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        finish(keys.index(&host, &mut peer, &mut heap)),
        Err(Fault::InvalidState)
    );
    assert!(matches!(keys.staged(&heap), Err(Fault::InvalidState)));
    assert_eq!(
        finish(keys.index(&host, &mut owner, &mut heap)),
        Ok(Some(1))
    );
    assert_eq!(
        keys.match_key(&host, &mut peer, &mut heap, key),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        finish(keys.first_unmatched(&host, &mut peer, &heap)),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        finish(keys.first_unmatched(&host, &mut owner, &heap)),
        Ok(Some(key))
    );
    // A stopped owner can still release its frame, but cannot be replaced.
    keys.rewind();
    host.cancelled.store(true, Relaxed);
    assert_eq!(keys.next(&host, &mut owner, &heap), Err(Fault::Cancelled));
    host.cancelled.store(false, Relaxed);
    assert_eq!(keys.next(&host, &mut peer, &heap), Err(Fault::InvalidState));
    assert_eq!(keys.next(&host, &mut owner, &heap), Err(Fault::Cancelled));
    assert_eq!(peer.used(Resource::Fuel), 0);
    keys.release(&mut owner, &mut heap).unwrap();
    assert_eq!(owner.used(Resource::MemoryBytes), 0);
}

/// A converted descriptor belongs to the key read before running getters.
/// Reject a sibling returned by the writable view and allow a clean retry.
#[test]
fn staged_descriptor_keeps_its_key() {
    let host = Provider::default();
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    let first = PropertyKey::String(heap.intern(&host, &mut budget, &[0x61]).unwrap());
    let second = PropertyKey::String(heap.intern(&host, &mut budget, &[0x62]).unwrap());
    let mut list = jillclimb_heap::KeyBuilder::begin(&host, &mut budget, &mut heap).unwrap();
    finish(list.push(&host, &mut budget, &mut heap, first)).unwrap();
    finish(list.push(&host, &mut budget, &mut heap, second)).unwrap();
    let mut keys = list.keys();
    assert_eq!(keys.next(&host, &mut budget, &heap).unwrap(), Some(first));
    let update = Partial::value(Value::Boolean(true));
    let swap = Some((0, 1));
    *host.swap.lock().unwrap() = swap;
    assert!(matches!(
        keys.stage(&host, &mut budget, &mut heap, update),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(keys.staged(&heap), Err(Fault::InvalidState)));
    *host.swap.lock().unwrap() = swap;
    keys.stage(&host, &mut budget, &mut heap, update).unwrap();
    assert!(keys.staged(&heap).unwrap().is_some());
    assert_eq!(keys.next(&host, &mut budget, &heap).unwrap(), Some(second));
    assert!(matches!(keys.staged(&heap), Err(Fault::InvalidState)));
    keys.skip(&host, &mut budget, &mut heap).unwrap();
    assert!(keys.staged(&heap).unwrap().is_none());
    keys.release(&mut budget, &mut heap).unwrap();
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
}

/// Proxy invariant checks may mark only the reported row in trap order.
#[test]
fn indexed_trap_keys_keep_their_positions() {
    let host = Provider::default();
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::permissive());
    let first = PropertyKey::String(heap.intern(&host, &mut budget, &[0x61]).unwrap());
    let second = PropertyKey::String(heap.intern(&host, &mut budget, &[0x62]).unwrap());
    let mut list = jillclimb_heap::KeyBuilder::begin(&host, &mut budget, &mut heap).unwrap();
    finish(list.push(&host, &mut budget, &mut heap, first)).unwrap();
    finish(list.push(&host, &mut budget, &mut heap, second)).unwrap();
    let mut keys = list.keys();
    assert_eq!(
        finish(keys.index(&host, &mut budget, &mut heap)).unwrap(),
        Some(2)
    );
    let swap = Some((0, 1));
    *host.swap.lock().unwrap() = swap;
    assert!(matches!(
        keys.match_key(&host, &mut budget, &mut heap, second),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        keys.next(&host, &mut budget, &heap),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        finish(keys.first_unmatched(&host, &mut budget, &heap)),
        Err(Fault::InvalidState)
    ));
    *host.swap.lock().unwrap() = swap;
    assert!(
        keys.match_key(&host, &mut budget, &mut heap, first)
            .unwrap()
    );
    assert_eq!(
        finish(keys.first_unmatched(&host, &mut budget, &heap)).unwrap(),
        Some(second)
    );
    assert_eq!(keys.next(&host, &mut budget, &heap).unwrap(), Some(first));
    keys.release(&mut budget, &mut heap).unwrap();
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
}

/// Reusing a nested frame's capacity must not revive its old row, even
/// when the new key and its position agree.
#[test]
fn staged_descriptor_rejects_a_retired_key_frame() {
    let host = Provider::default();
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    let key = PropertyKey::String(heap.intern(&host, &mut budget, &[0x61]).unwrap());
    let mut outer = jillclimb_heap::KeyBuilder::begin(&host, &mut budget, &mut heap).unwrap();
    finish(outer.push(&host, &mut budget, &mut heap, key)).unwrap();
    let mut inner = jillclimb_heap::KeyBuilder::begin(&host, &mut budget, &mut heap).unwrap();
    for _ in 0..2 {
        finish(inner.push(&host, &mut budget, &mut heap, key)).unwrap();
    }
    inner.keys().release(&mut budget, &mut heap).unwrap();
    let mut list = jillclimb_heap::KeyBuilder::begin(&host, &mut budget, &mut heap).unwrap();
    let swap = Some((1, 2));
    *host.swap.lock().unwrap() = swap;
    finish(list.push(&host, &mut budget, &mut heap, key)).unwrap();
    let mut keys = list.keys();
    assert_eq!(keys.next(&host, &mut budget, &heap).unwrap(), Some(key));
    *host.swap.lock().unwrap() = swap;
    let update = Partial::value(Value::Null);
    assert!(matches!(
        keys.stage(&host, &mut budget, &mut heap, update),
        Err(Fault::InvalidState)
    ));
    keys.release(&mut budget, &mut heap).unwrap();
    assert_eq!(
        outer.keys().next(&host, &mut budget, &heap).unwrap(),
        Some(key)
    );
    outer.keys().release(&mut budget, &mut heap).unwrap();
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
}

/// Growth preserves the active prefix on refusal, invalid capacity and
/// pending-future drop. A stale builder cannot overwrite a newer key.
#[test]
fn key_builder_growth() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        let first = PropertyKey::String(heap.intern(&host, &mut budget, &[0xd800]).unwrap());
        let second = PropertyKey::String(heap.intern(&host, &mut budget, &[0x61]).unwrap());
        let mut list = jillclimb_heap::KeyBuilder::begin(&host, &mut budget, &mut heap).unwrap();
        finish(list.push(&host, &mut budget, &mut heap, first)).unwrap();
        let bytes = budget.used(Resource::MemoryBytes);
        for request in [
            Request::Refuse,
            Request::Short,
            Request::Long,
            Request::Delay,
        ] {
            *host.slots.lock().unwrap() = request;
            let poll = pin!(list.push(&host, &mut budget, &mut heap, second))
                .poll(&mut Context::from_waker(Waker::noop()));
            match request {
                Request::Ready => panic!(),
                Request::Refuse => assert!(matches!(poll, Poll::Ready(Err(Fault::Host(_))))),
                Request::Short | Request::Long => {
                    assert!(matches!(poll, Poll::Ready(Err(Fault::Capacity))))
                }
                Request::Delay => assert!(poll.is_pending()),
            }
            assert_eq!(budget.used(Resource::MemoryBytes), bytes);
            assert_eq!(host.live.load(Relaxed), 1);
            let mut keys = list.keys();
            assert_eq!(keys.next(&host, &mut budget, &heap).unwrap(), Some(first));
            assert_eq!(keys.next(&host, &mut budget, &heap).unwrap(), None);
        }
        *host.slots.lock().unwrap() = Request::Ready;
        let mut stale = list;
        finish(list.push(&host, &mut budget, &mut heap, second)).unwrap();
        assert!(matches!(
            finish(stale.push(&host, &mut budget, &mut heap, first)),
            Err(Fault::InvalidState)
        ));
        let mut inner = jillclimb_heap::KeyBuilder::begin(&host, &mut budget, &mut heap).unwrap();
        finish(inner.push(&host, &mut budget, &mut heap, first)).unwrap();
        assert!(list.keys().check(&heap).is_err());
        inner.keys().release(&mut budget, &mut heap).unwrap();
        let mut keys = list.keys();
        assert_eq!(keys.next(&host, &mut budget, &heap).unwrap(), Some(first));
        assert_eq!(keys.next(&host, &mut budget, &heap).unwrap(), Some(second));
        assert_eq!(keys.next(&host, &mut budget, &heap).unwrap(), None);
        host.cancel_on_write.store(true, Relaxed);
        assert!(matches!(
            finish(list.push(&host, &mut budget, &mut heap, second)),
            Err(Fault::Cancelled)
        ));
        keys.release(&mut budget, &mut heap).unwrap();
        assert!(!heap.has_work());
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        assert_eq!(host.live.load(Relaxed), 0);
    }
}

/// Both suspension points remain cancellable with quotas disabled.
#[test]
fn cancelled_growth() {
    for policy in [Policy::default(), Policy::permissive()] {
        for slots in [true, false] {
            let host = Provider::default();
            let mut heap = Heap::new();
            let mut budget = Budget::new(&policy);
            if slots {
                *host.slots.lock().unwrap() = Request::Delay;
            } else {
                *host.units.lock().unwrap() = Request::Delay;
            }
            {
                let mut task = pin!(heap.reserve(&host, &mut budget, 1, 1));
                let mut cx = Context::from_waker(Waker::noop());
                assert!(task.as_mut().poll(&mut cx).is_pending());
                host.cancelled.store(true, Relaxed);
                assert_eq!(task.poll(&mut cx), Poll::Ready(Err(Fault::Cancelled)));
            }
            assert_eq!(host.live.load(Relaxed), 0);
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
    }
}

/// During growth a new mutable view can clear a stop raised by either
/// readable view. Even a completed slot copy stays unpublished until the
/// replacement units also pass admission.
#[test]
fn stopped_replacement() {
    for policy in [Policy::default(), Policy::permissive()] {
        // Both buffers lend readable views during admission and copying.
        // Each binding takes one more view. A bad extent can coincide
        // with the stop. Copying the first prefix costs one fuel unit.
        for short in [false, true] {
            for read in 1..=8 {
                let host = Provider {
                    clear_on_write: true,
                    ..Provider::default()
                };
                let mut heap = Heap::new();
                let mut budget = Budget::new(&policy);
                finish(heap.reserve(&host, &mut budget, 4, 2)).unwrap();
                let units = [0xfedc, 0xba98];
                let key = heap.intern(&host, &mut budget, &units).unwrap();
                let memory = budget.used(Resource::MemoryBytes);
                let fuel = budget.used(Resource::Fuel);
                host.cancel_on_read.store(read, Relaxed);
                if short {
                    host.short_read.store(read, Relaxed);
                }
                assert_eq!(
                    finish(heap.reserve(&host, &mut budget, 8, 8)),
                    Err(Fault::Cancelled)
                );
                assert_eq!(budget.used(Resource::MemoryBytes), memory);
                assert_eq!(budget.used(Resource::Fuel) - fuel, usize::from(read > 4));
                assert_eq!(host.live.load(Relaxed), 2);
                assert_eq!(heap.string(key).unwrap(), units);
                host.cancelled.store(false, Relaxed);
                assert_eq!(budget.poll(&host), Err(jillclimb_policy::Stop::Cancelled));
            }
        }
    }
}

/// Growth pays for both live buffers including the peak before publication.
/// Doubling falls back to the exact minimum when the quota is tight.
#[test]
fn exact_memory() {
    let host = Provider::default();
    let mut policy = Policy::permissive();
    policy.set(
        Resource::MemoryBytes,
        Limit::Finite(size_of::<HeapSlot>() * 5),
    );
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
    finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
    assert_eq!(
        budget.used(Resource::MemoryBytes),
        size_of::<HeapSlot>() * 3
    );
    assert_eq!(
        finish(heap.reserve(&host, &mut budget, 4, 0)),
        Err(Fault::Exhausted(Resource::MemoryBytes))
    );
    assert_eq!(host.live.load(Relaxed), 1);
}

/// Neither a dropped producer nor one reporting success too soon can
/// publish a partial string or consume the reservation needed on retry.
#[test]
fn incomplete_string_producers() {
    enum Incomplete {
        Suspend,
        Short,
    }

    impl jillclimb_heap::Generate<Provider> for Incomplete {
        async fn generate(
            self,
            _: &Provider,
            _: &mut Budget,
            _: jillclimb_heap::Strings<'_>,
            output: &mut jillclimb_heap::UnitWriter<'_>,
        ) -> Result<(), Fault<ParseBoolError>> {
            output.push(1).unwrap();
            match self {
                Self::Suspend => pending().await,
                Self::Short => Ok(()),
            }
        }
    }

    let host = Provider::default();
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    finish(heap.reserve(&host, &mut budget, 1, 2)).unwrap();
    {
        let task = heap.generate_string_funded(&host, &mut budget, 2, Incomplete::Suspend);
        let mut cx = Context::from_waker(Waker::noop());
        assert!(pin!(task).poll(&mut cx).is_pending());
    }
    assert_eq!(
        finish(heap.generate_string_funded(&host, &mut budget, 2, Incomplete::Short)),
        Err(Fault::InvalidState)
    );
    assert_eq!(heap.slot_count(), Ok(0));
    let id = heap.intern(&host, &mut budget, &[3, 4]).unwrap();
    assert_eq!(heap.string(id).unwrap(), [3, 4]);
}

/// Reserved string storage cannot be lent or published under a second payer.
#[test]
fn string_payer() {
    let host = Provider::default();
    let mut heap = Heap::new();
    let mut owner = Budget::new(&Policy::default());
    let mut peer = Budget::new(&Policy::default());
    finish(heap.reserve(&host, &mut owner, 8, 10)).unwrap();
    let text = jillclimb_utf16::EncodedUnits::from_le_bytes(b"x\0y\0").unwrap();
    assert_eq!(
        heap.intern_literal(&host, &mut peer, text),
        Err(Fault::InvalidState)
    );
    let id = heap.intern(&host, &mut owner, &[1, 2, 3]).unwrap();
    host.cancelled.store(true, Relaxed);
    assert_eq!(owner.check(&host), Err(Fault::Cancelled));
    host.cancelled.store(false, Relaxed);
    assert_eq!(
        heap.intern(&host, &mut peer, &[4, 5]),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        finish(heap.intern_slice(&host, &mut peer, id, 0..2)),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.create_string(&host, &mut peer, 2, |_, _, _| unreachable!()),
        Err(Fault::InvalidState)
    );
    assert_eq!(peer.used(Resource::Fuel), 0);
    assert_eq!(heap.slot_count(), Ok(1));
    assert_eq!(heap.string(id).unwrap(), [1, 2, 3]);
    assert_eq!(owner.check(&host), Err(Fault::Cancelled));
}

/// A failed batch can neither expose a new reference through an old object
/// nor restore work fuel. A successful batch retains interned lone surrogates.
#[test]
fn rollback() {
    let host = Provider::default();
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    finish(heap.reserve(&host, &mut budget, 8, 10)).unwrap();
    let object = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let text = heap.intern(&host, &mut budget, &[0xd800]).unwrap();
    let fuel = budget.used(Resource::Fuel);
    let unpublished;
    {
        let mut batch = heap.batch();
        unpublished = batch
            .create_string(&host, &mut budget, 3, |strings, dest, _| {
                assert_eq!(strings.get(text), Some(&[0xd800][..]));
                assert_eq!(dest, [0, 0, 0]);
                dest[0] = 0xdc00;
                Ok(2)
            })
            .unwrap();
        assert_eq!(
            batch.define(
                &host,
                &mut budget,
                object,
                PropertyKey::String(text),
                Partial::value(Value::String(unpublished))
            ),
            Err(Fault::InvalidState)
        );
    }
    assert!(budget.used(Resource::Fuel) > fuel);
    assert_eq!(heap.string(unpublished), Err(Fault::InvalidState));
    assert_eq!(
        heap.string(StringId::new(object.index())),
        Err(Fault::InvalidState)
    );
    let mut batch = heap.batch();
    let next = batch.intern(&host, &mut budget, &[0xdfff]).unwrap();
    batch.commit();
    assert_eq!(heap.string(next).unwrap(), [0xdfff]);
    assert_eq!(heap.find(&host, &mut budget, &[0xdc00, 0]).unwrap(), None);
}

/// A failed registration rolls back its object and preserves earlier sites.
/// A cache hit still observes cancellation and the current fuel policy.
#[test]
fn template_publication() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
        finish(heap.reserve(&host, &mut budget, roots + 20, 6)).unwrap();
        heap.initialize_roots(&host, &mut budget).unwrap();
        let prototype = heap
            .create_object(
                &host,
                &mut budget,
                ObjectKind::Array {
                    length: 0,
                    writable: true,
                },
                None,
            )
            .unwrap();
        heap.install_intrinsic(Intrinsic::ArrayPrototype, prototype)
            .unwrap();
        let site = jillclimb_heap::TemplateSite {
            program: 3,
            target: 5,
        };
        let length = NonZeroU32::new(2).unwrap();
        let part = |index| {
            let text = jillclimb_utf16::EncodedUnits::from_le_bytes(b"x\0").unwrap();
            Ok(jillclimb_heap::TemplateStrings {
                cooked: (index == 0).then_some(text),
                raw: text,
            })
        };
        let slots = heap.slot_count().unwrap();
        assert_eq!(
            finish(heap.create_template(&host, &mut budget, site, length, |i| {
                if i == 1 {
                    Err(Fault::InvalidState)
                } else {
                    part(i)
                }
            })),
            Err(Fault::InvalidState)
        );
        assert_eq!(heap.slot_count().unwrap(), slots);
        assert_eq!(finish(heap.template(&host, &mut budget, site)), Ok(None));
        let array = finish(heap.create_template(&host, &mut budget, site, length, part)).unwrap();
        let slots = heap.slot_count().unwrap();
        assert_eq!(
            finish(heap.create_template(&host, &mut budget, site, length, part)),
            Err(Fault::InvalidState)
        );
        assert_eq!(heap.slot_count().unwrap(), slots);
        let mut peer = Budget::new(&policy);
        assert_eq!(
            finish(heap.template(&host, &mut peer, site)),
            Err(Fault::InvalidState)
        );
        assert_eq!(peer.used(Resource::Fuel), 0);
        peer.check(&host).unwrap();
        assert_eq!(
            finish(heap.template(&host, &mut budget, site)),
            Ok(Some(array))
        );
        let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
        let (mut input, mut staging) =
            Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
        let restored = finish(Heap::stage_snapshot(
            &host,
            &mut staging,
            &mut input,
            |_| Ok(true),
        ))
        .unwrap();
        let mut parts = 0;
        restored
            .check_templates(&mut input, |_, item| {
                assert_eq!(item.site, site);
                assert_eq!(item.raw, &[u16::from(b'x')]);
                assert_eq!(item.cooked, (item.index == 0).then_some(item.raw));
                parts += 1;
                Ok(())
            })
            .unwrap();
        assert_eq!(parts, length.get());
        input.finish().unwrap();
        drop(restored);
        let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
        let (mut input, mut staging) =
            Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
        assert!(matches!(
            finish(Heap::read_snapshot(&host, &mut staging, &mut input)),
            Err(SnapshotError::Invalid)
        ));
        assert_eq!(staging.used(Resource::MemoryBytes), 0);
        assert_eq!(
            finish(heap.template(
                &host,
                &mut budget,
                jillclimb_heap::TemplateSite { program: 4, ..site }
            )),
            Ok(None)
        );
        // A displaced head cannot hide a cached site or serialize a false order.
        let other = jillclimb_heap::TemplateSite { program: 4, ..site };
        let peer = finish(heap.create_template(&host, &mut budget, other, length, part)).unwrap();
        let rows = Some((slots as usize - 1, heap.slot_count().unwrap() as usize - 1));
        *host.swap.lock().unwrap() = rows;
        heap.create_symbol(&host, &mut budget, None).unwrap();
        assert_eq!(
            finish(heap.template(&host, &mut budget, other)),
            Err(Fault::InvalidState)
        );
        let mut data = Packet::default();
        let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
        assert!(matches!(
            heap.write_snapshot(&mut out),
            Err(SnapshotError::Fault(Fault::InvalidState))
        ));
        *host.swap.lock().unwrap() = rows;
        heap.create_symbol(&host, &mut budget, None).unwrap();
        assert_eq!(
            finish(heap.template(&host, &mut budget, other)),
            Ok(Some(peer))
        );
        assert_eq!(
            finish(heap.template(&host, &mut budget, site)),
            Ok(Some(array))
        );
        let mut restricted = policy;
        restricted.set(Resource::Fuel, Limit::Finite(0));
        let mut restricted = Budget::new(&restricted);
        let copy = finish(heap.duplicate(&host, restricted.host_setup().budget())).unwrap();
        assert_eq!(
            finish(copy.template(&host, &mut restricted, site)),
            Err(Fault::Exhausted(Resource::Fuel))
        );
        host.cancelled.store(true, Relaxed);
        assert_eq!(
            finish(heap.template(&host, &mut budget, site)),
            Err(Fault::Cancelled)
        );
    }
}

fn stage_method(
    host: &Provider,
    budget: &mut Budget,
    heap: &mut Heap<Provider>,
    mut kind: ObjectKind,
) -> ObjectId {
    let ObjectKind::Function { home, .. } = &mut kind else {
        panic!("expected a method")
    };
    let target = home.take().unwrap();
    let mut batch = heap.batch();
    let id = batch.create_object(host, budget, kind, None).unwrap();
    batch.set_home(id, FunctionHome::Method(target)).unwrap();
    batch.commit();
    id
}

/// A batch may bind a new function once. Rolling back its home leaves
/// published functions unchanged even when the same slot is reused.
#[test]
fn home_publication() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
        let kind = ObjectKind::Function {
            program: 0,
            function: 0,
            environment: 0,
            home: None,
        };
        let home = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let first = heap.create_object(&host, &mut budget, kind, None).unwrap();
        let mut batch = heap.batch();
        assert_eq!(
            batch.set_home(first, FunctionHome::Method(home)),
            Err(Fault::InvalidState)
        );
        let second = batch.create_object(&host, &mut budget, kind, None).unwrap();
        assert_eq!(
            batch.set_home(second, FunctionHome::Method(second)),
            Err(Fault::InvalidState)
        );
        batch.set_home(second, FunctionHome::Method(home)).unwrap();
        assert_eq!(
            batch.set_home(second, FunctionHome::Method(first)),
            Err(Fault::InvalidState)
        );
        assert_eq!(batch.home(second), Ok(Some(home)));
        drop(batch);
        assert_eq!(heap.home(first), Ok(None));
        assert_eq!(heap.home(second), Err(Fault::InvalidState));
        let mut batch = heap.batch();
        let reused = batch.create_object(&host, &mut budget, kind, None).unwrap();
        assert_eq!(reused, second);
        batch.set_home(reused, FunctionHome::Method(first)).unwrap();
        batch.commit();
        assert_eq!(heap.home(reused), Ok(Some(first)));
    }
}

/// An ordinary object cannot lose its brand once a method uses it as its home.
#[test]
fn retained_home() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
        let home = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let function = |environment, home| ObjectKind::Function {
            program: 0,
            function: 0,
            environment,
            home,
        };
        let mut batch = heap.batch();
        let method = batch
            .create_object(&host, &mut budget, function(0, None), None)
            .unwrap();
        batch.set_home(method, FunctionHome::Method(home)).unwrap();
        batch.commit();
        let change = heap.replace_kind(&host, &mut budget, home, ObjectKind::Error);
        let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
        let (mut input, mut restored) =
            Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
        let result = finish(Heap::stage_snapshot(
            &host,
            &mut restored,
            &mut input,
            |kind| Ok(matches!(kind, ObjectKind::Function { .. })),
        ));

        input.finish().unwrap();
        assert_eq!(change, Err(Fault::InvalidState));
        let mut resumed = result.unwrap();
        for (heap, budget) in [(&mut heap, &mut budget), (&mut resumed, &mut restored)] {
            assert_eq!(
                heap.replace_kind(&host, budget, method, function(1, Some(home))),
                Err(Fault::InvalidState)
            );
            assert_eq!(
                heap.replace_kind(&host, budget, home, ObjectKind::Error),
                Err(Fault::InvalidState)
            );
            assert_eq!(heap.kind(method), Ok(function(0, Some(home))));
        }
    }
}

/// A class cannot inherit a guessed or writable prototype as its home.
/// A retry against the fixed descriptor sees the original object.
#[test]
fn class_home_binding() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 6, 9)).unwrap();
        let mut batch = heap.batch();
        let class = batch
            .create_object(
                &host,
                &mut budget,
                ObjectKind::Function {
                    program: 0,
                    function: 0,
                    environment: 0,
                    home: None,
                },
                None,
            )
            .unwrap();
        let other = batch
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let prototype = batch
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        assert_eq!(
            batch.set_home(class, FunctionHome::Method(prototype)),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            batch.set_home(class, FunctionHome::Class),
            Err(Fault::InvalidState)
        );
        let key = PropertyKey::String(batch.intern_str(&host, &mut budget, "prototype").unwrap());
        for writable in [true, false] {
            let data = Descriptor {
                configurable: false,
                enumerable: false,
                kind: Kind::Data {
                    value: Value::Object(prototype),
                    writable,
                },
            };
            assert!(
                batch
                    .define(&host, &mut budget, class, key, data.into())
                    .unwrap()
            );
            if writable {
                assert_eq!(
                    batch.set_home(class, FunctionHome::Class),
                    Err(Fault::InvalidState)
                );
            }
        }
        let swap = Some((prototype.index() as usize, other.index() as usize));
        *host.swap.lock().unwrap() = swap;
        assert_eq!(
            batch.set_home(class, FunctionHome::Class),
            Err(Fault::InvalidState)
        );
        *host.swap.lock().unwrap() = swap;
        batch.set_home(class, FunctionHome::Class).unwrap();
        batch.commit();
        assert_eq!(heap.home(class), Ok(Some(prototype)));
        assert_eq!(
            heap.replace_kind(&host, &mut budget, prototype, ObjectKind::Error),
            Err(Fault::InvalidState)
        );
    }
}

/// A snapshot can preserve a method home. Self links, missing objects,
/// exotic objects and forward links without a fixed prototype are invalid.
#[test]
fn restored_home() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 4, 0)).unwrap();
        let home = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let other = heap
            .create_object(
                &host,
                &mut budget,
                ObjectKind::Date(jillclimb_date::DateValue::new(
                    jillclimb_date::Time::from_millis(0),
                )),
                None,
            )
            .unwrap();
        let function = |home| ObjectKind::Function {
            program: 0,
            function: 0,
            environment: 0,
            home: Some(home),
        };
        assert_eq!(
            heap.create_object(&host, &mut budget, function(home), None),
            Err(Fault::InvalidState)
        );
        let method = stage_method(&host, &mut budget, &mut heap, function(home));
        let later = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let (saved, checkpoint) = Packet::capture(&host, &budget, &heap);
        let index = saved.0.iter().position(|a| *a == Atom::U8(45)).unwrap() + 4;
        assert_eq!(saved.0[index], Atom::U32(home.index()));
        for id in [home, other, method, later, ObjectId::new(u32::MAX)] {
            assert_eq!(
                heap.replace_kind(&host, &mut budget, method, function(id)),
                Err(Fault::InvalidState)
            );
            let mut data = saved.clone();
            data.0[index] = Atom::U32(id.index());
            let (mut input, mut restored) =
                Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
            let result = finish(Heap::stage_snapshot(
                &host,
                &mut restored,
                &mut input,
                |kind| Ok(matches!(kind, ObjectKind::Function { .. })),
            ));
            if id == home {
                let heap = result.unwrap();
                input.finish().unwrap();
                assert_eq!(heap.home(method), Ok(Some(home)));
            } else {
                assert!(result.is_err());
                assert_eq!(restored.used(Resource::MemoryBytes), 0);
            }
        }
    }
}

/// Field links preserve each class's source order and stay out of own keys.
/// An unauthorized ordinal or mismatched capture discards the initializer.
#[test]
fn instance_fields() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        finish(heap.reserve(&host, &mut budget, 12, 0)).unwrap();
        let closure = |function, environment| ObjectKind::Function {
            program: 0,
            function,
            environment,
            home: None,
        };
        let a = heap
            .create_object(&host, &mut budget, closure(0, 1), None)
            .unwrap();
        let b = heap
            .create_object(&host, &mut budget, closure(0, 1), None)
            .unwrap();
        let key = PropertyKey::Symbol(heap.create_symbol(&host, &mut budget, None).unwrap());
        for (class, index, capture, expected) in [
            (a, 0, 1, true),
            (b, 0, 1, true),
            (a, 0, 1, false),
            (a, 1, 2, false),
            (a, 1, 1, true),
        ] {
            let mut batch = heap.batch();
            let initializer = batch
                .create_object(&host, &mut budget, closure(1, capture), None)
                .unwrap();
            let field = jillclimb_heap::ClassField {
                class,
                key,
                initializer,
            };
            let result = batch.commit_field(&host, &mut budget, field, |ordinal| index == ordinal);
            if expected {
                result.unwrap();
                assert_eq!(
                    heap.class_field(&host, &mut budget, class, index).unwrap(),
                    field
                );
            } else {
                assert_eq!(result, Err(Fault::InvalidState));
                assert_eq!(heap.kind(initializer), Err(Fault::InvalidState));
            }
        }
        assert_ne!(
            heap.class_field(&host, &mut budget, a, 0).unwrap(),
            heap.class_field(&host, &mut budget, a, 1).unwrap()
        );
        assert_eq!(
            heap.class_field(&host, &mut budget, b, 1),
            Err(Fault::InvalidState)
        );
        assert_eq!(heap.own_key_count(&host, &mut budget, a), Ok(0));
        // Exchanging a class's first and last declarations cannot authorize
        // a second field at ordinal one or export the exchanged initializers.
        let first = heap.class_field(&host, &mut budget, a, 0).unwrap();
        let last = heap.class_field(&host, &mut budget, a, 1).unwrap();
        let swap = Some((
            first.initializer.index() as usize + 1,
            last.initializer.index() as usize + 1,
        ));
        *host.swap.lock().unwrap() = swap;
        let mut batch = heap.batch();
        let initializer = batch
            .create_object(&host, &mut budget, closure(2, 1), None)
            .unwrap();
        let duplicate = jillclimb_heap::ClassField {
            initializer,
            ..last
        };
        assert_eq!(
            batch.commit_field(&host, &mut budget, duplicate, |n| n == 1),
            Err(Fault::InvalidState)
        );
        assert_eq!(heap.kind(initializer), Err(Fault::InvalidState));
        assert_eq!(
            heap.class_field(&host, &mut budget, a, 0),
            Err(Fault::InvalidState)
        );
        let mut damaged = Packet::default();
        let mut out = Encoder::new(&host, &mut damaged, &budget, 1).unwrap();
        assert_eq!(
            heap.write_snapshot(&mut out),
            Err(SnapshotError::Fault(Fault::InvalidState))
        );
        *host.swap.lock().unwrap() = swap;
        heap.batch()
            .create_object(&host, &mut budget, closure(2, 1), None)
            .unwrap();
        assert_eq!(heap.class_field(&host, &mut budget, a, 1), Ok(last));
        let mut data = Packet::default();
        let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
        heap.write_snapshot(&mut out).unwrap();
        let checkpoint = out.finish().unwrap();
        let (mut input, mut resumed) =
            Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
        let live = host.live.load(Relaxed);
        assert!(matches!(
            finish(Heap::read_snapshot(&host, &mut resumed, &mut input)),
            Err(SnapshotError::Invalid)
        ));
        assert_eq!(host.live.load(Relaxed), live);
        let mut batch = heap.batch();
        let initializer = batch
            .create_object(&host, &mut budget, closure(2, 1), None)
            .unwrap();
        let field = jillclimb_heap::ClassField {
            class: a,
            key,
            initializer,
        };
        host.cancel_on_write.store(true, Relaxed);
        assert_eq!(
            batch.commit_field(&host, &mut budget, field, |index| index == 2),
            Err(Fault::Cancelled)
        );
        assert_eq!(heap.kind(initializer), Err(Fault::InvalidState));
    }
}

/// Replaying a valid ancestor at its own slot must not close a prototype
/// cycle between the last read and the host's writable view.
#[test]
fn prototype_cycle_on_write() {
    const SPARE: usize = 4;
    let host = Provider::default();
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(8 * SPARE));
    let mut heap = Heap::new();
    let mut budget = Budget::new(&policy);
    finish(heap.reserve(&host, &mut budget, SPARE + 1, 0)).unwrap();
    let child = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let old = heap
        .batch()
        .create_object(&host, &mut budget, ObjectKind::Ordinary, Some(child))
        .unwrap();
    let swap = Some((old.index() as usize, SPARE));
    *host.swap.lock().unwrap() = swap;
    let parent = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    assert_eq!(parent, old);
    let middle = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, Some(parent))
        .unwrap();
    *host.swap.lock().unwrap() = swap;
    let change = heap.set_prototype(&host, &mut budget, child, Some(middle));
    assert_eq!(heap.prototype(parent), Ok(Some(child)));
    let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut staging) = Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut staging, &mut input))
        .unwrap_or_else(|error| panic!("prototype change {change:?}, restore {error:?}"));
    assert_eq!(change, Ok(false));
    assert_eq!(restored.prototype(child), Ok(None));

    // Restoring the acyclic chain permits retry for exactly one charge per row.
    *host.swap.lock().unwrap() = swap;
    let spent = budget.used(Resource::Fuel);
    assert_eq!(
        heap.set_prototype(&host, &mut budget, child, Some(middle)),
        Ok(true)
    );
    assert_eq!(budget.used(Resource::Fuel) - spent, 3);

    // An injected cycle outside the receiver must terminate even with spare fuel.
    let other = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    *host.swap.lock().unwrap() = swap;
    assert_eq!(
        heap.set_prototype(&host, &mut budget, other, Some(child)),
        Err(Fault::InvalidState)
    );
    assert_eq!(heap.prototype(other), Ok(None));
    *host.swap.lock().unwrap() = swap;
    assert_eq!(
        heap.set_prototype(&host, &mut budget, other, Some(child)),
        Ok(true)
    );
}

/// Equal local indices do not let a peer task reparent or seal an object.
#[test]
fn prototype_changes_require_the_heap_payer() {
    let host = Provider::default();
    let policy = Policy::permissive();
    let mut heap = Heap::new();
    let mut payer = Budget::new(&policy);
    finish(heap.reserve(&host, &mut payer, 2, 0)).unwrap();
    let parent = heap
        .create_object(&host, &mut payer, ObjectKind::Ordinary, None)
        .unwrap();
    let child = heap
        .create_object(&host, &mut payer, ObjectKind::Ordinary, None)
        .unwrap();
    let mut other = Heap::new();
    let mut peer = Budget::new(&policy);
    finish(other.reserve(&host, &mut peer, 1, 0)).unwrap();
    let alias = other
        .create_object(&host, &mut peer, ObjectKind::Ordinary, None)
        .unwrap();
    assert_eq!(alias, parent);
    let spent = peer.used(Resource::Fuel);
    let reparented = heap.set_prototype(&host, &mut peer, child, Some(alias));
    let sealed = heap.prevent_extensions(&host, &mut peer, child);
    assert_eq!(
        (heap.prototype(child), heap.extensible(child)),
        (Ok(None), Ok(true))
    );
    assert_eq!(reparented, Err(Fault::InvalidState));
    assert_eq!(sealed, Err(Fault::InvalidState));
    assert_eq!(peer.used(Resource::Fuel), spent);
    assert_eq!(
        heap.set_prototype(&host, &mut payer, child, Some(parent)),
        Ok(true)
    );
    heap.prevent_extensions(&host, &mut payer, child).unwrap();
    assert_eq!(heap.prototype(child), Ok(Some(parent)));
    assert_eq!(heap.extensible(child), Ok(false));
}

/// A funded peer cannot redefine, delete, truncate, freeze or publish
/// a staged property. Rejection leaves the array writable by its payer.
#[test]
fn array_edits_require_the_heap_payer() {
    let host = Provider::default();
    let policy = Policy::permissive();
    let mut heap = Heap::new();
    let mut payer = Budget::new(&policy);
    finish(heap.reserve(&host, &mut payer, 4, 1)).unwrap();
    let kind = ObjectKind::Array {
        length: 1,
        writable: true,
    };
    let array = heap.create_object(&host, &mut payer, kind, None).unwrap();
    let key = PropertyKey::String(heap.intern_index(&host, &mut payer, 0).unwrap());
    let mut peer = Budget::new(&policy);
    let mut other = Heap::new();
    finish(other.reserve(&host, &mut peer, 1, 0)).unwrap();
    let data = Descriptor::data(Value::Null);
    assert!(
        heap.define(&host, &mut payer, array, key, data.into())
            .unwrap()
    );
    let changed = Value::Boolean(true);
    let fuel = peer.used(Resource::Fuel);
    assert_eq!(
        heap.define(&host, &mut peer, array, key, Partial::value(changed)),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.delete(&host, &mut peer, array, key),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.set_array_length(&host, &mut peer, array, 0),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.set_integrity(&host, &mut peer, array, Integrity::Frozen),
        Err(Fault::InvalidState)
    );
    let slots = heap.slot_count().unwrap();
    let mut batch = heap.batch();
    batch
        .create_object(&host, &mut payer, ObjectKind::Ordinary, None)
        .unwrap();
    assert_eq!(
        batch.commit_set(&host, &mut peer, array, key, changed),
        Err(Fault::InvalidState)
    );
    assert_eq!(heap.slot_count().unwrap(), slots);
    assert_eq!(peer.used(Resource::Fuel), fuel);
    assert_eq!(heap.kind(array), Ok(kind));
    assert!(heap.extensible(array).unwrap());
    let element = heap.own(&host, &mut payer, array, key).unwrap().unwrap();
    assert!(matches!(
        element.kind,
        Kind::Data {
            value: Value::Null,
            writable: true
        }
    ));
    assert!(heap.set_array_length(&host, &mut payer, array, 0).unwrap());
    assert!(heap.own(&host, &mut payer, array, key).unwrap().is_none());
}

/// Root links are installed once. Prototype mutation rejects cycles,
/// invalid handles and changing the intrinsic object prototype.
#[test]
fn object_graph() {
    let host = Provider::default();
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
    finish(heap.reserve(&host, &mut budget, roots + 10, 10)).unwrap();
    heap.initialize_roots(&host, &mut budget).unwrap();
    let base = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::ObjectPrototype, base)
        .unwrap();
    let parent = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let child = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, Some(parent))
        .unwrap();
    assert!(
        !heap
            .set_prototype(&host, &mut budget, base, Some(parent))
            .unwrap()
    );
    assert!(
        !heap
            .set_prototype(&host, &mut budget, parent, Some(child))
            .unwrap()
    );
    assert_eq!(
        heap.install_intrinsic(Intrinsic::ObjectPrototype, parent),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.set_prototype(&host, &mut budget, parent, Some(ObjectId::new(u32::MAX))),
        Err(Fault::InvalidState)
    );
    let symbol = heap.create_symbol(&host, &mut budget, None).unwrap();
    let key = PropertyKey::Symbol(symbol);
    assert!(
        heap.define(
            &host,
            &mut budget,
            parent,
            key,
            Descriptor::data(Value::Object(child)).into()
        )
        .unwrap()
    );
    assert!(
        matches!(heap.lookup(&host,&mut budget,child,key).unwrap().unwrap().kind,Kind::Data{value:Value::Object(id),..} if id==child)
    );
    assert!(heap.delete(&host, &mut budget, parent, key).unwrap());
    assert!(
        heap.lookup(&host, &mut budget, child, key)
            .unwrap()
            .is_none()
    );
    heap.prevent_extensions(&host, &mut budget, child).unwrap();
    assert!(
        !heap
            .define(&host, &mut budget, child, key, Partial::default())
            .unwrap()
    );
}

/// A large sparse index updates array length without materializing holes.
#[test]
fn sparse_array() {
    let host = Provider::default();
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    finish(heap.reserve(&host, &mut budget, 4, 16)).unwrap();
    let array = heap
        .create_object(
            &host,
            &mut budget,
            ObjectKind::Array {
                length: 0,
                writable: true,
            },
            None,
        )
        .unwrap();
    let index = PropertyKey::String(heap.intern_index(&host, &mut budget, u32::MAX - 1).unwrap());
    let length = PropertyKey::String(heap.intern_str(&host, &mut budget, "length").unwrap());
    assert!(
        heap.define(
            &host,
            &mut budget,
            array,
            index,
            Partial::value(Value::Null)
        )
        .unwrap()
    );
    assert_eq!(
        heap.kind(array).unwrap(),
        ObjectKind::Array {
            length: u32::MAX,
            writable: true
        }
    );
    assert!(!heap.delete(&host, &mut budget, array, length).unwrap());
    assert!(!heap.delete(&host, &mut budget, array, index).unwrap());
}

/// Ordinary symbols stay unique, even with a registered description. A
/// registry lookup returns the same symbol even without spare capacity.
#[test]
fn registry() {
    let host = Provider::default();
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    finish(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
    let key = heap.intern(&host, &mut budget, &[0xd800]).unwrap();
    assert_eq!(heap.strings().unwrap().get(key), Some(&[0xd800][..]));
    let plain = heap.create_symbol(&host, &mut budget, Some(key)).unwrap();
    let registered = heap.registered_symbol(&host, &mut budget, key).unwrap();
    assert_ne!(plain, registered);
    assert_eq!(heap.symbol(registered), Ok(Some(key)));
    assert_eq!(heap.symbol_key(plain), Ok(None));
    assert_eq!(heap.symbol_key(registered), Ok(Some(key)));
    assert_eq!(
        heap.registered_symbol(&host, &mut budget, key),
        Ok(registered)
    );
}

/// A getter cannot observe a box which an enclosing batch could recycle.
/// A fresh payer cannot publish the slot after its owner is cancelled.
/// Cancellation releases the slot. A successful handoff retains just the
/// published prefix even when a later allocation rolls back.
#[test]
fn getter_publication() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        finish(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
        let kind = ObjectKind::Number(3.0);
        let mut batch = heap.batch();
        let mut inner = batch.batch();
        let id = inner.create_object(&host, &mut budget, kind, None).unwrap();
        assert!(matches!(
            inner.publish_getter(&host, &mut budget, id),
            Err(Fault::InvalidState)
        ));
        drop(inner);
        assert_eq!(
            batch.create_object(&host, &mut budget, kind, None).unwrap(),
            id
        );
        host.cancelled.store(true, Relaxed);
        assert!(matches!(
            batch.publish_getter(&host, &mut budget, id),
            Err(Fault::Cancelled)
        ));
        host.cancelled.store(false, Relaxed);
        let mut replacement = Budget::new(&policy);
        let redirected = batch.publish_getter(&host, &mut replacement, id);
        drop(batch);
        assert_eq!(heap.slot_count(), Ok(0));
        assert!(matches!(redirected, Err(Fault::InvalidState)));
        let mut heap = Heap::new();
        let mut budget = replacement;
        finish(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
        let mut batch = heap.batch();
        assert_eq!(
            batch.create_object(&host, &mut budget, kind, None).unwrap(),
            id
        );
        let pending = batch.publish_getter(&host, &mut budget, id).unwrap();
        assert_eq!(pending.enter(&batch), Err(Fault::InvalidState));
        assert_eq!(
            batch.replace_kind(&host, &mut budget, id, ObjectKind::Error),
            Err(Fault::InvalidState)
        );
        let tail = batch.create_object(&host, &mut budget, kind, None).unwrap();
        drop(batch);
        assert_eq!(pending.enter(&heap), Ok(id));
        assert_eq!(heap.kind(id), Ok(kind));
        assert_eq!(heap.kind(tail), Err(Fault::InvalidState));
    }
}

/// Expanding a prefix after publishing a getter retains the published
/// object while an abandoned suffix remains eligible for rollback.
#[test]
fn published_getter_keeps_the_prefix_growable() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        let mut batch = heap.prefix_batch().unwrap();
        finish(batch.reserve(&host, &mut budget, 1, 0)).unwrap();
        let kind = ObjectKind::Number(3.0);
        let id = batch.create_object(&host, &mut budget, kind, None).unwrap();
        let pending = batch.publish_getter(&host, &mut budget, id).unwrap();
        finish(batch.reserve(&host, &mut budget, 32, 1)).unwrap();
        assert_eq!(
            batch.replace_kind(&host, &mut budget, id, ObjectKind::Error),
            Err(Fault::InvalidState)
        );
        let tail = batch.create_object(&host, &mut budget, kind, None).unwrap();
        drop(batch);
        assert_eq!(pending.enter(&heap), Ok(id));
        assert_eq!(heap.kind(id), Ok(kind));
        assert_eq!(heap.kind(tail), Err(Fault::InvalidState));
    }
}

/// Publishing an object and an existing property's final value is one
/// transition. A nested batch cannot use it to escape its enclosing floor.
#[test]
fn batch_publication() {
    let host = Provider::default();
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    finish(heap.reserve(&host, &mut budget, 4, 9)).unwrap();
    let owner = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let key = PropertyKey::String(heap.intern_str(&host, &mut budget, "lastIndex").unwrap());
    assert!(
        heap.define(
            &host,
            &mut budget,
            owner,
            key,
            Descriptor::data(Value::Null).into()
        )
        .unwrap()
    );
    let mut batch = heap.batch();
    let mut nested = batch.batch();
    let id = nested
        .create_object(&host, &mut budget, ObjectKind::Error, None)
        .unwrap();
    assert_eq!(
        nested.commit_set(&host, &mut budget, owner, key, Value::Object(id)),
        Err(Fault::InvalidState)
    );
    assert_eq!(batch.kind(id), Err(Fault::InvalidState));
    let id = batch
        .create_object(&host, &mut budget, ObjectKind::Error, None)
        .unwrap();
    batch
        .commit_set(&host, &mut budget, owner, key, Value::Object(id))
        .unwrap();
    let property = heap.own(&host, &mut budget, owner, key).unwrap().unwrap();
    assert!(
        matches!(property.kind,Kind::Data{value:Value::Object(current),writable:true} if current==id)
    );
    assert_eq!(heap.kind(id), Ok(ObjectKind::Error));
}

/// Well-known roots must not alias registry identities.
#[test]
fn root_has_unique_identity() {
    let host = Provider::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    let name = WellKnownSymbol::Iterator;
    let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
    finish(heap.reserve(&host, &mut budget, roots + 4, 2 * name.description().len())).unwrap();
    heap.initialize_roots(&host, &mut budget).unwrap();
    let key = heap
        .intern_str(&host, &mut budget, name.description())
        .unwrap();
    let registered = heap.registered_symbol(&host, &mut budget, key).unwrap();
    // A nested batch cannot publish a link across its rollback boundary.
    assert!(matches!(
        heap.batch().create_well_known(&host, &mut budget, name),
        Err(Fault::InvalidState)
    ));
    let before = heap.slot_count().unwrap();
    let mut interrupted = Budget::new(&policy);
    let mut copy = finish(heap.duplicate(&host, interrupted.host_setup().budget())).unwrap();
    host.cancel_on_write.store(true, Relaxed);
    assert!(matches!(
        copy.create_well_known(&host, &mut interrupted, name),
        Err(Fault::Cancelled)
    ));
    host.cancelled.store(false, Relaxed);
    assert_eq!(copy.slot_count().unwrap(), before);
    assert!(interrupted.used(Resource::Fuel) > 0);
    // Minting through the root costs precisely the original two operations.
    let start = budget.used(Resource::Fuel);
    {
        let mut batch = heap.batch();
        let text = batch
            .intern_str(&host, &mut budget, name.description())
            .unwrap();
        batch.create_symbol(&host, &mut budget, Some(text)).unwrap();
    }
    let spent = budget.used(Resource::Fuel);
    let id = heap.create_well_known(&host, &mut budget, name).unwrap();
    assert_eq!(budget.used(Resource::Fuel) - spent, spent - start);
    let installed = heap.slot_count().unwrap();
    assert_eq!(heap.symbol_key(id).unwrap(), None);
    assert_eq!(heap.symbol(id).unwrap(), Some(key));
    assert!(matches!(
        heap.create_well_known(&host, &mut budget, name),
        Err(Fault::InvalidState)
    ));
    let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
    drop(heap);
    let (mut input, mut staging) = Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut staging, &mut input)).unwrap();
    assert_eq!(restored.well_known(name).unwrap(), id);
    assert_eq!(restored.slot_count().unwrap(), installed);
    assert_ne!(id, registered);
}

/// A cancellation observed during the final host view leaves root storage
/// unpublished. Initializing an already published root table would fail.
#[test]
fn cancelled_root_publication() {
    let host = Provider::default();
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::permissive());
    let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
    finish(heap.reserve(&host, &mut budget, roots, 0)).unwrap();
    host.cancel_on_write.store(true, Relaxed);
    assert_eq!(
        heap.initialize_roots(&host, &mut budget),
        Err(Fault::Cancelled)
    );
    host.cancelled.store(false, Relaxed);
    let mut inspection = Budget::new(&Policy::permissive());
    assert_eq!(heap.slot_count().unwrap(), 0);
    assert_eq!(
        heap.initialize_roots(&host, &mut inspection),
        Err(Fault::InvalidState)
    );
    assert_eq!(inspection.used(Resource::Fuel), 0);
    let mut retry = Heap::new();
    finish(retry.reserve(&host, &mut inspection, roots, 0)).unwrap();
    retry.initialize_roots(&host, &mut inspection).unwrap();
}

/// A final mutable view can coincide with cancellation under either preset.
/// None of these writes may publish new records or change existing ones.
#[test]
fn cancelled_heap_writes() {
    #[derive(Debug)]
    enum Write {
        Register,
        PreventExtensions,
        Prototype,
        Define,
        Update,
        Delete,
        CommitKind,
        CommitSet,
    }

    for policy in [Policy::default(), Policy::permissive()] {
        for write in [
            Write::Register,
            Write::PreventExtensions,
            Write::Prototype,
            Write::Define,
            Write::Update,
            Write::Delete,
            Write::CommitKind,
            Write::CommitSet,
        ] {
            let host = Provider::default();
            let mut heap = Heap::new();
            let mut budget = Budget::new(&policy);
            finish(heap.reserve(&host, &mut budget, 5, 1)).unwrap();
            let owner = heap
                .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
                .unwrap();
            let other = heap
                .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
                .unwrap();
            let label = heap.intern_str(&host, &mut budget, "k").unwrap();
            let key = PropertyKey::String(label);
            let original = Descriptor::data(Value::Null);
            assert!(
                heap.define(&host, &mut budget, owner, key, original.into())
                    .unwrap()
            );
            host.cancel_on_write.store(true, Relaxed);
            let failure = match write {
                Write::Register => heap.registered_symbol(&host, &mut budget, label).err(),
                Write::PreventExtensions => {
                    heap.prevent_extensions(&host, &mut budget, owner).err()
                }
                Write::Prototype => heap
                    .set_prototype(&host, &mut budget, owner, Some(other))
                    .err(),
                Write::Define => heap
                    .define(&host, &mut budget, other, key, original.into())
                    .err(),
                Write::Update => heap
                    .define(
                        &host,
                        &mut budget,
                        owner,
                        key,
                        Partial::value(Value::Undefined),
                    )
                    .err(),
                Write::Delete => heap.delete(&host, &mut budget, owner, key).err(),
                Write::CommitKind => heap
                    .batch()
                    .commit_kind(&host, &mut budget, owner, ObjectKind::Error)
                    .err(),
                Write::CommitSet => heap
                    .batch()
                    .commit_set(&host, &mut budget, owner, key, Value::Object(other))
                    .err(),
            };
            assert_eq!(failure, Some(Fault::Cancelled), "{write:?}");
            host.cancelled.store(false, Relaxed);
            assert_eq!(budget.check(&host), Err(Fault::Cancelled));
            let mut inspection = Budget::new(&policy);
            assert_eq!(heap.kind(owner), Ok(ObjectKind::Ordinary));
            assert_eq!(heap.kind(other), Ok(ObjectKind::Ordinary));
            assert_eq!(heap.extensible(owner), Ok(true));
            assert_eq!(heap.prototype(owner), Ok(None));
            let retained = heap
                .own(&host, &mut inspection, owner, key)
                .unwrap()
                .unwrap();
            assert!(retained.configurable && retained.enumerable);
            assert!(matches!(
                retained.kind,
                Kind::Data {
                    value: Value::Null,
                    writable: true
                }
            ));
            assert!(
                heap.own(&host, &mut inspection, other, key)
                    .unwrap()
                    .is_none()
            );
            assert_eq!(
                heap.find_registered_symbol(&host, &mut inspection, label),
                Ok(None)
            );
        }
    }
}

/// Publishing a descriptor on an older object is atomic. Refusal, an
/// enclosing batch and cancellation leave no reference to staged values.
#[test]
fn batch_definition() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        finish(heap.reserve(&host, &mut budget, 8, 8)).unwrap();
        let owner = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let key = PropertyKey::String(heap.intern_str(&host, &mut budget, "f").unwrap());
        let mut batch = heap.batch();
        let mut nested = batch.batch();
        let text = nested.intern_str(&host, &mut budget, "xx").unwrap();
        assert_eq!(
            nested.commit_define(
                &host,
                &mut budget,
                owner,
                key,
                Partial::value(Value::String(text))
            ),
            Err(Fault::InvalidState)
        );
        assert_eq!(batch.string(text), Err(Fault::InvalidState));
        let original = batch.intern_str(&host, &mut budget, "aa").unwrap();
        assert!(
            batch
                .commit_define(
                    &host,
                    &mut budget,
                    owner,
                    key,
                    Partial::value(Value::String(original))
                )
                .unwrap()
        );
        let mut batch = heap.batch();
        let text = batch.intern_str(&host, &mut budget, "bb").unwrap();
        assert!(
            !batch
                .commit_define(
                    &host,
                    &mut budget,
                    owner,
                    key,
                    Partial::value(Value::String(text))
                )
                .unwrap()
        );
        assert_eq!(heap.string(text), Err(Fault::InvalidState));
        let property = heap.own(&host, &mut budget, owner, key).unwrap().unwrap();
        assert!(
            matches!(property.kind, Kind::Data {value: Value::String(id), writable:false} if id==original)
        );

        let mut batch = heap.batch();
        let text = batch.intern_str(&host, &mut budget, "cc").unwrap();
        host.cancelled.store(true, Relaxed);
        assert_eq!(
            batch.commit_define(
                &host,
                &mut budget,
                owner,
                PropertyKey::String(text),
                Partial::value(Value::Null)
            ),
            Err(Fault::Cancelled)
        );
        assert_eq!(heap.string(text), Err(Fault::InvalidState));
    }
}

/// A template copy pays its receiving host's memory and work costs, and
/// publishes neither buffer until both copies succeed.
#[test]
fn independent_copy() {
    let host = Provider::default();
    let mut heap = Heap::new();
    let mut source = Budget::new(&Policy::default());
    finish(heap.reserve(&host, &mut source, 5, 8)).unwrap();
    let id = heap
        .create_object(&host, &mut source, ObjectKind::Ordinary, None)
        .unwrap();
    let name = heap.intern_index(&host, &mut source, 1024).unwrap();
    let key = PropertyKey::String(name);
    assert!(
        heap.define(
            &host,
            &mut source,
            id,
            key,
            Descriptor::data(Value::Null).into()
        )
        .unwrap()
    );
    for policy in [Policy::default(), Policy::permissive()] {
        let target = Provider::default();
        let mut budget = Budget::new(&policy);
        for boundary in [&target.slots, &target.units] {
            for request in [
                Request::Refuse,
                Request::Short,
                Request::Long,
                Request::Delay,
            ] {
                *boundary.lock().unwrap() = request;
                let value = pin!(heap.duplicate(&target, &mut budget))
                    .poll(&mut Context::from_waker(Waker::noop()));
                match request {
                    Request::Refuse => assert!(matches!(value, Poll::Ready(Err(Fault::Host(_))))),
                    Request::Short | Request::Long => {
                        assert!(matches!(value, Poll::Ready(Err(Fault::Capacity))))
                    }
                    Request::Delay => assert!(value.is_pending()),
                    Request::Ready => unreachable!(),
                }
                *boundary.lock().unwrap() = Request::Ready;
                assert_eq!(target.live.load(Relaxed), 0);
                assert_eq!(budget.used(Resource::MemoryBytes), 0);
            }
        }
        let mut copy = finish(heap.duplicate(&target, &mut budget)).unwrap();
        assert_eq!(
            budget.used(Resource::MemoryBytes),
            source.used(Resource::MemoryBytes)
        );
        assert_eq!(copy.find_index(&target, &mut budget, 1024), Ok(Some(name)));
        assert!(copy.delete(&target, &mut budget, id, key).unwrap());
        assert!(heap.own(&host, &mut source, id, key).unwrap().is_some());
    }
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(3));
    let mut budget = Budget::new(&policy);
    assert!(matches!(
        finish(heap.duplicate(&host, &mut budget)),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
    assert_eq!(host.live.load(Relaxed), 2);
}

/// Duplication rechecks each live source view, charges only copied entries
/// and releases both reservations on a changed view or a partial copy.
#[test]
fn duplicate_checks_each_live_prefix() {
    for policy in [Policy::default(), Policy::permissive()] {
        let source = Provider::default();
        let mut original = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&source, &mut original, 5, 1024)).unwrap();
        let units = [0xd800, 0x61, 0xdc00].repeat(171);
        let id = heap.intern(&source, &mut original, &units).unwrap();
        let target = Provider::default();
        for read in [1, 2] {
            let mut budget = Budget::new(&policy);
            source.short_read.store(read, Relaxed);
            assert!(matches!(
                finish(heap.duplicate(&target, &mut budget)),
                Err(Fault::Capacity)
            ));
            assert_eq!(source.short_read.load(Relaxed), 0);
            assert_eq!(budget.used(Resource::Fuel), read - 1);
            assert_eq!(budget.used(Resource::MemoryBytes), 0);

            assert_eq!(target.live.load(Relaxed), 0);
            assert_eq!(heap.string(id).unwrap(), units);
        }
        let mut limited = policy;
        limited.set(Resource::Fuel, Limit::Finite(513));
        let mut budget = Budget::new(&limited);
        assert!(matches!(
            finish(heap.duplicate(&target, &mut budget)),
            Err(Fault::Exhausted(Resource::Fuel))
        ));
        assert_eq!(budget.used(Resource::Fuel), 513);

        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        assert_eq!(target.live.load(Relaxed), 0);
        limited.set(Resource::Fuel, Limit::Finite(514));
        let mut budget = Budget::new(&limited);
        let copy = finish(heap.duplicate(&target, &mut budget)).unwrap();
        assert_eq!(budget.used(Resource::Fuel), 514);
        assert_eq!(
            budget.used(Resource::MemoryBytes),
            original.used(Resource::MemoryBytes)
        );
        drop(heap);
        assert_eq!(source.live.load(Relaxed), 0);
        assert_eq!(copy.string(id).unwrap(), units);
        drop(copy);
        assert_eq!(target.live.load(Relaxed), 0);
    }
}

/// Property names use exact unsigned decimal spellings through the largest
/// representable index, including values above Number's integer precision.
#[test]
fn index_names() {
    for i in [0, 1, 999, 1000, usize::MAX] {
        let mut buffer = [0; 20];
        assert_eq!(
            String::from_utf16(jillclimb_heap::index_units(i, &mut buffer).unwrap()).unwrap(),
            i.to_string()
        );
    }
}

/// Single units are canonical immutable literals even with zero heap
/// storage. Forged IDs adjacent to their range remain invalid.
#[test]
fn all_units() {
    let host = Provider::default();
    let mut policy = Policy::default();
    policy.set(Resource::MemoryBytes, Limit::Finite(0));
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    for unit in 0..=u16::MAX {
        let id = heap.intern(&host, &mut budget, &[unit]).unwrap();
        assert_eq!(heap.find(&host, &mut budget, &[unit]), Ok(Some(id)));
        assert_eq!(heap.string(id).unwrap(), [unit]);
    }
    assert_eq!(host.live.load(Relaxed), 0);
    for raw in [0xfffd_ffff, 0xffff_0000, u32::MAX] {
        assert_eq!(heap.string(StringId::new(raw)), Err(Fault::InvalidState));
    }
    assert_eq!(
        finish(heap.reserve(&host, &mut budget, 0xfffe_0001, 0)),
        Err(Fault::Overflow)
    );
}

/// A same-length replacement cannot become the permanent spelling on growth.
#[test]
fn growth_keeps_published_units() {
    let read = Arc::new(AtomicUsize::new(0));
    let mut host = Provider {
        replay_units: Some(Arc::clone(&read)),
        ..Provider::default()
    };
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    let units = "length".encode_utf16().collect::<Vec<_>>();
    finish(heap.reserve(&host, &mut budget, 1, units.len())).unwrap();
    let name = heap.intern(&host, &mut budget, &units).unwrap();
    let live = budget.used(Resource::MemoryBytes);
    let fuel = budget.used(Resource::Fuel);
    // Only the existing bank can replay. Its replacement is honest.
    host.replay_units = None;
    read.store(1, Relaxed);
    let growth = finish(heap.reserve(&host, &mut budget, 0, 1));
    read.store(0, Relaxed);
    assert_eq!(heap.string(name).unwrap(), units);
    assert_eq!(growth, Err(Fault::InvalidState));
    // The new bank can also shrink between its grant and location capture.
    host.short_read.store(2, Relaxed);
    assert_eq!(
        finish(heap.reserve(&host, &mut budget, 0, 1)),
        Err(Fault::Capacity)
    );
    assert_eq!(budget.used(Resource::MemoryBytes), live);
    assert_eq!(budget.used(Resource::Fuel), fuel);
    finish(heap.reserve(&host, &mut budget, 0, 1)).unwrap();
    assert_eq!(budget.used(Resource::Fuel), fuel + units.len());
    assert_eq!(heap.string(name).unwrap(), units);
}

/// After a key is found, a same-sized replacement view cannot change
/// whether that key denotes the array length.
#[test]
fn lookup_keeps_the_admitted_spelling() {
    let read = Arc::new(AtomicUsize::new(0));
    let host = Provider {
        replay_units: Some(Arc::clone(&read)),
        ..Provider::default()
    };
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    let text = "length".encode_utf16().collect::<Vec<_>>();
    finish(heap.reserve(&host, &mut budget, 3, text.len())).unwrap();
    let name = heap.intern(&host, &mut budget, &text).unwrap();
    let array = heap
        .create_object(
            &host,
            &mut budget,
            ObjectKind::Array {
                length: 3,
                writable: true,
            },
            None,
        )
        .unwrap();
    let child = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, Some(array))
        .unwrap();
    let key = PropertyKey::String(name);
    assert!(heap.own(&host, &mut budget, array, key).unwrap().is_some());
    read.store(2, Relaxed);
    assert!(
        heap.lookup(&host, &mut budget, array, key)
            .unwrap()
            .is_some()
    );
    read.store(2, Relaxed);
    assert!(
        heap.lookup(&host, &mut budget, child, key)
            .unwrap()
            .is_some()
    );
    read.store(2, Relaxed);
    assert!(
        heap.lookup_units(&host, &mut budget, child, &text)
            .unwrap()
            .is_some()
    );
    read.store(2, Relaxed);
    assert!(
        heap.own_units(&host, &mut budget, array, &text)
            .unwrap()
            .is_some()
    );
}

/// String wrappers expose non-writable indexed UTF-16 units. Reading,
/// compatible redefinition and rejecting deletion need no spare capacity.
#[test]
fn string_exotic_units() {
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 2, 2)).unwrap();
    let input = heap.intern(&host, &mut budget, &[0xd800, 0xdc00]).unwrap();
    let wrapper = heap
        .create_object(&host, &mut budget, ObjectKind::String(input), None)
        .unwrap();
    for (i, unit) in [(0, 0xd800), (1, 0xdc00)] {
        let name = heap.intern_index(&host, &mut budget, i).unwrap();
        let key = PropertyKey::String(name);
        let own = heap.own(&host, &mut budget, wrapper, key).unwrap().unwrap();
        assert!(!own.configurable && own.enumerable);
        let Kind::Data {
            value: Value::String(value),
            writable: false,
        } = own.kind
        else {
            panic!("expected immutable string index")
        };
        assert_eq!(heap.string(value).unwrap(), [unit]);
        assert!(
            heap.define(&host, &mut budget, wrapper, key, own.into())
                .unwrap()
        );
        assert!(
            !heap
                .define(
                    &host,
                    &mut budget,
                    wrapper,
                    key,
                    Partial::value(Value::Null)
                )
                .unwrap()
        );
        assert!(!heap.delete(&host, &mut budget, wrapper, key).unwrap());
    }
}

/// New script globals are invisible on capacity failure, collapse duplicate
/// declarations and never replace an existing non-writable own property.
#[test]
fn global_declarations() {
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    finish(heap.reserve(
        &host,
        &mut budget,
        Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 3,
        0,
    ))
    .unwrap();
    heap.initialize_roots(&host, &mut budget).unwrap();
    let global = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::Global, global).unwrap();
    // An outer rollback must not discard links committed by declarations.
    assert!(matches!(
        heap.batch().global_batch(),
        Err(Fault::InvalidState)
    ));
    let x = heap.intern(&host, &mut budget, &[120]).unwrap();
    let y = heap.intern(&host, &mut budget, &[121]).unwrap();
    let z = heap.intern(&host, &mut budget, &[122]).unwrap();
    let old = PropertyKey::String(x);
    let new = PropertyKey::String(y);
    assert!(
        heap.define(&host, &mut budget, global, old, Partial::value(Value::Null))
            .unwrap()
    );
    {
        let mut batch = heap.global_batch().unwrap();
        assert!(batch.stage_global_var(&host, &mut budget, y).unwrap());
        assert_eq!(
            batch.stage_global_var(&host, &mut budget, z),
            Err(Fault::Capacity)
        );
        assert!(batch.published(&host, &mut budget, y).unwrap().is_none());
    }
    assert!(heap.own(&host, &mut budget, global, new).unwrap().is_none());
    let mut batch = heap.global_batch().unwrap();
    for name in [x, y, y] {
        assert!(batch.stage_global_var(&host, &mut budget, name).unwrap());
    }
    batch.commit(&host, &mut budget).unwrap();
    let property = heap.own(&host, &mut budget, global, new).unwrap().unwrap();
    assert!(!property.configurable && property.enumerable);
    assert!(matches!(
        property.kind,
        Kind::Data {
            value: Value::Undefined,
            writable: true
        }
    ));
    assert!(matches!(
        heap.own(&host, &mut budget, global, old)
            .unwrap()
            .unwrap()
            .kind,
        Kind::Data {
            value: Value::Null,
            writable: false
        }
    ));
    heap.prevent_extensions(&host, &mut budget, global).unwrap();
    let mut batch = heap.global_batch().unwrap();
    assert!(batch.stage_global_var(&host, &mut budget, x).unwrap());
    assert!(!batch.stage_global_var(&host, &mut budget, z).unwrap());
}

/// Replacing a configurable global accessor preserves key order. The write
/// disappears on rollback, including cancellation during the final host view.
#[test]
fn global_functions() {
    global_function_commit(false);
    global_function_commit(true);
}

fn global_function_commit(cancel: bool) {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
        finish(heap.reserve(&host, &mut budget, roots + 5, 0)).unwrap();
        heap.initialize_roots(&host, &mut budget).unwrap();
        let global = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        heap.install_intrinsic(Intrinsic::Global, global).unwrap();
        let [a, b, c, d] =
            [97, 98, 99, 100].map(|unit| heap.intern(&host, &mut budget, &[unit]).unwrap());
        let accessor = Descriptor {
            configurable: true,
            enumerable: false,
            kind: Kind::Accessor {
                get: None,
                set: None,
            },
        };
        let key = PropertyKey::String(a);
        assert!(
            heap.define(&host, &mut budget, global, key, accessor.into())
                .unwrap()
        );
        let mut batch = heap.global_batch().unwrap();
        assert!(batch.stage_eval_var(&host, &mut budget, b).unwrap());
        batch.commit(&host, &mut budget).unwrap();

        let mut peer = Budget::new(&policy);
        let mut batch = heap.global_batch().unwrap();
        assert!(
            batch
                .stage_global_function(&host, &mut budget, a, false)
                .unwrap()
        );
        assert!(
            batch
                .stage_global_function(&host, &mut budget, c, true)
                .unwrap()
        );
        assert!(matches!(
            batch.stage_global_var(&host, &mut budget, d),
            Err(Fault::Capacity)
        ));
        let result = if cancel {
            host.cancel_on_write.store(true, Relaxed);
            let result = batch.commit(&host, &mut budget);
            host.cancelled.store(false, Relaxed);
            assert_eq!(budget.check(&host), Err(Fault::Cancelled));
            result
        } else {
            batch.commit(&host, &mut peer)
        };
        assert!(matches!(
            heap.own(&host, &mut peer, global, key)
                .unwrap()
                .unwrap()
                .kind,
            Kind::Accessor { .. }
        ));
        assert!(
            heap.own(&host, &mut peer, global, PropertyKey::String(c))
                .unwrap()
                .is_none()
        );
        if cancel {
            assert_eq!(result, Err(Fault::Cancelled));
            continue;
        }
        // A peer cannot publish replacements or spend credit on fresh ones.
        assert_eq!(result, Err(Fault::InvalidState));
        let spent = peer.used(Resource::Fuel);
        let mut batch = heap.global_batch().unwrap();
        assert_eq!(
            batch.stage_global_var(&host, &mut peer, d),
            Err(Fault::InvalidState)
        );
        assert_eq!(peer.used(Resource::Fuel), spent);
        assert!(
            batch
                .stage_global_function(&host, &mut budget, a, false)
                .unwrap()
        );
        assert!(
            batch
                .stage_global_function(&host, &mut budget, c, true)
                .unwrap()
        );
        batch.commit(&host, &mut budget).unwrap();
        let mut keys = heap.own_keys(&host, &mut budget, global).unwrap();
        for name in [a, b, c] {
            let key = PropertyKey::String(name);
            assert_eq!(keys.next(&host, &mut budget, &mut heap), Ok(Some(key)));
            let d = heap.own(&host, &mut budget, global, key).unwrap().unwrap();
            assert_eq!(d.configurable, name != a);
            assert!(
                d.enumerable
                    && matches!(
                        d.kind,
                        Kind::Data {
                            writable: true,
                            value: Value::Undefined
                        }
                    )
            );
        }
        assert_eq!(keys.next(&host, &mut budget, &mut heap), Ok(None));
        // The scratch slot is now free for a live entry.
        heap.create_symbol(&host, &mut budget, None).unwrap();
    }
}

/// A non-extensible global still permits replacement of configurable
/// properties. Restricted properties must be enumerable writable data.
#[test]
fn restricted_global_functions() {
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
    finish(heap.reserve(&host, &mut budget, roots + 12, 0)).unwrap();
    heap.initialize_roots(&host, &mut budget).unwrap();
    let global = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::Global, global).unwrap();
    let [ordinary, hidden, fixed, accessor, replaceable, missing] =
        [97, 98, 99, 100, 101, 102].map(|unit| heap.intern(&host, &mut budget, &[unit]).unwrap());
    let data = Descriptor {
        configurable: false,
        ..Descriptor::data(Value::Null)
    };
    for (name, descriptor) in [
        (ordinary, data),
        (
            hidden,
            Descriptor {
                enumerable: false,
                ..data
            },
        ),
        (
            fixed,
            Descriptor {
                kind: Kind::Data {
                    value: Value::Null,
                    writable: false,
                },
                ..data
            },
        ),
        (
            accessor,
            Descriptor {
                kind: Kind::Accessor {
                    get: None,
                    set: None,
                },
                ..data
            },
        ),
        (replaceable, Descriptor::data(Value::Null)),
    ] {
        assert!(
            heap.define(
                &host,
                &mut budget,
                global,
                PropertyKey::String(name),
                descriptor.into()
            )
            .unwrap()
        );
    }
    heap.prevent_extensions(&host, &mut budget, global).unwrap();
    let mut batch = heap.global_batch().unwrap();
    for name in [ordinary, hidden, fixed, accessor, replaceable, missing] {
        assert_eq!(
            batch.stage_global_function(&host, &mut budget, name, true),
            Ok(name == ordinary || name == replaceable)
        );
    }
    batch.commit(&host, &mut budget).unwrap();
    let old = heap
        .own(&host, &mut budget, global, PropertyKey::String(ordinary))
        .unwrap()
        .unwrap();
    assert!(
        !old.configurable
            && matches!(
                old.kind,
                Kind::Data {
                    value: Value::Null,
                    ..
                }
            )
    );
    let new = heap
        .own(&host, &mut budget, global, PropertyKey::String(replaceable))
        .unwrap()
        .unwrap();
    assert!(
        new.configurable
            && matches!(
                new.kind,
                Kind::Data {
                    value: Value::Undefined,
                    ..
                }
            )
    );
}

/// Cancellation before an iterator's final update rolls back its entire
/// batch, including the fresh result, without advancing the iterator.
#[test]
fn cancelled_kind_change() {
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
    let string = heap.intern(&host, &mut budget, &[32]).unwrap();
    let kind = ObjectKind::StringIterator { string, index: 0 };
    let id = heap
        .create_string_iterator(&host, &mut budget, string, None)
        .unwrap();
    let step = heap.string_step(id).unwrap().unwrap();
    let mut batch = heap.batch();
    let result = batch
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    host.cancel_on_write.store(true, Relaxed);
    assert_eq!(
        batch.commit_string_step(&host, &mut budget, step),
        Err(Fault::Cancelled)
    );
    assert_eq!(heap.kind(id), Ok(kind));
    assert_eq!(heap.kind(result), Err(Fault::InvalidState));
}

/// Neither stale pattern references nor nested writes may change a live
/// matcher. Cancellation on the writable host view rolls back both writes.
#[test]
fn recompile_checks_both_destinations() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 8, 16)).unwrap();
    let source = heap.intern_str(&host, &mut budget, "a").unwrap();
    let flags = heap.intern_str(&host, &mut budget, "").unwrap();
    let matcher = heap
        .batch()
        .commit_matcher(&host, &mut budget, None, source, flags, false)
        .unwrap();
    let key = heap
        .find(
            &host,
            &mut budget,
            &jillclimb_heap::LAST_INDEX.map(u16::from),
        )
        .unwrap()
        .unwrap();
    assert!(
        heap.define(
            &host,
            &mut budget,
            matcher,
            PropertyKey::String(key),
            Partial::value(Value::Null)
        )
        .unwrap()
    );
    let (before, _) = Packet::capture(&host, &budget, &heap);
    let stale = StringId::new(matcher.index());
    for (source, flags) in [(stale, flags), (source, stale)] {
        assert_eq!(
            heap.batch()
                .commit_recompile(&host, &mut budget, matcher, source, flags),
            Err(Fault::InvalidState)
        );
    }
    let mut batch = heap.batch();
    let next = batch.intern_str(&host, &mut budget, "b").unwrap();
    assert_eq!(
        batch
            .batch()
            .commit_recompile(&host, &mut budget, matcher, next, flags),
        Err(Fault::InvalidState)
    );
    host.cancel_on_write.store(true, Relaxed);
    assert_eq!(
        batch.commit_recompile(&host, &mut budget, matcher, next, flags),
        Err(Fault::Cancelled)
    );
    host.cancelled.store(false, Relaxed);
    let mut inspection = Budget::new(&policy);
    let copy = finish(heap.duplicate(&host, &mut inspection)).unwrap();
    assert_eq!(Packet::capture(&host, &inspection, &copy).0.0, before.0);
}

/// Neither a slot replacement nor a whole batch can spend a substitute
/// meter to publish a change after the payer has stopped.
#[test]
fn kind_requires_original_payer() {
    let host = Provider::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut other = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
    let owner = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let (mut saved, checkpoint) = Packet::capture(&host, &budget, &heap);
    let mut batch = heap.batch();
    let tail = batch
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    host.cancelled.store(true, Relaxed);
    assert_eq!(budget.check(&host), Err(Fault::Cancelled));
    host.cancelled.store(false, Relaxed);
    let spent = other.used(Resource::Fuel);
    let commit = batch.commit_kind(&host, &mut other, owner, ObjectKind::Error);
    let replace = heap.replace_kind(&host, &mut other, owner, ObjectKind::Error);
    assert_eq!(
        (commit, replace),
        (Err(Fault::InvalidState), Err(Fault::InvalidState))
    );
    assert_eq!(other.used(Resource::Fuel), spent);
    assert_eq!(
        heap.replace_kind(&host, &mut budget, owner, ObjectKind::Error),
        Err(Fault::Cancelled)
    );
    assert_eq!(heap.kind(owner), Ok(ObjectKind::Ordinary));
    assert_eq!(heap.kind(tail), Err(Fault::InvalidState));

    // Restore binds the same slot to the receiving account.
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut saved, &checkpoint, &policy, 1).unwrap();
    let mut restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    assert_eq!(
        restored.replace_kind(&host, &mut budget, owner, ObjectKind::Error),
        Err(Fault::InvalidState)
    );
    let spent = resumed.used(Resource::Fuel);
    restored
        .replace_kind(&host, &mut resumed, owner, ObjectKind::Error)
        .unwrap();
    assert_eq!(restored.kind(owner), Ok(ObjectKind::Error));
    assert_eq!(resumed.used(Resource::Fuel), spent);
}

/// A slot update and the new records publish or roll back together.
#[test]
fn committed_kind() {
    for publish in [false, true] {
        let host = Provider::default();
        let mut budget = Budget::new(&Policy::default());
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
        let owner = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let mut batch = heap.batch();
        let value = batch
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        if publish {
            batch
                .commit_kind(&host, &mut budget, owner, ObjectKind::Error)
                .unwrap();
            batch = heap.batch();
            assert_eq!(
                batch.replace_kind(&host, &mut budget, value, ObjectKind::Error),
                Err(Fault::InvalidState)
            );
        }
        let stray = batch
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        drop(batch);
        assert_eq!(heap.kind(stray), Err(Fault::InvalidState));
        if publish {
            assert_eq!(heap.kind(owner), Ok(ObjectKind::Error));
            assert_eq!(heap.kind(value), Ok(ObjectKind::Ordinary));
        } else {
            assert_eq!(heap.kind(owner), Ok(ObjectKind::Ordinary));
            assert_eq!(heap.kind(value), Err(Fault::InvalidState));
        }
    }
}

/// Publication retains an enclosing batch's write floor and rechecks
/// cancellation after acquiring the final mutable storage view.
#[test]
fn interrupted_kind() {
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
    let owner = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let mut batch = heap.batch();
    let value = batch
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    assert!(matches!(
        batch
            .batch()
            .commit_kind(&host, &mut budget, owner, ObjectKind::Error),
        Err(Fault::InvalidState)
    ));
    host.cancel_on_write.store(true, Relaxed);
    assert!(matches!(
        batch.commit_kind(&host, &mut budget, owner, ObjectKind::Error),
        Err(Fault::Cancelled)
    ));
    assert_eq!(heap.kind(owner), Ok(ObjectKind::Ordinary));
    assert_eq!(heap.kind(value), Err(Fault::InvalidState));
}

/// Making an index non-writable detaches after the last write. An absent
/// value preserves the live parameter rather than the original argument.
#[test]
fn detach_non_writable() {
    for value in [None, Some(Value::Undefined), Some(Value::Number(-0.0))] {
        let mut m = Mapped::new();
        m.heap
            .set_parameter(&m.host, &mut m.budget, m.cell, Value::Boolean(true))
            .unwrap();
        assert_eq!(m.data(), Value::Boolean(true));
        assert!(m.define(Partial {
            change: value.map_or(Change::Writable(false), |value| Change::Data {
                value,
                writable: Some(false)
            }),
            ..Partial::default()
        }));
        let expected = value.unwrap_or(Value::Boolean(true));
        assert!(m.heap.parameter(m.cell).unwrap().same_value(expected));
        m.heap
            .set_parameter(&m.host, &mut m.budget, m.cell, Value::Null)
            .unwrap();
        assert!(m.data().same_value(expected));
    }
}

/// Deletion and conversion to an accessor both detach permanently.
/// Recreating a data property cannot relink the captured parameter.
#[test]
fn detach_on_replacement() {
    for delete in [true, false] {
        let mut m = Mapped::new();
        assert!(m.define(Partial::value(Value::Boolean(false))));
        if delete {
            assert!(
                m.heap
                    .delete(&m.host, &mut m.budget, m.object, m.key)
                    .unwrap()
            );
        } else {
            assert!(m.define(Partial {
                change: Change::Getter(None),
                ..Partial::default()
            }));
        }
        assert!(m.define(Descriptor::data(Value::Null).into()));
        assert_eq!(m.heap.parameter(m.cell).unwrap(), Value::Boolean(false));
        m.heap
            .set_parameter(&m.host, &mut m.budget, m.cell, Value::Undefined)
            .unwrap();
        assert_eq!(m.data(), Value::Null);
    }
}

/// A detached parameter remains live for closures. Neither reopening its
/// map nor replacing the owner may create an unrestorable heap.
#[test]
fn permanent_parameter_owner() {
    let mut m = Mapped::new();
    assert!(
        m.heap
            .delete(&m.host, &mut m.budget, m.object, m.key)
            .unwrap()
    );
    assert!(m.define(Descriptor::data(Value::Boolean(true)).into()));
    assert_eq!(
        m.heap
            .replace_kind(&m.host, &mut m.budget, m.object, ObjectKind::Ordinary),
        Err(Fault::InvalidState)
    );
    assert!(matches!(
        m.heap.parameter_map(m.object, 2),
        Err(Fault::InvalidState)
    ));
    assert_eq!(m.data(), Value::Boolean(true));
    let (mut data, checkpoint) = Packet::capture(&m.host, &m.budget, &m.heap);
    let policy = Policy::default();
    let (mut input, mut resumed) =
        Decoder::new(&m.host, &mut data, &checkpoint, &policy, 1).unwrap();
    let mut restored = finish(Heap::stage_snapshot(
        &m.host,
        &mut resumed,
        &mut input,
        |_| Ok(true),
    ))
    .unwrap();
    input.finish().unwrap();
    assert_eq!(restored.parameter_count(), 1);
    assert_eq!(restored.parameter(m.cell), Ok(Value::Null));
    assert!(matches!(
        restored.parameter_map(m.object, 1),
        Err(Fault::InvalidState)
    ));
}

/// Cancelling publication or abandoning the surrounding batch leaves the same
/// owner and parameter positions available to the retried invocation.
#[test]
fn retry_parameter_group() {
    let mut m = Mapped::new();
    let PropertyKey::String(name) = m.key else {
        unreachable!()
    };
    finish(m.heap.reserve(&m.host, &mut m.budget, 8, 0)).unwrap();
    let (mut data, checkpoint) = Packet::capture(&m.host, &m.budget, &m.heap);
    for publish in [None, Some(false), Some(true)] {
        let mut batch = m.heap.batch();
        let owner = batch
            .create_object(
                &m.host,
                &mut m.budget,
                ObjectKind::Arguments { mapped: true },
                None,
            )
            .unwrap();
        assert!(
            batch
                .define(
                    &m.host,
                    &mut m.budget,
                    owner,
                    m.key,
                    Descriptor::data(Value::Null).into()
                )
                .unwrap()
        );
        let mut map = batch.parameter_map(owner, 2).unwrap();
        let mut attempt = Budget::new(&Policy::default());
        assert_eq!(
            map.link(&m.host, &mut attempt, name),
            Err(Fault::InvalidState)
        );
        assert_eq!(attempt.used(Resource::Fuel), 0);
        assert_eq!(map.heap().parameter_count(), 1);
        let Some(publish) = publish else {
            m.host.cancel_on_write.store(true, Relaxed);
            assert_eq!(
                map.link(&m.host, &mut m.budget, name),
                Err(Fault::Cancelled)
            );
            m.host.cancelled.store(false, Relaxed);
            assert_eq!(map.heap().parameter_count(), 1);
            drop(batch);
            assert_eq!(
                m.heap
                    .set_parameter(&m.host, &mut attempt, m.cell, Value::Boolean(true)),
                Err(Fault::InvalidState)
            );
            assert_eq!(m.heap.parameter(m.cell), Ok(Value::Null));
            assert_eq!(attempt.used(Resource::Fuel), 0);
            let policy = Policy::default();
            let (mut input, mut resumed) =
                Decoder::new(&m.host, &mut data, &checkpoint, &policy, 1).unwrap();
            m.heap = finish(Heap::stage_snapshot(
                &m.host,
                &mut resumed,
                &mut input,
                |_| Ok(true),
            ))
            .unwrap();
            input.finish().unwrap();
            m.budget = resumed;
            continue;
        };
        map.link(&m.host, &mut m.budget, name).unwrap();
        assert_eq!(
            map.link(&m.host, &mut m.budget, name),
            Err(Fault::InvalidState)
        );
        if publish {
            batch.commit();
        }
    }
    assert_eq!(m.heap.parameter_count(), 2);
}

/// Replaying a discarded read-only descriptor with the right key and owner
/// on the final write view must not turn it into a mutable parameter.
#[test]
fn parameter_requires_current_descriptor() {
    let mut m = Mapped::new();
    let PropertyKey::String(name) = m.key else {
        unreachable!()
    };
    finish(m.heap.reserve(&m.host, &mut m.budget, 8, 0)).unwrap();
    let kind = ObjectKind::Arguments { mapped: true };
    let stale = {
        let mut batch = m.heap.batch();
        let owner = batch
            .create_object(&m.host, &mut m.budget, kind, None)
            .unwrap();
        batch
            .create_object(&m.host, &mut m.budget, ObjectKind::Ordinary, None)
            .unwrap();
        let stale = batch.slot_count().unwrap();
        let frozen = Partial::value(Value::Null);
        assert!(
            batch
                .define(&m.host, &mut m.budget, owner, m.key, frozen)
                .unwrap()
        );
        stale
    };
    let owner = m
        .heap
        .create_object(&m.host, &mut m.budget, kind, None)
        .unwrap();
    let live = m.heap.slot_count().unwrap();
    let data = Descriptor::data(Value::Null);
    assert!(
        m.heap
            .define(&m.host, &mut m.budget, owner, m.key, data.into())
            .unwrap()
    );
    let swap = Some((live as usize, stale as usize));
    // A discarded same-key row must never take a live redefinition.
    *m.host.swap.lock().unwrap() = swap;
    let update = Partial::value(Value::Boolean(true));
    assert_eq!(
        m.heap.define(&m.host, &mut m.budget, owner, m.key, update),
        Err(Fault::InvalidState)
    );
    *m.host.swap.lock().unwrap() = swap;
    m.heap
        .set_parameter(&m.host, &mut m.budget, m.cell, Value::Null)
        .unwrap();
    *m.host.swap.lock().unwrap() = swap;
    let mut map = m.heap.parameter_map(owner, 2).unwrap();
    assert_eq!(
        map.link(&m.host, &mut m.budget, name),
        Err(Fault::InvalidState)
    );
    assert_eq!(map.heap().parameter_count(), 1);
    *m.host.swap.lock().unwrap() = swap;
    m.heap
        .set_parameter(&m.host, &mut m.budget, m.cell, Value::Null)
        .unwrap();
    let mut map = m.heap.parameter_map(owner, 2).unwrap();
    let cell = map.link(&m.host, &mut m.budget, name).unwrap();
    assert_eq!(map.heap().parameter(cell), Ok(Value::Null));
}

/// Substituting another parameter on the write view cannot redirect an
/// arguments update. Restoring coherent storage permits the same write.
#[test]
fn reject_substituted_parameter() {
    let mut m = Mapped::new();
    let PropertyKey::String(name) = m.key else {
        unreachable!()
    };
    finish(m.heap.reserve(&m.host, &mut m.budget, 8, 0)).unwrap();
    let other = m
        .heap
        .create_object(
            &m.host,
            &mut m.budget,
            ObjectKind::Arguments { mapped: true },
            None,
        )
        .unwrap();
    assert!(
        m.heap
            .define(
                &m.host,
                &mut m.budget,
                other,
                m.key,
                Descriptor::data(Value::Null).into()
            )
            .unwrap()
    );
    let cell = m
        .heap
        .parameter_map(other, 2)
        .and_then(|mut map| map.link(&m.host, &mut m.budget, name))
        .unwrap();
    let swap = Some((m.cell.index() as usize, cell.index() as usize));
    *m.host.swap.lock().unwrap() = swap;
    let write = Descriptor::data(Value::Number(42.0));
    assert_eq!(
        m.heap
            .define(&m.host, &mut m.budget, m.object, m.key, write.into()),
        Err(Fault::InvalidState)
    );
    assert!(matches!(
        m.heap.own(&m.host, &mut m.budget, m.object, m.key),
        Err(Fault::InvalidState)
    ));
    assert_eq!(m.heap.parameter(m.cell), Err(Fault::InvalidState));
    assert_eq!(m.heap.parameter(cell), Err(Fault::InvalidState));
    assert_eq!(
        m.heap
            .set_parameter(&m.host, &mut m.budget, m.cell, Value::Number(42.0)),
        Err(Fault::InvalidState)
    );
    *m.host.swap.lock().unwrap() = swap;
    m.heap
        .set_parameter(&m.host, &mut m.budget, m.cell, Value::Null)
        .unwrap();
    assert!(m.define(write.into()));
    assert_eq!(m.heap.parameter(m.cell).unwrap(), Value::Number(42.0));
    assert_eq!(m.heap.parameter(cell).unwrap(), Value::Null);
}

/// A discarded row can reuse the same index, owner and key. Its writable
/// attributes cannot authorize a redefinition of the live frozen property.
#[test]
fn redefinition_checks_the_writable_descriptor() {
    const SPARE: usize = 3;
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, SPARE + 1, 1)).unwrap();
    let key = PropertyKey::String(heap.intern_str(&host, &mut budget, "x").unwrap());
    let kind = ObjectKind::Ordinary;
    let (old, index) = {
        let mut batch = heap.batch();
        let id = batch.create_object(&host, &mut budget, kind, None).unwrap();
        let index = batch.slot_count().unwrap();
        assert!(
            batch
                .define(
                    &host,
                    &mut budget,
                    id,
                    key,
                    Descriptor::data(Value::Null).into()
                )
                .unwrap()
        );
        (id, index)
    };
    let swap = Some((index as usize, SPARE));
    *host.swap.lock().unwrap() = swap;
    let id = heap.create_object(&host, &mut budget, kind, None).unwrap();
    assert_eq!(old, id);
    assert_eq!(heap.slot_count().unwrap(), index);
    assert!(
        heap.define(&host, &mut budget, id, key, Partial::value(Value::Null))
            .unwrap()
    );

    // Lend the stale permission for the read and the frozen row for the write.
    let update = Partial::value(Value::Boolean(true));
    for (change, expected) in [
        (update, Err(Fault::InvalidState)),
        (Partial::value(Value::Null), Ok(true)),
    ] {
        *host.swap.lock().unwrap() = swap;
        heap.replace_kind(&host, &mut budget, id, kind).unwrap();
        *host.swap.lock().unwrap() = swap;
        let result = heap.define(&host, &mut budget, id, key, change);
        let live = heap.own(&host, &mut budget, id, key).unwrap().unwrap();
        assert!(!live.configurable && !live.enumerable, "{live:?}");
        assert!(matches!(
            live.kind,
            Kind::Data {
                value: Value::Null,
                writable: false
            }
        ));
        assert_eq!(result, expected);
    }
    assert_eq!(heap.define(&host, &mut budget, id, key, update), Ok(false));
}

/// A property write or deletion must match the key even when both slots
/// belong to the same object in the host's final view.
#[test]
fn reject_substituted_property() {
    let mut m = Mapped::new();
    finish(m.heap.reserve(&m.host, &mut m.budget, 4, 2)).unwrap();
    let mut add = |i| {
        let name = m.heap.intern_index(&m.host, &mut m.budget, i).unwrap();
        let index = m.heap.slot_count().unwrap() as usize;
        let key = PropertyKey::String(name);
        assert!(
            m.heap
                .define(
                    &m.host,
                    &mut m.budget,
                    m.object,
                    key,
                    Descriptor::data(Value::Null).into()
                )
                .unwrap()
        );
        (key, index)
    };
    let (key, first) = add(1);
    let (_, second) = add(2);
    for delete in [false, true] {
        *m.host.swap.lock().unwrap() = Some((first, second));
        let result = if delete {
            m.heap.delete(&m.host, &mut m.budget, m.object, key)
        } else {
            m.heap.define(
                &m.host,
                &mut m.budget,
                m.object,
                key,
                Partial::value(Value::Number(42.0)),
            )
        };
        assert_eq!(result, Err(Fault::InvalidState));
        *m.host.swap.lock().unwrap() = Some((first, second));
        m.heap
            .set_parameter(&m.host, &mut m.budget, m.cell, Value::Null)
            .unwrap();
    }
}

/// Compound writes cannot revive a deleted property and make its recreation unrestorable.
#[test]
fn reject_replaced_data_destination() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    let name = "lastIndex";
    finish(heap.reserve(&host, &mut budget, 5, name.len())).unwrap();
    let regexp = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let input = heap.intern_str(&host, &mut budget, name).unwrap();
    let key = PropertyKey::String(input);
    let data = Descriptor::data(Value::Number(0.0));
    let first = heap.slot_count().unwrap() as usize;
    assert!(
        heap.define(&host, &mut budget, regexp, key, data.into())
            .unwrap()
    );
    assert!(heap.delete(&host, &mut budget, regexp, key).unwrap());
    let second = heap.slot_count().unwrap() as usize;
    assert!(
        heap.define(&host, &mut budget, regexp, key, data.into())
            .unwrap()
    );
    let kind = |done| ObjectKind::RegExpStringIterator {
        regexp,
        input,
        global: false,
        unicode: true,
        done,
    };
    let iter = heap
        .create_regexp_iterator(
            &host,
            &mut budget,
            jillclimb_heap::RegExpIteration {
                regexp,
                input,
                global: false,
                unicode: true,
            },
            None,
        )
        .unwrap();
    let write = (regexp, key, Value::Number(2.0));
    let swap = Some((first, second));
    let before = Packet::capture(&host, &budget, &heap).0;
    // Deletion must not report success after targeting an older tombstone.
    *host.swap.lock().unwrap() = swap;
    let deleted = heap.delete(&host, &mut budget, regexp, key);
    *host.swap.lock().unwrap() = swap;
    heap.replace_kind(&host, &mut budget, regexp, ObjectKind::Ordinary)
        .unwrap();
    assert!(heap.own(&host, &mut budget, regexp, key).unwrap().is_some());
    assert_eq!(deleted, Err(Fault::InvalidState));
    for specialized in [false, true] {
        *host.swap.lock().unwrap() = swap;
        let batch = heap.batch();
        let result = if specialized {
            batch.commit_regexp(&host, &mut budget, None, Some(write), Some(iter))
        } else {
            batch.commit_set(&host, &mut budget, regexp, key, write.2)
        };
        assert_eq!(result, Err(Fault::InvalidState));
        *host.swap.lock().unwrap() = swap;
        heap.replace_kind(&host, &mut budget, regexp, ObjectKind::Ordinary)
            .unwrap();
        assert_eq!(Packet::capture(&host, &budget, &heap).0.0, before.0);
    }
    heap.batch()
        .commit_regexp(&host, &mut budget, None, Some(write), Some(iter))
        .unwrap();
    let (mut packet, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut decoder, mut resumed) =
        Decoder::new(&host, &mut packet, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut decoder)).unwrap();
    decoder.finish().unwrap();
    assert_eq!(restored.kind(iter).unwrap(), kind(true));
    let value = restored
        .own(&host, &mut resumed, regexp, key)
        .unwrap()
        .unwrap();
    assert!(matches!(
        value.kind,
        Kind::Data {
            value: Value::Number(2.0),
            ..
        }
    ));
}

/// A sealed arguments index remains linked through rejected operations.
/// A frozen index retains the parameter's value at the time of the freeze.
#[test]
fn seal_then_freeze_arguments() {
    let mut m = Mapped::new();
    m.heap
        .set_integrity(&m.host, &mut m.budget, m.object, Integrity::Sealed)
        .unwrap();
    assert!(
        !m.heap
            .delete(&m.host, &mut m.budget, m.object, m.key)
            .unwrap()
    );
    assert!(!m.define(Partial {
        change: Change::Getter(None),
        ..Partial::default()
    }));
    m.heap
        .batch()
        .commit_set(&m.host, &mut m.budget, m.object, m.key, Value::Number(2.0))
        .unwrap();
    assert_eq!(m.heap.parameter(m.cell).unwrap(), Value::Number(2.0));
    m.heap
        .set_parameter(&m.host, &mut m.budget, m.cell, Value::Number(3.0))
        .unwrap();
    m.heap
        .set_integrity(&m.host, &mut m.budget, m.object, Integrity::Frozen)
        .unwrap();
    assert!(!m.define(Partial::value(Value::Number(4.0))));
    m.heap
        .set_parameter(&m.host, &mut m.budget, m.cell, Value::Number(5.0))
        .unwrap();
    assert_eq!(m.data(), Value::Number(3.0));
}

/// Duplicate maps, forged IDs and writes into a batch's published prefix
/// must leave the live cell untouched. Cancellation also precedes publication.
#[test]
fn reject_invalid_parameter_writes() {
    let mut m = Mapped::new();
    // Supplying a fresh meter cannot change the captured cell.
    let mut peer = Budget::new(&Policy::permissive());
    assert_eq!(
        m.heap
            .set_parameter(&m.host, &mut peer, m.cell, Value::Boolean(true)),
        Err(Fault::InvalidState)
    );
    assert_eq!(peer.used(Resource::Fuel), 0);
    assert_eq!(m.data(), Value::Null);

    let PropertyKey::String(name) = m.key else {
        panic!("expected index")
    };
    assert_eq!(
        m.heap
            .parameter_map(m.object, 1)
            .and_then(|mut map| map.link(&m.host, &mut m.budget, name)),
        Err(Fault::InvalidState)
    );
    assert!(ParameterId::new(0).is_none());
    let invalid = ParameterId::new(u32::MAX).unwrap();
    assert_eq!(m.heap.parameter(invalid), Err(Fault::InvalidState));
    assert_eq!(
        m.heap.set_parameter(
            &m.host,
            &mut m.budget,
            m.cell,
            Value::Object(ObjectId::new(m.cell.index()))
        ),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        m.heap
            .batch()
            .set_parameter(&m.host, &mut m.budget, m.cell, Value::Undefined),
        Err(Fault::InvalidState)
    );
    m.host.cancelled.store(true, Relaxed);
    assert_eq!(
        m.heap
            .batch()
            .commit_set(&m.host, &mut m.budget, m.object, m.key, Value::Undefined),
        Err(Fault::Cancelled)
    );
    assert_eq!(m.heap.parameter(m.cell).unwrap(), Value::Null);
}

/// The writable private slot must still belong to the selected receiver and name.
#[test]
fn private_field_publication() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 5, 0)).unwrap();
    let kind = ObjectKind::Ordinary;
    let owner = heap.create_object(&host, &mut budget, kind, None).unwrap();
    let other = heap.create_object(&host, &mut budget, kind, None).unwrap();
    let name = jillclimb_value::PrivateId::new(1).unwrap();
    let different = jillclimb_value::PrivateId::new(2).unwrap();
    let first = heap.slot_count().unwrap() as usize;
    let fields = [(owner, name), (other, name), (owner, different)];
    for (id, key) in fields {
        assert_eq!(
            heap.add_private_field(&host, &mut budget, id, key, Value::Null),
            Ok(true)
        );
    }
    // Moving the first field to the head cannot hide the second brand
    // or authorize duplicate installation on the same receiver.
    finish(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
    let swap = Some((first, first + 2));
    *host.swap.lock().unwrap() = swap;
    heap.replace_kind(&host, &mut budget, owner, kind).unwrap();
    assert_eq!(
        heap.add_private_field(&host, &mut budget, owner, different, Value::Undefined),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.private(&host, &mut budget, owner, different),
        Err(Fault::InvalidState)
    );
    let mut damaged = Packet::default();
    let mut out = Encoder::new(&host, &mut damaged, &budget, 1).unwrap();
    assert_eq!(
        heap.write_snapshot(&mut out),
        Err(SnapshotError::Fault(Fault::InvalidState))
    );
    *host.swap.lock().unwrap() = swap;
    heap.replace_kind(&host, &mut budget, owner, kind).unwrap();
    for wrong in [first + 1, first + 2] {
        let swap = Some((first, wrong));
        *host.swap.lock().unwrap() = swap;
        let result = heap.set_private(&host, &mut budget, owner, name, Value::Undefined);
        *host.swap.lock().unwrap() = swap;
        heap.replace_kind(&host, &mut budget, owner, kind).unwrap();
        for (id, key) in fields {
            assert_eq!(
                heap.private(&host, &mut budget, id, key),
                Ok(Some(PrivateElement::Field(Value::Null)))
            );
        }
        assert_eq!(result, Err(Fault::InvalidState));
    }
    assert_eq!(
        heap.set_private(&host, &mut budget, owner, name, Value::Undefined),
        Ok(PrivateSet::Written)
    );
}

/// Completing a private accessor cannot replace another declaration.
/// Rejection discards the staged setter and allows a fresh attempt.
#[test]
fn private_accessor_publication() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 7, 0)).unwrap();
    let guest = |function, home| ObjectKind::Function {
        program: 0,
        environment: 1,
        function,
        home: Some(home),
    };
    let prototype = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let class = stage_method(&host, &mut budget, &mut heap, guest(0, prototype));
    let name = |n| jillclimb_value::PrivateId::new(n).unwrap();
    let [first, second] = [1, 2].map(|n| {
        let mut batch = heap.batch();
        let id = stage_method(&host, &mut budget, &mut batch, guest(n, class));
        let index = batch.slot_count().unwrap() as usize;
        assert_eq!(
            batch.define_private_method(
                &host,
                &mut budget,
                class,
                name(n),
                PrivateDeclaration::Get(id),
                true
            ),
            Ok(true)
        );
        index
    });
    let count = heap.slot_count().unwrap();
    let other = heap.private(&host, &mut budget, class, name(2)).unwrap();
    // Another payer cannot publish the staged setter, even for a valid pair.
    let mut batch = heap.batch();
    let setter = stage_method(&host, &mut budget, &mut batch, guest(3, class));
    assert_eq!(
        batch.define_private_method(
            &host,
            &mut Budget::new(&policy),
            class,
            name(1),
            PrivateDeclaration::Set(setter),
            true
        ),
        Err(Fault::InvalidState)
    );
    assert_eq!(heap.slot_count().unwrap(), count);
    for swap in [Some((first, second)), None] {
        let mut batch = heap.batch();
        let setter = stage_method(&host, &mut budget, &mut batch, guest(3, class));
        *host.swap.lock().unwrap() = swap;
        let result = batch.define_private_method(
            &host,
            &mut budget,
            class,
            name(1),
            PrivateDeclaration::Set(setter),
            true,
        );
        *host.swap.lock().unwrap() = swap;
        heap.replace_kind(&host, &mut budget, prototype, ObjectKind::Ordinary)
            .unwrap();
        assert_eq!(
            heap.private(&host, &mut budget, class, name(2)).unwrap(),
            other
        );
        if swap.is_some() {
            assert_eq!(result, Err(Fault::InvalidState));
            assert_eq!(heap.slot_count().unwrap(), count);
        } else {
            assert_eq!(result, Ok(true));
            assert_eq!(
                heap.set_private(&host, &mut budget, class, name(1), Value::Null),
                Ok(PrivateSet::Setter(setter))
            );
        }
    }
}

/// A foreign payer cannot publish a staged initializer or consult its authorizer.
#[test]
fn field_payer() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 4, 0)).unwrap();
    let closure = |function| ObjectKind::Function {
        program: 0,
        environment: 0,
        function,
        home: None,
    };
    let class = heap
        .create_object(&host, &mut budget, closure(0), None)
        .unwrap();
    let key = PropertyKey::Symbol(heap.create_symbol(&host, &mut budget, None).unwrap());
    for foreign in [true, false] {
        let mut batch = heap.batch();
        let initializer = batch
            .create_object(&host, &mut budget, closure(1), None)
            .unwrap();
        let field = jillclimb_heap::ClassField {
            class,
            key,
            initializer,
        };
        if foreign {
            assert_eq!(
                batch.commit_field(&host, &mut Budget::new(&policy), field, |_| unreachable!()),
                Err(Fault::InvalidState)
            );
            assert_eq!(heap.slot_count(), Ok(2));
        } else {
            batch
                .commit_field(&host, &mut budget, field, |n| n == 0)
                .unwrap();
        }
    }
}

/// Neither addition nor mutation can survive a cancelled host view.
#[test]
fn cancel_private_elements() {
    for policy in [Policy::default(), Policy::permissive()] {
        let name = jillclimb_value::PrivateId::new(1).unwrap();
        for adding in [true, false] {
            let host = Provider::default();
            let mut heap = Heap::new();
            let mut budget = Budget::new(&policy);
            finish(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
            let object = heap
                .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
                .unwrap();
            assert_eq!(
                heap.add_private_field(&host, &mut budget, object, name, Value::Null),
                Err(Fault::Capacity)
            );
            finish(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
            if !adding {
                assert!(
                    heap.add_private_field(&host, &mut budget, object, name, Value::Null)
                        .unwrap()
                );
                assert_eq!(
                    heap.batch()
                        .set_private(&host, &mut budget, object, name, Value::Undefined),
                    Err(Fault::InvalidState)
                );
            }
            let count = heap.slot_count().unwrap();
            let field = heap.private(&host, &mut budget, object, name).unwrap();
            let mut write = |payer: &mut Budget| {
                if adding {
                    heap.add_private_field(&host, payer, object, name, Value::Null)
                        .map(|_| ())
                } else {
                    heap.set_private(&host, payer, object, name, Value::Undefined)
                        .map(|_| ())
                }
            };
            host.cancel_on_write.store(true, Relaxed);
            assert_eq!(write(&mut budget), Err(Fault::Cancelled));
            host.cancelled.store(false, Relaxed);
            assert_eq!(budget.check(&host), Err(Fault::Cancelled));
            // A fresh meter must not revive writes to the cancelled allocation.
            let mut other = Budget::new(&policy);
            assert_eq!(write(&mut other), Err(Fault::InvalidState));
            assert_eq!(other.used(Resource::Fuel), 0);
            assert_eq!(heap.slot_count(), Ok(count));
            assert_eq!(heap.private(&host, &mut other, object, name), Ok(field));
        }
    }
}

/// Radix links preserve decimal keys across collisions without a linear
/// walk through a thousand-entry bucket for every array lookup.
#[test]
fn large_decimal_key_index() {
    const COUNT: usize = 1 << 17;
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, COUNT, 6 * COUNT)).unwrap();
    for i in 0..u32::try_from(COUNT).unwrap() {
        heap.intern_index(&host, &mut budget, i).unwrap();
    }
    let before = budget.used(Resource::Fuel);
    for i in (0..u32::try_from(COUNT).unwrap()).rev() {
        let id = heap.find_index(&host, &mut budget, i).unwrap().unwrap();
        assert!(
            i.to_string()
                .encode_utf16()
                .eq(heap.string(id).unwrap().iter().copied())
        );
    }
    assert!(budget.used(Resource::Fuel) - before < 48 * COUNT);
}

/// Restore derives string search links from logical records and rejects
/// nonadjacent duplicates. All subsequent lookups charge the same work.
#[test]
fn restore_string_index() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 1024, 2048)).unwrap();
        for value in 0..1024u16 {
            heap.intern(&host, &mut budget, &[0xdfff, value]).unwrap();
        }
        let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
        let (mut input, mut resumed) =
            Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
        let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
        input.finish().unwrap();
        for value in (0..1025u16).rev() {
            let text = [0xdfff, value];
            let wanted = heap.find(&host, &mut budget, &text).unwrap();
            assert_eq!(restored.find(&host, &mut resumed, &text), Ok(wanted));
        }
        assert_eq!(budget.used(Resource::Fuel), resumed.used(Resource::Fuel));
    }
    check_image(
        &[
            Record::String { end: 2 },
            Record::String { end: 4 },
            Record::String { end: 6 },
        ],
        &[0xdfff, 4, 0xdfff, 1028, 0xdfff, 4],
        false,
    );
}

/// A suffix must extend an earlier physical string with new units. Restore
/// derives its start and rejects duplicates under either spelling.
#[test]
fn restore_string_prefixes() {
    let string = |end| Record::String { end };
    let append = |end| Record::StringAppend { end };
    let units = [88, 0xd800, 0xdc00, 89];
    check_image(
        &[string(2), Record::Symbol(None), append(3), append(4)],
        &units,
        true,
    );
    check_image(&[append(4)], &units, false);
    check_image(&[string(0), append(4)], &units, false);
    for end in [1, 2, 5, u32::MAX] {
        check_image(&[string(2), append(end)], &units, false);
    }
    check_image(&[string(4), append(4)], &units, false);
    let duplicated = [1, 2, 3, 1, 2, 3];
    check_image(&[string(2), append(3), string(6)], &duplicated, false);
    check_image(&[string(3), string(5), append(6)], &duplicated, false);
}

/// A restored view names a unique multi-unit string within published storage.
/// Only views ending at the physical watermark can take an appended suffix.
#[test]
fn restore_string_views() {
    let string = |end| Record::String { end };
    let view = |start, end| Record::StringView { start, end };
    let append = |end| Record::StringAppend { end };
    let units = [65, 0xd800, 0xdc00, 66, 67, 68];
    check_image(&[string(4), view(1, 3), string(6)], &units, true);
    check_image(&[string(4), view(2, 4), append(6)], &units, true);
    check_image(&[string(4), view(1, 3), append(6)], &units, false);
    check_image(&[view(0, 2), string(6)], &units, false);
    check_image(&[string(4), view(3, 5), string(6)], &units, false);
    for (start, end) in [(4, 3), (2, 2), (1, 2), (0, 6), (1, u32::MAX)] {
        check_image(&[string(6), view(start, end)], &units, false);
    }
    check_image(&[string(4), view(0, 2), view(2, 4)], &[1, 2, 1, 2], false);
}

/// After the first view, the deferred index must enforce the same spelling
/// and prefix rules as immediate interning, including on a digest collision.
#[test]
fn deferred_string_index() {
    let string = |end| Record::String { end };
    let view = |start, end| Record::StringView { start, end };
    let append = |end| Record::StringAppend { end };
    let units = [41727, 16531, 0, 0xd800];
    check_image(&[string(4), view(0, 2), view(2, 4)], &units, true);
    check_image(&[string(4), view(0, 2), string(4)], &units, true);
    check_image(&[string(3), view(1, 3), string(4)], &units, false);
    check_image(
        &[string(3), view(1, 3), string(3), append(4)],
        &units,
        false,
    );
    check_image(&[string(4), view(2, 4), append(4)], &units, false);
    check_image(&[string(4), view(0, 2), string(2)], &units, false);
    check_image(&[string(4), view(0, 2), string(5)], &units, false);
    let repeated = [1, 2, 3, 1, 2, 3];
    check_image(&[string(3), view(0, 2), string(6)], &repeated, false);
    check_image(
        &[string(3), string(6), view(4, 6), append(7)],
        &[1, 2, 3, 4, 1, 2, 3],
        false,
    );
}

/// A collision chain can exhaust the cheap comparison allowance. The
/// fallback must still reject a duplicate at a different physical offset
/// and refund scratch on success and failure.
#[test]
fn restore_colliding_views() {
    let a = [41727, 16531];
    let b = [0, 0xd800];
    let mut units = a.repeat(63);
    units.extend(b);
    units.extend(a.repeat(63));
    let mut records = vec![Record::String { end: 254 }];
    for i in 0..64 {
        records.push(Record::StringView {
            start: 2 * i,
            end: 2 * i + 128,
        });
    }
    records.push(Record::StringView { start: 0, end: 5 });
    check_image(&records, &units, true);
    records.push(Record::StringView { start: 2, end: 7 });
    check_image(&records, &units, false);
}

/// Compaction can leave out-of-order spans. Only accept canonical
/// records with complete coverage and unique spellings.
#[test]
fn restore_compacted_spans() {
    let span = |start, end| Record::StringSpan { start, end };
    let view = |start, end| Record::StringView { start, end };
    let units = [65, 0xd800, 0xdc00, 66, 67, 68];
    check_image(&[span(2, 6), view(0, 4)], &units, true);
    check_image(&[Record::String { end: 3 }, span(2, 6)], &units, true);
    check_image(&[span(2, 6), view(1, 4)], &units, false);
    check_image(&[span(2, 6)], &units, false);
    check_image(&[span(0, 6)], &units, false);
    check_image(&[Record::String { end: 3 }, span(0, 6)], &units, false);
    check_image(&[span(3, 6), view(0, 3)], &[1, 2, 3, 1, 2, 3], false);
}

// A stop at the last lookup must not redirect a captured method on retry.
#[test]
fn interrupted_disposal_relocation_keeps_each_capture() {
    use jillclimb_gc::{Gc, GcSlot};
    use jillclimb_value::RealmId;

    let mut slots = [GcSlot::default(); 6];
    let polls = AtomicUsize::new(3);
    let cancel = || polls.fetch_add(1, Relaxed) == 2;
    let mut gc = Gc::new(&mut slots, [6, 0, 0, 0, 0, 0, 0, 0], &cancel).unwrap();
    for index in [0, 2, 3, 4, 5] {
        gc.object(ObjectId::new(index)).unwrap();
    }
    while gc.pop().unwrap().is_some() {}
    gc.plan().unwrap();
    let captures = |method, receiver, realm| {
        [
            Action::Call(Method::Use { method, receiver }),
            Action::Fallback { method, receiver },
            Action::Call(Method::Adopt {
                realm,
                method,
                value: Value::Object(receiver),
            }),
        ]
    };
    let original = captures(ObjectId::new(3), ObjectId::new(4), RealmId::new(5));
    let expected = captures(ObjectId::new(2), ObjectId::new(3), RealmId::new(4));
    for (action, expected) in original.into_iter().zip(expected) {
        let adopt = matches!(action, Action::Call(Method::Adopt { .. }));
        polls.store(usize::from(!adopt), Relaxed);
        assert_eq!(action.traced(&mut gc), Err(Fault::Cancelled));
        assert_eq!(action.traced(&mut gc).unwrap(), expected);
    }
}

// Cancelling the plan cannot expose a mix of original and dense indices.
#[test]
fn interrupted_plan_keeps_original_indices() {
    use core::sync::atomic::{AtomicUsize, Ordering};

    use jillclimb_gc::{Gc, GcSlot, Space};

    let mut slots = [GcSlot::default(); 3];
    let polls = AtomicUsize::new(3);
    let cancelled = || polls.fetch_add(1, Ordering::Relaxed) == 2;
    let mut gc = Gc::new(&mut slots, [3, 0, 0, 0, 0, 0, 0, 0], &cancelled).unwrap();
    gc.index(Space::Heap, 1).unwrap();
    gc.index(Space::Heap, 2).unwrap();
    while gc.pop().unwrap().is_some() {}
    polls.store(0, Ordering::Relaxed);
    assert_eq!(gc.plan(), Err(Fault::Cancelled));
    assert!(gc.marking());
    assert_eq!(gc.mapped(Space::Heap, 1), Ok(Some(1)));
    assert_eq!(gc.index(Space::Heap, 1), Ok(1));
    gc.plan().unwrap();
    assert_eq!(gc.mapped(Space::Heap, 0), Ok(None));
    assert_eq!(gc.index(Space::Heap, 1), Ok(0));
    assert_eq!(gc.index(Space::Heap, 2), Ok(1));
}

// A linked target cannot be discarded while its owner awaits tracing.
#[test]
fn pending_owner_prevents_planning() {
    use jillclimb_gc::{Gc, GcSlot, Space};

    let mut slots = [GcSlot::default(); 3];
    let mut gc = Gc::new(&mut slots, [3, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
    // A rejected edge leaves room for the correct destination.
    assert_eq!(
        gc.link(Space::Heap, 1, Space::Suspension, 2),
        Err(Fault::InvalidState)
    );
    gc.link(Space::Heap, 1, Space::Heap, 2).unwrap();
    gc.index(Space::Heap, 1).unwrap();
    assert_eq!(gc.plan(), Err(Fault::InvalidState));
    while gc.pop().unwrap().is_some() {}
    gc.plan().unwrap();
    assert_eq!(gc.index(Space::Heap, 2), Ok(1));
}

// An interrupted pop retains the owner, discovered edges and prior work.
#[test]
fn interrupted_pop_can_finish_the_same_trace() {
    use jillclimb_gc::{Gc, GcSlot, Space::Heap};

    for edge in 0..3 {
        let polls = AtomicUsize::new(4);
        let cancelled = || polls.fetch_add(1, Relaxed) == edge;
        let mut slots = [GcSlot::default(); 5];
        let mut gc = Gc::new(&mut slots, [5, 0, 0, 0, 0, 0, 0, 0], &cancelled).unwrap();
        gc.index(Heap, 4).unwrap();
        gc.index(Heap, 0).unwrap();
        gc.link(Heap, 0, Heap, 1).unwrap();
        gc.attach(Heap, 2, Heap, 0).unwrap();
        gc.attach(Heap, 3, Heap, 0).unwrap();
        gc.link(Heap, 1, Heap, 1).unwrap();
        gc.link(Heap, 2, Heap, 0).unwrap();
        let work = gc.work();
        polls.store(0, Relaxed);
        assert!(matches!(gc.pop(), Err(Fault::Cancelled)));
        assert_eq!(gc.plan(), Err(Fault::InvalidState));
        for index in [0, 2, 3, 1, 4] {
            assert!(gc.pop().unwrap() == Some((Heap, index)));
        }
        assert!(gc.pop().unwrap().is_none());
        // Charge the interrupted prefix and all five edges examined on retry.
        assert_eq!(gc.work(), work + edge + 1 + 5);
        gc.plan().unwrap();
    }
}

// A second attachment of the newest property must not sever the
// owner's list and silently remove an older nonconfigurable property.
#[test]
fn repeated_property_attachment_preserves_nonconfigurable_keys() {
    use jillclimb_gc::{Gc, GcSlot, Space};

    let host = Provider::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 8, 2)).unwrap();
    let owner = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let keys = ["a", "b"]
        .map(|name| PropertyKey::String(heap.intern_str(&host, &mut budget, name).unwrap()));
    let mut desc = Descriptor::data(Value::Null);
    desc.configurable = false;
    for key in keys {
        assert!(
            heap.define(&host, &mut budget, owner, key, desc.into())
                .unwrap()
        );
    }
    let head = heap.slot_count().unwrap() - 1;

    let n = heap.slot_count().unwrap() as usize;
    let mut slots = vec![GcSlot::default(); n];
    let mut gc = Gc::new(&mut slots, [n, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
    gc.object(owner).unwrap();
    let trace = heap.gc_roots(&mut gc).unwrap();
    let repeated = gc.attach(Space::Heap, head, Space::Heap, owner.index());
    while let Some((_, id)) = gc.pop().unwrap() {
        trace.visit(id, &mut gc).unwrap();
    }
    gc.plan().unwrap();
    trace.compact(&mut gc, &mut budget).unwrap();
    let owner = gc.object(owner).unwrap();
    for key in keys {
        let key = gc.key(key).unwrap();
        let property = heap.own(&host, &mut budget, owner, key).unwrap().unwrap();
        assert!(!property.configurable);
    }
    assert_eq!(repeated, Err(Fault::InvalidState));
}

/// Reattaching a child must never overwrite the rest of a live sibling list.
#[test]
fn reverse_links_belong_to_one_pending_owner() {
    use jillclimb_gc::{Gc, GcSlot, Space::Heap};

    let mut slots = [GcSlot::default(); 4];
    let mut gc = Gc::new(&mut slots, [4, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
    gc.index(Heap, 0).unwrap();
    gc.attach(Heap, 1, Heap, 0).unwrap();
    gc.attach(Heap, 2, Heap, 0).unwrap();
    assert_eq!(gc.attach(Heap, 2, Heap, 0), Err(Fault::InvalidState));
    assert_eq!(gc.attach(Heap, 1, Heap, 3), Err(Fault::InvalidState));
    while gc.pop().unwrap().is_some() {}
    assert_eq!(gc.attach(Heap, 3, Heap, 0), Err(Fault::InvalidState));
    assert_eq!(gc.link(Heap, 0, Heap, 3), Err(Fault::InvalidState));
    gc.plan().unwrap();
    assert_eq!(gc.mapped(Heap, 1), Ok(Some(1)));
    assert_eq!(gc.mapped(Heap, 2), Ok(Some(2)));
    assert_eq!(gc.mapped(Heap, 3), Ok(None));
}

/// Retrying a cancelled remap cannot redirect a method to an earlier grant.
#[test]
fn host_method_keeps_its_binding_and_context_together() {
    use jillclimb_gc::{Gc, GcSlot};

    let method = |binding, context| {
        ObjectKind::host_method(ObjectId::new(binding), ObjectId::new(context), 1, false)
    };
    let visit = |kind: &mut ObjectKind, gc: &mut Gc<'_>| {
        kind.gc(gc, |_, _| panic!("unexpected generator requests"))
    };
    let mut kind = method(2, 3);
    let mut scratch = [GcSlot::default(); 4];
    let checks = AtomicUsize::new(2);
    let cancel = || checks.fetch_add(1, Relaxed) == 1;
    let mut gc = Gc::new(&mut scratch, [4, 0, 0, 0, 0, 0, 0, 0], &cancel).unwrap();
    gc.object(ObjectId::new(1)).unwrap();
    visit(&mut kind, &mut gc).unwrap();
    while gc.pop().unwrap().is_some() {}
    gc.plan().unwrap();
    checks.store(0, Relaxed);
    assert!(matches!(visit(&mut kind, &mut gc), Err(Fault::Cancelled)));
    let stopped = kind;
    visit(&mut kind, &mut gc).unwrap();
    assert_eq!(kind, method(1, 2));
    assert_eq!(stopped, method(2, 3));
}

/// Keep only overlapping slices, with a gap and reversed physical
/// order. All live spellings survive relocation, interning and restore.
#[test]
fn collect_shared_string_views() {
    use jillclimb_gc::{Gc, GcSlot, Space};

    let host = Provider::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    let units = [0, 1, 2, 3, 4, 5, 6, 7, 49, 50, 51, 11];
    finish(heap.reserve(&host, &mut budget, 5, units.len())).unwrap();
    let source = heap.intern(&host, &mut budget, &units).unwrap();
    let ranges = [8..11, 1..4, 3..6, 0..0];
    let views = ranges
        .clone()
        .map(|range| finish(heap.intern_slice(&host, &mut budget, source, range)).unwrap());
    // Only the first view ("123") carries a JSON syntax proof.
    finish(heap.parse_raw_json(views[0], || Ok(()))).unwrap();
    let pending = heap.suspend_getter(source).unwrap();
    let mut scratch = [GcSlot::default(); 5];
    let mut gc = Gc::new(&mut scratch, [5, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
    let trace = heap.gc_roots(&mut gc).unwrap();
    for view in views {
        gc.string(view).unwrap();
    }
    while let Some((space, id)) = gc.pop().unwrap() {
        assert!(space == Space::Heap);
        trace.visit(id, &mut gc).unwrap();
    }
    gc.plan().unwrap();
    trace.compact(&mut gc, &mut budget).unwrap();
    // The first live view now occupies the saved slot.
    assert_eq!(gc.string(views[0]).unwrap(), source);
    assert!(matches!(pending.enter(&heap), Err(Fault::InvalidState)));
    assert_eq!(heap.slot_count(), Ok(4));
    let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) = Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    for (view, range) in views.into_iter().zip(ranges) {
        let id = gc.string(view).unwrap();
        let text = &units[range];
        assert_eq!(
            heap.strings().unwrap().raw_json(id).is_some(),
            view == views[0]
        );
        assert!(restored.strings().unwrap().raw_json(id).is_none());
        assert_eq!(heap.string(id).unwrap(), text);
        assert_eq!(restored.string(id).unwrap(), text);
        assert_eq!(heap.find(&host, &mut budget, text), Ok(Some(id)));
        assert_eq!(restored.find(&host, &mut resumed, text), Ok(Some(id)));
    }
    assert_eq!(budget.used(Resource::Fuel), resumed.used(Resource::Fuel));
}

/// Nested slices share storage, preserve UTF-16 boundaries and intern by
/// content. An interrupted slice cannot publish an index entry.
#[test]
fn intern_string_views() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let units = [65, 0xd800, 0xdc00, 66];
        finish(heap.reserve(&host, &mut budget, 4, units.len())).unwrap();
        let source = heap.intern(&host, &mut budget, &units).unwrap();
        assert_eq!(
            finish(heap.intern_slice(&host, &mut budget, source, 3..5)),
            Err(Fault::InvalidState)
        );
        host.cancel_on_write.store(true, Relaxed);
        assert_eq!(
            finish(heap.intern_slice(&host, &mut budget, source, 1..4)),
            Err(Fault::Cancelled)
        );
        host.cancelled.store(false, Relaxed);
        assert_eq!(budget.check(&host), Err(Fault::Cancelled));
        // Retry on fresh storage funded by the receiving meter.
        let mut budget = Budget::new(&policy);
        let mut heap = finish(heap.duplicate(&host, &mut budget)).unwrap();
        assert_eq!(heap.slot_count(), Ok(1));
        assert_eq!(heap.find(&host, &mut budget, &units[1..]), Ok(None));
        let view = finish(heap.intern_slice(&host, &mut budget, source, 1..4)).unwrap();
        let nested = finish(heap.intern_slice(&host, &mut budget, view, 1..3)).unwrap();
        let single = finish(heap.intern_slice(&host, &mut budget, view, 0..1)).unwrap();
        let empty = finish(heap.intern_slice(&host, &mut budget, single, 1..1)).unwrap();
        assert_eq!(heap.slot_count(), Ok(4));
        let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
        let (mut input, mut resumed) =
            Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
        let mut restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
        input.finish().unwrap();
        for (range, id) in [
            (0..4, source),
            (1..4, view),
            (2..4, nested),
            (1..2, single),
            (0..0, empty),
        ] {
            assert_eq!(restored.string(id).unwrap(), &units[range.clone()]);
            assert_eq!(
                finish(restored.intern_slice(&host, &mut resumed, source, range)),
                Ok(id)
            );
        }
        assert_eq!(restored.slot_count(), Ok(4));
    }
}

/// Cancelling after the suffix is written leaves the earlier value
/// and cursor unchanged. A subsequent writer can reuse the same space.
#[test]
fn cancel_string_append() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 2, 3)).unwrap();
        let id = heap.intern(&host, &mut budget, &[65, 0xd800]).unwrap();
        assert_eq!(
            heap.write_string(&host, &mut budget, Some(id), 1, |_, suffix, _| {
                suffix[0] = 0xdc00;
                host.cancel_on_write.store(true, Relaxed);
                Ok(1)
            }),
            Err(Fault::Cancelled)
        );
        host.cancelled.store(false, Relaxed);
        assert_eq!(budget.check(&host), Err(Fault::Cancelled));
        // Retry on fresh storage funded by the receiving meter.
        let mut budget = Budget::new(&policy);
        let mut heap = finish(heap.duplicate(&host, &mut budget)).unwrap();
        assert_eq!(heap.slot_count(), Ok(1));
        assert_eq!(
            heap.find(&host, &mut budget, &[65, 0xd800, 0xdc00]),
            Ok(None)
        );
        let extended = heap
            .write_string(&host, &mut budget, Some(id), 1, |_, suffix, _| {
                suffix[0] = 0xdfff;
                Ok(1)
            })
            .unwrap();
        assert_eq!(heap.string(id).unwrap(), &[65, 0xd800]);
        assert_eq!(heap.string(extended).unwrap(), &[65, 0xd800, 0xdfff]);
    }
}

/// Partial initialization and refused or oversized writes publish nothing.
/// Retrying starts with a zeroed suffix and the same immutable prefix.
#[test]
fn retry_string_append() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 2, 259)).unwrap();
        let prefix = heap.intern(&host, &mut budget, &[65, 0xd800]).unwrap();
        let mut restricted = policy;
        restricted.set(Resource::Fuel, Limit::Finite(257));
        let mut attempt = Budget::new(&restricted);
        let mut limited = finish(heap.duplicate(&host, attempt.host_setup().budget())).unwrap();
        assert_eq!(
            limited.write_string(&host, &mut attempt, Some(prefix), 257, |_, _, _| {
                panic!("partial initialization reached the writer")
            }),
            Err(Fault::Exhausted(Resource::Fuel))
        );
        assert_eq!(attempt.used(Resource::Fuel), 257);
        assert_eq!(limited.slot_count(), Ok(1));
        assert_eq!(limited.string(prefix).unwrap(), &[65, 0xd800]);
        host.short_read.store(1, Relaxed);
        assert_eq!(
            heap.write_string(&host, &mut budget, Some(prefix), 257, |_, _, _| {
                panic!("changed slot capacity reached the writer")
            }),
            Err(Fault::Capacity)
        );
        let refused = || Fault::Host("refuse".parse::<bool>().unwrap_err());
        assert_eq!(
            heap.write_string(&host, &mut budget, Some(prefix), 257, |_, suffix, _| {
                suffix.fill(42);
                Err(refused())
            }),
            Err(refused())
        );
        assert_eq!(
            heap.write_string(&host, &mut budget, Some(prefix), 257, |_, suffix, _| {
                assert!(suffix.iter().all(|&unit| unit == 0));
                suffix[256] = 43;
                Ok(258)
            }),
            Err(Fault::Capacity)
        );
        assert_eq!(heap.slot_count(), Ok(1));
        let extended = heap
            .write_string(
                &host,
                &mut budget,
                Some(prefix),
                257,
                |strings, suffix, _| {
                    assert_eq!(strings.get(prefix).unwrap(), &[65, 0xd800]);
                    assert_eq!(suffix.len(), 257);
                    assert!(suffix.iter().all(|&unit| unit == 0));
                    suffix[0] = 0xdc00;
                    Ok(1)
                },
            )
            .unwrap();
        assert_eq!(heap.slot_count(), Ok(2));
        assert_eq!(heap.string(prefix).unwrap(), &[65, 0xd800]);
        assert_eq!(heap.string(extended).unwrap(), &[65, 0xd800, 0xdc00]);
    }
}

/// Duration fields occupy adjacent private storage. Interruption cannot
/// publish a partial pair and the extra slot never serves as an object ID.
#[test]
fn duration_transaction() {
    let host = Provider::default();
    let duration = Duration::new([1.0; 10]).unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
        assert!(matches!(
            heap.create_duration(&host, &mut budget, duration, None),
            Err(Fault::Capacity)
        ));
        assert_eq!(heap.slot_count().unwrap(), 0);
        finish(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
        host.cancel_on_write.store(true, Relaxed);
        assert!(matches!(
            heap.create_duration(&host, &mut budget, duration, None),
            Err(Fault::Cancelled)
        ));
        assert_eq!(heap.slot_count().unwrap(), 0);
        host.cancelled.store(false, Relaxed);
        assert_eq!(budget.check(&host), Err(Fault::Cancelled));

        // A fresh execution funds its own storage after sticky cancellation.
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        finish(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
        let id = heap
            .create_duration(&host, &mut budget, duration, None)
            .unwrap();
        assert_eq!(heap.slot_count().unwrap(), 2);
        let head = heap.kind(id).unwrap();
        assert_eq!(
            heap.replace_kind(&host, &mut budget, id, ObjectKind::Ordinary),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            heap.create_object(&host, &mut budget, head, None),
            Err(Fault::InvalidState)
        );
        assert_eq!(heap.duration(id).unwrap(), duration);
        assert!(matches!(
            heap.kind(ObjectId::new(1)),
            Err(Fault::InvalidState)
        ));
    }
}

/// A restored Duration must have exactly one adjacent tail and must pass
/// all sign, integral, normalized-time and per-calendar-field checks.
#[test]
fn restore_duration() {
    let head = |value| Record::Object {
        realm: jillclimb_value::RealmId::PRIMARY,
        kind: ObjectKind::Duration([value, 0.0, 0.0]),
        prototype: None,
        extensible: true,
    };
    let tail = |value| Record::DurationTail([0.0, 0.0, 0.0, value, 0.0, 0.0, 1.0]);
    check_image(&[head(1.0), tail(1.0)], &[], true);
    check_image(&[tail(1.0)], &[], false);
    check_image(&[head(1.0)], &[], false);
    check_image(&[head(1.0), head(1.0), tail(1.0)], &[], false);
    check_image(&[head(1.0), tail(1.0), tail(1.0)], &[], false);
    for n in [-1.0, -0.0, f64::NAN, f64::INFINITY, 0.5, 4_294_967_296.0] {
        check_image(&[head(n), tail(1.0)], &[], false);
    }
    check_image(&[head(0.0), tail(9_007_199_254_740_992.0)], &[], false);
}

/// Finer-than-millisecond instants, civil fields and year-month reference
/// dates survive restore. A bad slot discriminator or value fails atomically.
#[test]
fn restore_temporal() {
    let instant = Instant::new(-1).unwrap();
    let calendar = Calendar::Gregory;
    let date = instant.utc().date;
    let zoned = Slots::ZonedDateTime(instant, Zone::offset(-1439).unwrap(), calendar);
    for slots in [
        Slots::Instant(instant),
        Slots::PlainDate(date, calendar),
        Slots::PlainTime(instant.utc().time),
        Slots::PlainDateTime(instant.utc(), calendar),
        Slots::ZonedDateTime(instant, Zone::UTC, Calendar::Iso),
        zoned,
        Slots::PlainYearMonth(Date::new(-271_821, 4, 1).unwrap(), calendar),
        Slots::PlainMonthDay(date, calendar),
    ] {
        check_image(
            &[Record::Object {
                realm: jillclimb_value::RealmId::PRIMARY,
                kind: ObjectKind::Temporal(Temporal::new(slots).unwrap()),
                prototype: None,
                extensible: true,
            }],
            &[],
            true,
        );
    }
    let host = Provider::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
    heap.create_object(
        &host,
        &mut budget,
        ObjectKind::Temporal(Temporal::new(zoned).unwrap()),
        None,
    )
    .unwrap();
    let (packet, checkpoint) = Packet::capture(&host, &budget, &heap);
    for (back, replacement) in [
        (1, Atom::U16(1440)),
        (2, Atom::U8(255)),
        (3, Atom::U8(255)),
        (4, Atom::U64(u64::MAX)),
        (5, Atom::U32(100_000_000)),
        (6, Atom::U8(255)),
    ] {
        let mut data = packet.clone();
        let index = data.0.len() - back;
        data.0[index] = replacement;
        let (mut input, mut resumed) =
            Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
        assert!(matches!(
            finish(Heap::read_snapshot(&host, &mut resumed, &mut input)),
            Err(SnapshotError::Invalid)
        ));
        assert_eq!(resumed.used(Resource::MemoryBytes), 0);
    }
}

/// Named zone tokens are bound to the version of the static transitions.
/// Restore rejects unknown tokens, stale versions and alternate UTC encodings.
#[test]
fn restore_named_zone() {
    let host = Provider::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
    let zone = Zone::parse(&b"US/Eastern".map(u16::from)).unwrap();
    let slots = Slots::ZonedDateTime(Instant::new(1).unwrap(), zone, Calendar::Iso);
    let kind = ObjectKind::Temporal(Temporal::new(slots).unwrap());
    check_image(
        &[Record::Object {
            realm: jillclimb_value::RealmId::PRIMARY,
            kind,
            prototype: None,
            extensible: true,
        }],
        &[],
        true,
    );
    heap.create_object(&host, &mut budget, kind, None).unwrap();
    let (packet, checkpoint) = Packet::capture(&host, &budget, &heap);
    for (back, replacement) in [
        (1, Atom::U16(u16::MAX)),
        (1, Atom::U16(Zone::UTC.token().unwrap())),
        (2, Atom::U32(Zone::VERSION + 1)),
    ] {
        let mut data = packet.clone();
        let index = data.0.len() - back;
        data.0[index] = replacement;
        let (mut input, mut resumed) =
            Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
        let result = finish(Heap::read_snapshot(&host, &mut resumed, &mut input));
        if matches!(replacement, Atom::U32(_)) {
            assert!(matches!(result, Err(SnapshotError::Version)));
        } else {
            assert!(matches!(result, Err(SnapshotError::Invalid)));
        }
        assert_eq!(resumed.used(Resource::MemoryBytes), 0);
    }
}

/// Live module exports keep TDZ distinct from undefined. Failed promotion,
/// bad references and cancellation on a mutable view cannot change a cell.
#[test]
fn live_exports() {
    let host = Provider::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
        heap.create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let uncommitted = heap
            .batch()
            .create_export(&host, &mut budget, 4, None)
            .unwrap();
        assert_eq!(heap.export(uncommitted), Err(Fault::InvalidState));
        let mut batch = heap.batch();
        assert_eq!(
            batch.create_export(&host, &mut budget, 0, None),
            Err(Fault::InvalidState)
        );
        let id = batch.create_export(&host, &mut budget, 5, None).unwrap();
        batch.commit();
        assert_eq!(heap.export_owner(id).unwrap(), 5);
        assert_eq!(heap.export(id).unwrap(), None);
        assert!(
            heap.check_value(Value::Object(ObjectId::new(id.index())))
                .is_err()
        );
        heap.edit_export(id, 5)
            .unwrap()
            .set(&host, &mut budget, Value::Undefined)
            .unwrap();
        assert_eq!(
            heap.edit_export(id, 5).unwrap().set(
                &host,
                &mut budget,
                Value::Object(ObjectId::new(u32::MAX))
            ),
            Err(Fault::InvalidState)
        );
        assert_eq!(heap.export(id).unwrap(), Some(Value::Undefined));
        heap.edit_export(id, 5)
            .unwrap()
            .set(&host, &mut budget, Value::Null)
            .unwrap();
        host.cancel_on_write.store(true, Relaxed);
        assert_eq!(
            heap.edit_export(id, 5)
                .unwrap()
                .set(&host, &mut budget, Value::Undefined),
            Err(Fault::Cancelled)
        );
        host.cancelled.store(false, Relaxed);
        assert_eq!(heap.export(id).unwrap(), Some(Value::Null));
        assert_eq!(budget.check(&host), Err(Fault::Cancelled));
    }
}

/// Restore derives the namespace list and validates every owner and target.
/// Mutable cell values can point forward, even into another namespace.
#[test]
fn namespace_images() {
    use Atom::{U8, U32};
    let host = Provider::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = finish(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
        let left = finish(heap.create_namespace(&host, &mut budget, 7)).unwrap();
        finish(heap.reserve(&host, &mut budget, 10, 5)).unwrap();
        let shell = heap.kind(left).unwrap();
        let two = heap.intern_index(&host, &mut budget, 2).unwrap();
        let ten = heap.intern_index(&host, &mut budget, 10).unwrap();
        let bad = heap.intern(&host, &mut budget, &[0xd800]).unwrap();
        let mut batch = heap.batch();
        let cell = batch.create_export(&host, &mut budget, 91, None).unwrap();
        batch.commit();
        for key in [two, ten] {
            heap.prepend_export(
                &host,
                &mut budget,
                left,
                key,
                jillclimb_heap::NamespaceTarget::Cell(cell),
            )
            .unwrap();
        }
        let right = finish(heap.create_namespace(&host, &mut budget, 4)).unwrap();
        finish(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
        heap.prepend_export(
            &host,
            &mut budget,
            right,
            two,
            jillclimb_heap::NamespaceTarget::Namespace(left),
        )
        .unwrap();
        heap.edit_export(cell, 91)
            .unwrap()
            .set(&host, &mut budget, Value::Object(right))
            .unwrap();
        // The shell observation cannot carry a list head, clear later
        // exports, replace another shell, or mint a fresh namespace.
        assert_eq!(heap.kind(left).unwrap(), shell);
        assert_eq!(
            heap.replace_kind(&host, &mut budget, left, shell),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            heap.replace_kind(&host, &mut budget, right, shell),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            heap.create_object(&host, &mut budget, shell, None),
            Err(Fault::InvalidState)
        );
        let (image, checkpoint) = Packet::capture(&host, &budget, &heap);
        let allow = |kind| {
            Ok(matches!(
                kind,
                ObjectKind::ModuleNamespace { program: 4 | 7, .. }
            ))
        };
        let mut data = image.clone();
        let (mut input, mut restored_budget) =
            Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
        let restored = finish(Heap::stage_snapshot(
            &host,
            &mut restored_budget,
            &mut input,
            allow,
        ))
        .unwrap();
        input.finish().unwrap();
        assert_eq!(restored.export_at(cell.index()).unwrap(), Some((91, cell)));
        assert_eq!(restored.export(cell).unwrap(), Some(Value::Object(right)));
        assert_eq!(
            Packet::capture(&host, &restored_budget, &restored).0.0,
            image.0
        );
        // Both exported names and the tag survive unchanged.
        assert_eq!(heap.own_key_count(&host, &mut budget, left).unwrap(), 3);
        assert_eq!(
            restored
                .own_key_count(&host, &mut restored_budget, left)
                .unwrap(),
            3
        );
        drop(restored);

        let mut data = image.clone();
        let (mut input, mut staging) =
            Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
        assert!(matches!(
            finish(Heap::read_snapshot(&host, &mut staging, &mut input)),
            Err(SnapshotError::Invalid)
        ));
        let live = host.live.load(Relaxed);
        let locate = |pattern: &[Atom]| {
            image
                .clone()
                .0
                .make_contiguous()
                .windows(pattern.len())
                .rposition(|row| row == pattern)
                .unwrap()
        };
        let shell = locate(&[U8(55), U32(4)]);
        let cell_row = locate(&[U8(16), U32(91)]);
        let alias = locate(&[U8(17), U32(left.index()), U32(ten.index())]);
        let link = locate(&[U8(17), U32(right.index()), U32(two.index())]);
        let tag = locate(&[U8(5), U32(right.index())]);
        for (index, replacement) in [
            (shell + 1, U32(7)),
            (shell + 1, U32(5)),
            (shell - 2, U8(1)),
            (cell_row + 1, U32(0)),
            (cell_row + 4, U32(cell.index())),
            (cell_row + 4, U32(u32::MAX)),
            (alias + 2, U32(two.index())),
            (alias + 2, U32(bad.index())),
            (alias + 3, U8(2)),
            (alias + 4, U32(0)),
            (alias + 4, U32(left.index())),
            (alias + 1, U32(right.index())),
            (link + 4, U32(cell.index())),
            (tag + 5, U8(1)),
            (tag + 6, U8(1)),
            (tag + 8, U8(1)),
            (tag + 10, U32(ten.index())),
        ] {
            let mut data = image.clone();
            assert_ne!(data.0[index], replacement);
            data.0[index] = replacement;
            let (mut input, mut staging) =
                Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
            let expected = if index == shell + 1 && replacement == U32(5) {
                SnapshotError::Record(SnapshotRecordError::Reference)
            } else if index == alias + 3 {
                SnapshotError::Record(SnapshotRecordError::Flag)
            } else {
                SnapshotError::Invalid
            };
            let result = finish(Heap::stage_snapshot(&host, &mut staging, &mut input, allow));
            assert_eq!(result.err(), Some(expected), "field {index}");
            assert_eq!(staging.used(Resource::MemoryBytes), 0);
            assert_eq!(host.live.load(Relaxed), live);
        }
    }
    assert_eq!(host.live.load(Relaxed), 0);
}

/// Namespace keys are ordered and visible before initialization. Rejected
/// links, integrity checks and sealing must preserve the shared live cell.
#[test]
fn namespace_keys() {
    for policy in [Policy::default(), Policy::permissive()] {
        check_namespace_keys(policy);
    }
}

fn check_namespace_keys(mut policy: Policy) {
    use jillclimb_heap::{NamespaceIntegrity, NamespaceTarget};

    let host = Provider::default();
    let mut budget = Budget::new(&policy);
    let mut heap = finish(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
    let ns = finish(heap.create_namespace(&host, &mut budget, 0)).unwrap();
    assert!(!heap.extensible(ns).unwrap());
    assert_eq!(heap.prototype(ns).unwrap(), None);
    finish(heap.reserve(&host, &mut budget, 12, 5)).unwrap();
    let ten = heap.intern_index(&host, &mut budget, 10).unwrap();
    let two = heap.intern_index(&host, &mut budget, 2).unwrap();
    let z = heap.intern(&host, &mut budget, &[122]).unwrap();
    let mut batch = heap.batch();
    let cell = batch.create_export(&host, &mut budget, 1, None).unwrap();
    batch.commit();
    let target = NamespaceTarget::Cell(cell);
    let ordinary = heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
    assert_eq!(
        heap.namespace_integrity(&host, &mut budget, ordinary, Integrity::Sealed),
        Err(Fault::InvalidState)
    );
    for (owner, invalid) in [
        (ordinary, target),
        (ns, NamespaceTarget::Namespace(ordinary)),
    ] {
        assert_eq!(
            heap.prepend_export(&host, &mut budget, owner, z, invalid),
            Err(Fault::InvalidState)
        );
    }
    heap.prepend_export(&host, &mut budget, ns, z, NamespaceTarget::Namespace(ns))
        .unwrap();
    for key in [two, ten] {
        heap.prepend_export(&host, &mut budget, ns, key, target)
            .unwrap();
    }
    for key in [ten, two] {
        assert_eq!(
            heap.prepend_export(&host, &mut budget, ns, key, target),
            Err(Fault::InvalidState)
        );
    }
    let tag = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::ToStringTag).unwrap());
    let key = PropertyKey::String(ten);
    // Exchanging the head and tail within one namespace cannot hide its live bindings.
    let end = heap.slot_count().unwrap() as usize;
    let swap = Some((end - 1, end - 3));
    *host.swap.lock().unwrap() = swap;
    heap.claim_parked_token(ordinary).unwrap();
    assert!(matches!(
        heap.read_own(&host, &mut budget, ns, key),
        Err(Fault::InvalidState)
    ));
    *host.swap.lock().unwrap() = swap;
    heap.claim_parked_token(ordinary).unwrap();
    assert!(matches!(
        heap.read_own(&host, &mut budget, ns, key).unwrap(),
        jillclimb_heap::PropertyRead::Uninitialized
    ));
    assert!(!heap.delete(&host, &mut budget, ns, key).unwrap());
    assert_eq!(heap.own_key_count(&host, &mut budget, ns).unwrap(), 4);
    let mut keys = heap.own_keys(&host, &mut budget, ns).unwrap();
    for expected in [key, PropertyKey::String(two), PropertyKey::String(z), tag] {
        assert_eq!(
            keys.next(&host, &mut budget, &mut heap).unwrap(),
            Some(expected)
        );
    }
    assert_eq!(keys.next(&host, &mut budget, &mut heap).unwrap(), None);
    for level in [Integrity::Sealed, Integrity::Frozen] {
        assert_eq!(
            heap.namespace_integrity(&host, &mut budget, ns, level),
            Ok(NamespaceIntegrity::Uninitialized)
        );
        assert_eq!(
            heap.test_integrity(&host, &mut budget, ns, level),
            Err(Fault::Unsupported)
        );
        assert_eq!(
            heap.set_integrity(&host, &mut budget, ns, level),
            Err(Fault::Unsupported)
        );
    }
    assert_eq!(heap.export(cell).unwrap(), None);
    heap.edit_export(cell, 1)
        .unwrap()
        .set(&host, &mut budget, Value::Null)
        .unwrap();
    let empty = finish(heap.create_namespace(&host, &mut budget, 1)).unwrap();
    let start = budget.used(Resource::Fuel);
    heap.set_integrity(&host, &mut budget, empty, Integrity::Frozen)
        .unwrap();
    let base = budget.used(Resource::Fuel) - start;
    let start = budget.used(Resource::Fuel);
    heap.set_integrity(&host, &mut budget, ns, Integrity::Sealed)
        .unwrap();
    let cost = budget.used(Resource::Fuel) - start;
    // One visit per export, even if two of them alias the same cell.
    assert!(cost >= base + 3);
    policy.set(Resource::Fuel, Limit::Finite(cost - 1));
    let mut restricted = Budget::new(&policy);
    let mut copy = finish(heap.duplicate(&host, restricted.host_setup().budget())).unwrap();
    assert_eq!(
        copy.set_integrity(&host, &mut restricted, ns, Integrity::Sealed),
        Err(Fault::Exhausted(Resource::Fuel))
    );
    assert_eq!(
        heap.set_integrity(&host, &mut budget, ns, Integrity::Frozen),
        Err(Fault::Unsupported)
    );
    assert_eq!(heap.export(cell).unwrap(), Some(Value::Null));
    for v in [
        Value::Undefined,
        Value::Number(f64::NAN),
        Value::Number(-0.0),
    ] {
        heap.edit_export(cell, 1)
            .unwrap()
            .set(&host, &mut budget, v)
            .unwrap();
        let other = PropertyKey::String(two);
        let d = heap.own(&host, &mut budget, ns, other).unwrap().unwrap();
        let Kind::Data {
            value,
            writable: true,
        } = d.kind
        else {
            panic!("live data")
        };
        assert!(value.same_value(v));
        assert!(d.enumerable && !d.configurable);
        assert!(
            heap.define(&host, &mut budget, ns, key, Partial::value(v))
                .unwrap()
        );
        assert!(
            !heap
                .define(
                    &host,
                    &mut budget,
                    ns,
                    key,
                    Partial::value(Value::Number(0.0))
                )
                .unwrap()
        );
    }
    assert!(
        heap.test_integrity(&host, &mut budget, ns, Integrity::Sealed)
            .unwrap()
    );
    assert!(
        !heap
            .test_integrity(&host, &mut budget, ns, Integrity::Frozen)
            .unwrap()
    );
    assert!(!heap.delete(&host, &mut budget, ns, tag).unwrap());
}

/// Mutable fields may point forward. Installed names, function references
/// and integer handles must resolve in the appropriate store before publication.
#[test]
fn private_snapshot_links() {
    let owner = ObjectId::new(0);
    let name = |n| jillclimb_value::PrivateId::new(n).unwrap();
    check_image(
        &[
            Record::Object {
                realm: jillclimb_value::RealmId::PRIMARY,
                kind: ObjectKind::Ordinary,
                prototype: None,
                extensible: true,
            },
            Record::Private {
                owner,
                name: name(1),
                member: jillclimb_heap_record::PrivateMember::Own(
                    jillclimb_heap::PrivateElement::Field(Value::Null),
                ),
            },
        ],
        &[],
        false,
    );
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 10, 0)).unwrap();
        let prototype = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let kind = |function, home| ObjectKind::Function {
            program: 0,
            function,
            environment: 0,
            home: Some(home),
        };
        let owner = stage_method(&host, &mut budget, &mut heap, kind(0, prototype));
        let integer = jillclimb_value::BigIntSpace::fresh().unwrap().id(77);
        let field_index = heap.slot_count().unwrap();
        assert!(
            heap.add_private_field(&host, &mut budget, owner, name(1), Value::Null)
                .unwrap()
        );
        for function in 1..=3 {
            let mut batch = heap.batch();
            let id = stage_method(&host, &mut budget, &mut batch, kind(function, owner));
            let (n, declaration) = match function {
                1 => (2, PrivateDeclaration::Method(id)),
                2 => (3, PrivateDeclaration::Get(id)),
                _ => (3, PrivateDeclaration::Set(id)),
            };
            assert!(
                batch
                    .define_private_method(&host, &mut budget, owner, name(n), declaration, true)
                    .unwrap()
            );
        }
        assert!(
            heap.add_private_field(&host, &mut budget, owner, name(4), Value::BigInt(integer))
                .unwrap()
        );
        let later = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        assert_eq!(
            heap.set_private(&host, &mut budget, owner, name(1), Value::Object(later)),
            Ok(jillclimb_heap::PrivateSet::Written)
        );
        let (data, checkpoint) = Packet::capture(&host, &budget, &heap);
        let positions: Vec<_> = data
            .0
            .iter()
            .enumerate()
            .filter_map(|(index, atom)| (*atom == Atom::U8(15)).then_some(index))
            .collect();
        let [field, method, accessor, external] = positions[..] else {
            panic!("unexpected private tags")
        };
        for mutation in [
            None,
            Some((field + 1, Atom::U32(7))),
            Some((field + 2, Atom::U32(0))),
            Some((field + 3, Atom::U8(255))),
            Some((field + 5, Atom::U32(field_index))),
            Some((method + 2, Atom::U32(1))),
            Some((method + 4, Atom::U32(7))),
            Some((accessor + 5, Atom::U32(0))),
            Some((external + 5, Atom::U32(78))),
        ] {
            let mut packet = data.clone();
            if let Some((index, value)) = mutation {
                packet.0[index] = value;
            }
            let (mut input, mut restored) =
                Decoder::new(&host, &mut packet, &checkpoint, &policy, 1).unwrap();
            let integer = input.claim_integers().unwrap().id(integer.index());
            let staged = finish(Heap::stage_snapshot(
                &host,
                &mut restored,
                &mut input,
                |external| {
                    Ok(matches!(
                        external,
                        ObjectKind::Function {
                            function: 0..=3,
                            ..
                        }
                    ) || external == ObjectKind::BigInt(integer))
                },
            ));
            if let Some((index, _)) = mutation {
                let expected = if index == external + 5 {
                    SnapshotError::Record(SnapshotRecordError::Reference)
                } else {
                    SnapshotError::Invalid
                };
                assert_eq!(staged.err(), Some(expected));
                assert_eq!(restored.used(Resource::MemoryBytes), 0);
            } else {
                let target = staged.unwrap();
                input.finish().unwrap();
                assert_eq!(
                    target.private_at(field_index),
                    Ok(Some(jillclimb_heap::PrivateBinding::Field(name(1))))
                );
                assert_eq!(
                    target.private(&host, &mut restored, owner, name(1)),
                    Ok(Some(jillclimb_heap::PrivateElement::Field(Value::Object(
                        later
                    ))))
                );
                assert_eq!(target.private_at(later.index()), Ok(None));
                assert_eq!(Packet::capture(&host, &restored, &target).0.0, data.0);
            }
            assert_eq!(host.live.load(Relaxed), 1);
        }
    }
}

/// Replaying a captured iterator on its own target used to create a live
/// self-reference that would fail on restore. Reject edits and invalid
/// inputs before publication, then successfully restore the original links.
#[test]
fn iterator_cycle() {
    use jillclimb_heap::IteratorCapture;

    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = finish(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
    finish(heap.reserve(&host, &mut budget, 4, 0)).unwrap();
    let target = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let future = ObjectId::new(target.index() + 1);
    for (id, capture) in [
        (future, IteratorCapture::Reject),
        (target, IteratorCapture::Wrapped(Some(future))),
    ] {
        assert!(matches!(
            heap.create_iterator_capture(&host, &mut budget, id, capture),
            Err(Fault::InvalidState)
        ));
    }
    let wrappers = [
        IteratorCapture::Wrapped(Some(target)),
        IteratorCapture::AsyncFromSync(None),
        IteratorCapture::Reject,
    ]
    .map(|capture| {
        let wrapper = heap
            .create_iterator_capture(&host, &mut budget, target, capture)
            .unwrap();
        let kind = heap.kind(wrapper).unwrap();
        assert_eq!(
            heap.create_object(&host, &mut budget, kind, None),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            heap.replace_kind(&host, &mut budget, target, kind),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            heap.batch()
                .commit_kind(&host, &mut budget, wrapper, ObjectKind::Ordinary),
            Err(Fault::InvalidState)
        );
        (wrapper, kind)
    });
    assert_eq!(wrappers[0].0, future);
    let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) = Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    assert_eq!(restored.kind(target).unwrap(), ObjectKind::Ordinary);
    for (wrapper, kind) in wrappers {
        assert_eq!(restored.kind(wrapper).unwrap(), kind);
    }
}

/// Iterator wrappers and rejection handlers retain earlier objects.
/// A non-callable next is valid on acquisition. Forged links fail on restore.
#[test]
fn iterator_links() {
    let object = |kind| Record::Object {
        realm: jillclimb_value::RealmId::PRIMARY,
        kind,
        prototype: None,
        extensible: true,
    };
    let image = |iterator, next: Option<u32>, rejected, valid| {
        let iterator = ObjectId::new(iterator);
        let next = next.map(ObjectId::new);
        for wrapper in [
            ObjectKind::AsyncFromSync { iterator, next },
            ObjectKind::WrappedIterator { iterator, next },
        ] {
            let records = [
                Record::String { end: 0 },
                object(ObjectKind::Ordinary),
                object(wrapper),
                object(ObjectKind::IteratorReject(ObjectId::new(rejected))),
                object(ObjectKind::IteratorUnwrap(true)),
                object(ObjectKind::IteratorUnwrap(false)),
            ];
            check_image(&records, &[], valid);
        }
    };
    image(1, Some(1), 1, true);
    image(1, None, 2, true);
    for wrong in [0, 2, 3, u32::MAX] {
        image(wrong, None, 1, false);
        image(1, Some(wrong), 1, false);
    }
    for wrong in [0, 3, 4, u32::MAX] {
        image(1, None, wrong, false);
    }
}

/// Only the inner iterator can postdate a suspended helper. Reject
/// fabricated cursors and release their storage even without quotas.
#[test]
fn iterator_helper_states() {
    let object = |kind| Record::Object {
        realm: jillclimb_value::RealmId::PRIMARY,
        kind,
        prototype: None,
        extensible: true,
    };
    let callable = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call));
    let image = |state, valid| {
        let rows = [
            Record::String { end: 0 },
            object(ObjectKind::Ordinary),
            object(callable),
            object(ObjectKind::IteratorHelper(state)),
            object(ObjectKind::Ordinary),
            object(callable),
        ];
        check_image(&rows, &[], valid);
    };
    image(State::Completed, true);
    // Encode the wire fields independently. Impossible positions are
    // rejected before the heap's owner and callability checks run.
    let suspended = |yielded: bool,
                     iterator: u32,
                     next: Option<u32>,
                     count: f64,
                     tag: u8,
                     ids: &[u32],
                     valid: Option<bool>| {
        let host = Provider::default();
        let policy = Policy::permissive();
        let budget = Budget::new(&policy);
        let mut data = Packet::default();
        let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
        out.u8(if yielded { 2 } else { 1 }).unwrap();
        out.u32(iterator).unwrap();
        out.flag(next.is_some()).unwrap();
        if let Some(id) = next {
            out.u32(id).unwrap();
        }
        out.u64(count.to_bits()).unwrap();
        out.u8(tag).unwrap();
        for &id in ids {
            out.u32(id).unwrap();
        }
        let checkpoint = out.finish().unwrap();
        let mut stream = data.clone();
        let (mut input, _) = Decoder::new(&host, &mut stream, &checkpoint, &policy, 1).unwrap();
        let result = State::read(&mut input);
        if let Some(valid) = valid {
            let state = result.unwrap();
            input.finish().unwrap();
            let mut saved = Packet::default();
            let mut out = Encoder::new(&host, &mut saved, &budget, 1).unwrap();
            state.write(&mut out).unwrap();
            out.finish().unwrap();
            assert_eq!(saved.0, data.0);
            image(state, valid);
        } else {
            assert!(matches!(result, Err(SnapshotError::Invalid)));
        }
    };
    let next = Some(2);
    let inner = &[2, 4, 5];
    suspended(false, 1, next, 0.0, 4, &[2], Some(true));
    suspended(true, 1, next, 1.0, 5, inner, Some(true));
    for bad in [None, Some(1)] {
        suspended(false, 1, bad, 0.0, 4, &[2], Some(true));
        suspended(true, 1, bad, 1.0, 5, inner, Some(false));
    }
    for index in [0, 3, 5, u32::MAX] {
        suspended(false, index, next, 0.0, 4, &[2], Some(false));
        suspended(false, 1, Some(index), 0.0, 4, &[2], Some(false));
        suspended(false, 1, next, 0.0, 2, &[index], Some(false));
    }
    for ids in [[2, 0, 2], [2, 1, 4], [2, 4, 6]] {
        suspended(true, 1, next, 1.0, 5, &ids, Some(false));
    }
    suspended(false, 1, next, 0.0, 3, &[1], Some(false));
    suspended(true, 1, next, 1.0, 4, &[2], None);
    suspended(false, 1, next, 0.0, 5, inner, None);
    let last = 9_007_199_254_740_992.0;
    for count in [
        0.0,
        -0.0,
        -1.0,
        f64::NAN,
        0.5,
        f64::NEG_INFINITY,
        f64::INFINITY,
        last + 2.0,
    ] {
        suspended(true, 1, next, count, 5, inner, None);
    }
    suspended(true, 1, next, last, 5, inner, Some(true));
    for tag in [2, 3] {
        suspended(false, 1, next, 1.0, tag, &[2], None);
        suspended(true, 1, next, 0.0, tag, &[2], None);
        suspended(true, 1, next, last, tag, &[2], Some(true));
    }
    for tag in [0, 1] {
        suspended(false, 1, next, last - 1.0, tag, &[], Some(true));
        suspended(false, 1, next, f64::INFINITY, tag, &[], Some(true));
        suspended(false, 1, next, last, tag, &[], None);
        suspended(true, 1, next, 0.0, tag, &[], Some(true));
        suspended(true, 1, next, last - 1.0, tag, &[], None);
        suspended(
            true,
            1,
            next,
            last - 2.0,
            tag,
            &[],
            (tag == 0).then_some(true),
        );
        suspended(
            true,
            1,
            next,
            f64::INFINITY,
            tag,
            &[],
            (tag == 0).then_some(true),
        );
    }
}

/// A copied window cannot transfer its private history. An invalid
/// row rolls back its entire suffix before the same helper retries.
#[test]
fn buffered_history_stays_with_its_helper() {
    let policy = Policy::permissive();
    let host = Provider::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 12, 0)).unwrap();
    let iterator = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let next = heap
        .create_object(
            &host,
            &mut budget,
            ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call)),
            None,
        )
        .unwrap();
    let initial = Buffered {
        iterator,
        next: Some(next),
        width: NonZeroU32::new(3).unwrap(),
        kind: BufferKind::Windows { partial: false },
    };
    let kind = ObjectKind::IteratorHelper(State::Buffered(initial));
    let mode = jillclimb_heap::BufferedMode::Windows {
        width: initial.width,
        partial: false,
    };
    let id = heap
        .create_buffered_helper(&host, &mut budget, iterator, Some(next), mode, None)
        .unwrap();
    assert!(matches!(
        heap.replace_kind(&host, &mut budget, id, ObjectKind::Ordinary),
        Err(Fault::InvalidState)
    ));
    // Only the helper's payer may return, close or publish its next result.
    let mut peer = Budget::new(&policy);
    assert_eq!(
        heap.begin_buffered_step(&host, &mut peer, id, initial, true),
        Err(Fault::InvalidState)
    );
    heap.begin_buffered_step(&host, &mut budget, id, initial, false)
        .unwrap();
    assert_eq!(
        heap.finish_buffered_step(&host, &mut peer, id),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.batch()
            .commit_buffered_step(&host, &mut peer, id, Some(&[Value::Boolean(true); 3])),
        Err(Fault::InvalidState)
    );
    assert_eq!(peer.used(Resource::Fuel), 0);
    let reading = heap.kind(id).unwrap();
    assert!(matches!(
        heap.create_object(&host, &mut budget, reading, None),
        Err(Fault::InvalidState)
    ));
    let row = [Value::Boolean(true); 3];
    let invalid = [row[0], row[1], Value::Object(ObjectId::new(u32::MAX))];
    let count = heap.slot_count().unwrap();
    for bad in [&row[..2], &invalid[..]] {
        assert!(
            heap.batch()
                .commit_buffered_step(&host, &mut budget, id, Some(bad))
                .is_err()
        );
        assert_eq!(heap.slot_count().unwrap(), count);
        assert_eq!(heap.kind(id).unwrap(), reading);
    }
    heap.batch()
        .commit_buffered_step(&host, &mut budget, id, Some(&row))
        .unwrap();
    let copy = heap.kind(id).unwrap();
    assert!(matches!(
        heap.create_object(&host, &mut budget, copy, None),
        Err(Fault::InvalidState)
    ));
    let neighbor = heap
        .create_buffered_helper(&host, &mut budget, iterator, Some(next), mode, None)
        .unwrap();
    assert!(matches!(
        heap.batch().commit_kind(&host, &mut budget, neighbor, copy),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        heap.begin_buffered_step(&host, &mut budget, id, initial, false),
        Err(Fault::InvalidState)
    ));
    let (mut packet, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut staging) =
        Decoder::new(&host, &mut packet, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut staging, &mut input)).unwrap();
    input.finish().unwrap();
    assert_eq!(restored.kind(id).unwrap(), copy);
    assert_eq!(restored.kind(neighbor).unwrap(), kind);
}

/// A writable view can replay another capture at the same address.
/// A window must not attach its new lists to a discarded chunks helper.
#[test]
fn buffered_step_checks_the_writable_capture() {
    use jillclimb_heap::BufferedMode;
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 8, 0)).unwrap();
    let source = heap
        .create_object(
            &host,
            &mut budget,
            ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call)),
            None,
        )
        .unwrap();
    let width = NonZeroU32::new(2).unwrap();
    let start = |heap: &mut Heap<Provider>, budget: &mut Budget, mode| {
        let id = heap
            .create_buffered_helper(&host, budget, source, Some(source), mode, None)
            .unwrap();
        let ObjectKind::IteratorHelper(State::Buffered(buffer)) = heap.kind(id).unwrap() else {
            panic!("lost helper")
        };
        heap.begin_buffered_step(&host, budget, id, buffer, false)
            .unwrap();
        (id, heap.kind(id).unwrap())
    };
    let (id, stale) = start(&mut heap.batch(), &mut budget, BufferedMode::Chunks(width));
    let swap = Some((id.index() as usize, 7));
    *host.swap.lock().unwrap() = swap;
    let (live, expected) = start(
        &mut heap,
        &mut budget,
        BufferedMode::Windows {
            width,
            partial: true,
        },
    );
    assert_eq!(live, id);
    let count = heap.slot_count().unwrap();
    let row = [Value::Undefined; 2];
    *host.swap.lock().unwrap() = swap;
    assert_eq!(
        heap.batch()
            .commit_buffered_step(&host, &mut budget, id, Some(&row)),
        Err(Fault::InvalidState)
    );
    assert_eq!(heap.kind(id), Ok(stale));
    assert_eq!(heap.slot_count().unwrap(), count);
    *host.swap.lock().unwrap() = swap;
    heap.create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    assert_eq!(heap.kind(id), Ok(expected));
    heap.batch()
        .commit_buffered_step(&host, &mut budget, id, Some(&row))
        .unwrap();
}

/// A sliding window needs one full block and at most one strictly
/// shorter tail. Neither list may cross an earlier ownership boundary.
#[test]
fn buffered_iterator_states() {
    let object = |kind| Record::Object {
        realm: jillclimb_value::RealmId::PRIMARY,
        kind,
        prototype: None,
        extensible: true,
    };
    let item = |previous| Record::Argument(Some((previous, Value::Object(ObjectId::new(0)))));
    let image = |buffer, valid| {
        let entries = [
            object(ObjectKind::Ordinary),
            object(ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call))),
            Record::Argument(None),
            object(ObjectKind::IteratorHelper(State::Buffered(buffer))),
            Record::Argument(None),
            item(4),
            item(5),
            item(4),
            Record::Argument(None),
            item(8),
            item(9),
            item(2),
            item(11),
        ];
        check_image(&entries, &[], valid);
    };
    let initial = Buffered {
        iterator: ObjectId::new(0),
        next: Some(ObjectId::new(1)),
        width: NonZeroU32::new(3).unwrap(),
        kind: BufferKind::Windows { partial: true },
    };
    let sliding = |full, tail| Buffered {
        kind: BufferKind::Sliding { full, tail },
        ..initial
    };
    let live = sliding(6, Some(9));
    image(initial, true);
    image(sliding(6, None), true);
    image(live, true);
    for full in [0, 1, 2, 3, 4, 5, 9, 12, u32::MAX] {
        image(sliding(full, None), false);
    }
    for tail in [1, 5, 6, 7, 8, 10, 11, u32::MAX] {
        image(sliding(6, Some(tail)), false);
    }
    for width in [1, 2, 4, u32::MAX] {
        let width = NonZeroU32::new(width).unwrap();
        image(Buffered { width, ..initial }, true);
        image(Buffered { width, ..live }, false);
    }
    for next in [None, Some(ObjectId::new(0))] {
        image(Buffered { next, ..initial }, true);
        image(Buffered { next, ..live }, false);
        for yielded in [true, false] {
            image(
                Buffered {
                    kind: BufferKind::Chunks { yielded },
                    next,
                    ..initial
                },
                !yielded,
            );
        }
    }
    for index in [2, 3, 6, u32::MAX] {
        let id = ObjectId::new(index);
        image(
            Buffered {
                iterator: id,
                ..initial
            },
            false,
        );
        image(
            Buffered {
                next: Some(id),
                ..initial
            },
            false,
        );
    }
}

/// A thrown iterator reply cannot finish the same numbered helper
/// in a different heap. Both calls still accept their own replies.
#[test]
fn lazy_reply_cannot_finish_another_heap() {
    use jillclimb_call::{BuiltinStep, Call, CallStep};
    use jillclimb_intrinsic::IteratorMethod;
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut open = || {
            let mut heap = Heap::new();
            finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
            let iterator = heap
                .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
                .unwrap();
            let next = heap
                .create_object(
                    &host,
                    &mut budget,
                    ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call)),
                    None,
                )
                .unwrap();
            let mode = jillclimb_iterator_state::Start::Map(next);
            let helper = heap
                .create_lazy_helper(&host, &mut budget, iterator, Some(next), mode, None)
                .unwrap();
            let call = Call {
                args: &[],
                receiver: Value::Object(helper),
                new_target: None,
            };
            let CallStep::Call { resume, .. } = finish(jillclimb_iterator_lazy::begin(
                &host,
                &mut budget,
                &mut heap,
                IteratorMethod::HelperNext,
                call,
            ))
            .unwrap() else {
                panic!()
            };
            (heap, helper, resume)
        };
        let (mut left, id, reply) = open();
        let (mut right, peer, other) = open();
        assert_eq!(id, peer);
        let before = right.kind(peer).unwrap();
        let fuel = budget.used(Resource::Fuel);
        let attempt = finish(reply.resume(&host, &mut budget, &mut right, Err(Value::Null)));
        assert!(
            matches!(attempt, Err(Fault::InvalidState)),
            "{attempt:?} {:?}",
            right.kind(peer)
        );
        assert_eq!(right.kind(peer).unwrap(), before);
        assert_eq!(budget.used(Resource::Fuel), fuel);
        // A matching reply on its original heap cannot charge a different task.
        let mut other_budget = Budget::new(&policy);
        let attempt = finish(reply.resume(&host, &mut other_budget, &mut left, Err(Value::Null)));
        assert!(matches!(attempt, Err(Fault::InvalidState)));
        assert_eq!(other_budget.used(Resource::Fuel), 0);
        for (heap, resume) in [(&mut left, reply), (&mut right, other)] {
            assert!(matches!(
                finish(resume.resume(&host, &mut budget, heap, Err(Value::Null))),
                Ok(CallStep::Complete(BuiltinStep::Throw(Value::Null)))
            ));
            assert_eq!(
                heap.kind(id).unwrap(),
                ObjectKind::IteratorHelper(State::Completed)
            );
        }
    }
}

/// A lazy yield cannot publish a forward capture by replaying a newer helper.
#[test]
fn lazy_yields_retain_the_executing_capture() {
    use jillclimb_iterator_state::{Advanced, Cursor, LazyYield, Position, Start, Yielded};
    let policy = Policy::permissive();
    let host = Provider::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 6, 0)).unwrap();
    let old = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let f = heap
        .create_object(
            &host,
            &mut budget,
            ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call)),
            None,
        )
        .unwrap();
    let cursor = Cursor {
        iterator: old,
        next: Some(f),
        position: Position::Start(Start::Map(f)),
    };
    let helper = heap
        .create_lazy_helper(&host, &mut budget, old, Some(f), Start::Map(f), None)
        .unwrap();
    let copy = heap.kind(helper).unwrap();
    assert!(matches!(
        heap.replace_kind(&host, &mut budget, old, copy),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        heap.create_object(&host, &mut budget, copy, None),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        heap.create_lazy_helper(&host, &mut budget, old, Some(f), Start::Map(old), None),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        heap.begin_lazy_step(
            &host,
            &mut budget,
            helper,
            Cursor {
                iterator: f,
                ..cursor
            },
            false
        ),
        Err(Fault::InvalidState)
    ));
    // Only the helper's payer may return, close or publish its next result.
    let mut peer = Budget::new(&policy);
    assert_eq!(
        heap.begin_lazy_step(&host, &mut peer, helper, cursor, true),
        Err(Fault::InvalidState)
    );
    heap.begin_lazy_step(&host, &mut budget, helper, cursor, false)
        .unwrap();
    assert_eq!(
        heap.finish_lazy_step(&host, &mut peer, helper),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.batch()
            .commit_lazy_step(&host, &mut peer, helper, Some(LazyYield::One)),
        Err(Fault::InvalidState)
    );
    assert_eq!(peer.used(Resource::Fuel), 0);
    let count = heap.slot_count().unwrap();
    let mut batch = heap.batch();
    batch
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    assert!(matches!(
        batch.commit_lazy_step(
            &host,
            &mut budget,
            helper,
            Some(LazyYield::Filter(Advanced::FIRST))
        ),
        Err(Fault::InvalidState)
    ));
    assert_eq!(heap.slot_count().unwrap(), count);
    let mut data = Packet::default();
    let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
    assert!(matches!(
        State::Executing(jillclimb_iterator_state::Active::new(cursor)).write(&mut out),
        Err(SnapshotError::Invalid)
    ));
    let spent = budget.used(Resource::Fuel);
    heap.batch()
        .commit_lazy_step(&host, &mut budget, helper, Some(LazyYield::One))
        .unwrap();
    assert_eq!(budget.used(Resource::Fuel), spent + 1);
    let (mut packet, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut staging) =
        Decoder::new(&host, &mut packet, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut staging, &mut input)).unwrap();
    input.finish().unwrap();
    assert_eq!(restored.kind(old).unwrap(), ObjectKind::Ordinary);
    assert_eq!(
        restored.kind(helper).unwrap(),
        ObjectKind::IteratorHelper(State::Suspended(Cursor {
            position: Position::Yielded(Yielded::Map(f, Advanced::FIRST)),
            ..cursor
        }))
    );
}

/// The outer capture is fixed. A flattened iterator may be newer than the
/// helper, but only a callable inner next can survive a successful yield.
#[test]
fn lazy_flattening_validates_new_references_before_publication() {
    use jillclimb_iterator_state::{Advanced, LazyYield, Start};
    let host = Provider::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 5, 0)).unwrap();
    let f = heap
        .create_object(
            &host,
            &mut budget,
            ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call)),
            None,
        )
        .unwrap();
    let helper = heap
        .create_lazy_helper(&host, &mut budget, f, Some(f), Start::FlatMap(f), None)
        .unwrap();
    let ObjectKind::IteratorHelper(State::Suspended(cursor)) = heap.kind(helper).unwrap() else {
        panic!("lost helper")
    };
    heap.begin_lazy_step(&host, &mut budget, helper, cursor, false)
        .unwrap();
    let iterator = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let step = |next| {
        Some(LazyYield::Inner {
            iterator,
            next,
            index: Advanced::FIRST,
        })
    };
    assert!(matches!(
        heap.batch()
            .commit_lazy_step(&host, &mut budget, helper, step(iterator)),
        Err(Fault::InvalidState)
    ));
    heap.batch()
        .commit_lazy_step(&host, &mut budget, helper, step(f))
        .unwrap();
    let (mut packet, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut staging) =
        Decoder::new(&host, &mut packet, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut staging, &mut input)).unwrap();
    input.finish().unwrap();
    assert_eq!(restored.kind(helper).unwrap(), heap.kind(helper).unwrap());
}

/// Display names carry 42 valid settings per locale. Every reserved
/// encoding must release the staged heap under either preset.
#[test]
fn restored_display_names() {
    use jillclimb_display_style::{Fallback, LanguageDisplay, Settings, Style};

    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
        let settings = Settings {
            locale: jillclimb_display_style::Locale::English,
            kind: jillclimb_display_style::Kind::Language(LanguageDisplay::Standard),
            style: Style::Narrow,
            fallback: Fallback::None,
        };
        let kind = ObjectKind::DisplayNames(settings);
        let object = heap.create_object(&host, &mut budget, kind, None).unwrap();
        let (saved, checkpoint) = Packet::capture(&host, &budget, &heap);
        drop(heap);
        assert_eq!(*saved.0.back().unwrap(), Atom::U8(41));
        let mut accepted = 0;
        for token in 0..=u8::MAX {
            let mut data = saved.clone();
            *data.0.back_mut().unwrap() = Atom::U8(token);
            let (mut input, mut staging) =
                Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
            let result = finish(Heap::read_snapshot(&host, &mut staging, &mut input));
            if token < 5 * 48 && token & 7 != 7 {
                let restored = result.unwrap();
                input.finish().unwrap();
                let ObjectKind::DisplayNames(decoded) = restored.kind(object).unwrap() else {
                    panic!("lost display names")
                };
                assert_eq!(decoded.token(), token);
                let locale = ["en", "ar", "es", "fr", "en-US"][usize::from(token / 48)];
                assert_eq!(decoded.locale.name(), locale);
                let mut replay = Packet::capture(&host, &staging, &restored).0;
                assert_eq!(*replay.0.back().unwrap(), Atom::U8(token));
                *replay.0.back_mut().unwrap() = Atom::U8(41);
                assert_eq!(replay.0, saved.0);
                if token == 41 {
                    assert_eq!(decoded, settings);
                }
                accepted += 1;
            } else {
                assert!(matches!(result, Err(SnapshotError::Invalid)));
                assert_eq!(staging.used(Resource::MemoryBytes), 0);
            }
            assert_eq!(host.live.load(Relaxed), 0);
        }
        assert_eq!(accepted, 5 * 42);
    }
}

/// A private method group refers to shared class definitions even if
/// its receiver is the class. Restore rejects partial or redirected groups.
#[test]
fn private_method_snapshots() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 16, 0)).unwrap();
        let guest = |function, home| ObjectKind::Function {
            program: 0,
            environment: 1,
            function,
            home: Some(home),
        };
        let prototype = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let class = stage_method(&host, &mut budget, &mut heap, guest(0, prototype));
        let receiver = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let name = |n| jillclimb_value::PrivateId::new(n).unwrap();
        let mut captures = Vec::new();
        for (function, key, is_static) in [
            (1, 1, false),
            (2, 2, true),
            (3, 3, false),
            (4, 1, false),
            (5, 2, true),
        ] {
            let mut batch = heap.batch();
            let home = if is_static { class } else { prototype };
            let id = stage_method(&host, &mut budget, &mut batch, guest(function, home));
            captures.push(id);
            let element = match function {
                1 | 5 => PrivateDeclaration::Get(id),
                3 => PrivateDeclaration::Method(id),
                _ => PrivateDeclaration::Set(id),
            };
            assert!(
                batch
                    .define_private_method(&host, &mut budget, class, name(key), element, is_static)
                    .unwrap()
            );
        }
        // A hidden definition reserves the name for this class's own stamp.
        assert_eq!(heap.private(&host, &mut budget, class, name(1)), Ok(None));
        assert_eq!(
            heap.add_private_field(&host, &mut budget, class, name(1), Value::Null),
            Ok(false)
        );
        let start = heap.slot_count().unwrap();
        for owner in [class, receiver] {
            assert!(finish(heap.add_instance_methods(&host, &mut budget, class, owner)).unwrap());
        }
        let later = stage_method(&host, &mut budget, &mut heap, guest(6, prototype));
        // A captured group cannot gain a new definition, including after restore.
        let reject_late = |heap: &mut Heap<Provider>, budget: &mut Budget| {
            finish(heap.reserve(&host, budget, 2, 0)).unwrap();
            let before = heap.slot_count();
            let mut batch = heap.batch();
            let id = stage_method(&host, budget, &mut batch, guest(6, prototype));
            assert_eq!(
                batch.define_private_method(
                    &host,
                    budget,
                    class,
                    name(4),
                    PrivateDeclaration::Method(id),
                    false
                ),
                Err(Fault::InvalidState)
            );
            assert_eq!(heap.slot_count(), before);
        };
        reject_late(&mut heap, &mut budget);
        let (data, checkpoint) = Packet::capture(&host, &budget, &heap);
        let positions: Vec<_> = data
            .0
            .iter()
            .enumerate()
            .filter_map(|(index, atom)| (*atom == Atom::U8(15)).then_some(index))
            .collect();
        let [accessor, own, method, _, _, first, second] = positions[..] else {
            panic!("unexpected private records");
        };
        let pair = PrivateFunctions::accessors(Some(captures[0]), Some(captures[3])).unwrap();
        let allowed = |kind| {
            Ok(matches!(
                kind,
                ObjectKind::Function {
                    program: 0,
                    environment: 1,
                    function: 0..=6,
                    ..
                }
            ))
        };
        let mut packet = data.clone();
        let (mut input, mut resumed) =
            Decoder::new(&host, &mut packet, &checkpoint, &policy, 1).unwrap();
        let mut target = finish(Heap::stage_snapshot(
            &host,
            &mut resumed,
            &mut input,
            allowed,
        ))
        .unwrap();
        input.finish().unwrap();
        reject_late(&mut target, &mut resumed);
        assert_eq!(Packet::capture(&host, &resumed, &target).0.0, data.0);
        assert_eq!(
            target.private_at(captures[0].index() + 1),
            Ok(Some(PrivateBinding::Method {
                name: name(1),
                class,
                element: pair,
                is_static: false,
            }))
        );
        assert_eq!(
            target.private_at(start),
            Ok(Some(PrivateBinding::Instance(name(3))))
        );
        for owner in [receiver, class] {
            assert_eq!(
                target.private(&host, &mut resumed, owner, name(1)),
                Ok(Some(PrivateElement::Functions(pair)))
            );
            assert_eq!(
                target.private(&host, &mut resumed, owner, name(3)),
                Ok(Some(PrivateElement::Functions(PrivateFunctions::Single(
                    PrivateDeclaration::Method(captures[2])
                ))))
            );
            assert_eq!(
                target.set_private(&host, &mut resumed, owner, name(1), Value::Null),
                Ok(PrivateSet::Setter(captures[3]))
            );
            assert!(
                !finish(target.add_instance_methods(&host, &mut resumed, class, owner)).unwrap()
            );
        }
        assert_eq!(
            target.private(&host, &mut resumed, receiver, name(2)),
            Ok(None)
        );
        assert_eq!(
            target.private(&host, &mut resumed, class, name(2)),
            Ok(Some(PrivateElement::Functions(
                PrivateFunctions::accessors(Some(captures[4]), Some(captures[1])).unwrap()
            )))
        );
        // Only the matching constructor can stamp its reserved name.
        let mut batch = target.batch();
        let id = stage_method(&host, &mut resumed, &mut batch, guest(1, prototype));
        assert!(
            batch
                .define_private_method(
                    &host,
                    &mut resumed,
                    later,
                    name(1),
                    PrivateDeclaration::Method(id),
                    false
                )
                .unwrap()
        );
        assert!(!finish(target.add_instance_methods(&host, &mut resumed, class, later)).unwrap());
        assert!(finish(target.add_instance_methods(&host, &mut resumed, later, later)).unwrap());
        drop(target);
        let reject = |mut packet: Packet| {
            let (mut input, mut resumed) =
                Decoder::new(&host, &mut packet, &checkpoint, &policy, 1).unwrap();
            assert!(matches!(
                finish(Heap::stage_snapshot(
                    &host,
                    &mut resumed,
                    &mut input,
                    allowed
                )),
                Err(SnapshotError::Invalid)
            ));
            assert_eq!(resumed.used(Resource::MemoryBytes), 0);
            assert_eq!(host.live.load(Relaxed), 1);
        };
        for (pos, replacement) in [
            (accessor + 3, Atom::U8(2)),
            (accessor + 5, Atom::U32(captures[3].index())),
            (accessor + 7, Atom::U32(later.index())),
            (own + 3, Atom::U8(4)),
            (own + 5, Atom::U32(captures[0].index())),
            (method + 1, Atom::U32(receiver.index())),
            (method + 4, Atom::U32(later.index())),
            (first + 2, Atom::U32(2)),
            (first + 4, Atom::U32(0)),
            (first + 4, Atom::U32(captures[1].index() + 1)),
            (first + 4, Atom::U32(start)),
            (first + 4, Atom::U32(later.index())),
            (second + 1, Atom::U32(prototype.index())),
        ] {
            let mut packet = data.clone();
            packet.0[pos] = replacement;
            reject(packet);
        }
        // Removing both optional functions leaves a well-framed but invalid definition.
        let mut empty = data.clone();
        empty.0[accessor + 4] = Atom::U8(0);
        empty.0[accessor + 5] = Atom::U8(0);
        empty.0.drain(accessor + 6..accessor + 8);
        reject(empty);
        let mut swapped = data.clone();
        for i in 0..5 {
            swapped.0.swap(first + i, second + i);
        }
        reject(swapped);
    }
}

/// Failed or suspended growth and fuel exhaustion partway through installation
/// publish no brands. Only the heap payer can install the methods.
#[test]
fn atomic_instance_methods() {
    fn prepare(
        host: &Provider,
        policy: &Policy,
    ) -> (OwnedHeap<Provider>, OwnedBudget, ObjectId, ObjectId) {
        let mut budget = Budget::new(policy);
        let mut heap = Heap::new();
        finish(heap.reserve(host, &mut budget, 8, 9)).unwrap();
        let kind = |function| ObjectKind::Function {
            program: 0,
            function,
            environment: 0,
            home: None,
        };
        let mut constructors = heap.batch();
        let class = constructors
            .create_object(host, &mut budget, kind(0), None)
            .unwrap();
        let target = constructors
            .create_object(host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let key = constructors
            .intern_str(host, &mut budget, "prototype")
            .unwrap();
        let descriptor = Descriptor {
            configurable: false,
            enumerable: false,
            kind: Kind::Data {
                value: Value::Object(target),
                writable: false,
            },
        };
        assert!(
            constructors
                .define(
                    host,
                    &mut budget,
                    class,
                    PropertyKey::String(key),
                    descriptor.into()
                )
                .unwrap()
        );
        constructors.set_home(class, FunctionHome::Class).unwrap();
        constructors.commit();
        for index in 1..=2 {
            let mut batch = heap.batch();
            let method = batch
                .create_object(host, &mut budget, kind(index), None)
                .unwrap();
            batch
                .set_home(method, FunctionHome::Method(target))
                .unwrap();
            assert!(
                batch
                    .define_private_method(
                        host,
                        &mut budget,
                        class,
                        jillclimb_value::PrivateId::new(index).unwrap(),
                        jillclimb_heap::PrivateDeclaration::Method(method),
                        false
                    )
                    .unwrap()
            );
        }
        (heap, budget, class, target)
    }

    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let name = |n| jillclimb_value::PrivateId::new(n).unwrap();
        let (mut heap, mut budget, class, target) = prepare(&host, &policy);
        let bytes = budget.used(Resource::MemoryBytes);
        for request in [
            Request::Refuse,
            Request::Short,
            Request::Long,
            Request::Delay,
        ] {
            *host.slots.lock().unwrap() = request;
            let result = pin!(heap.add_instance_methods(&host, &mut budget, class, target))
                .poll(&mut Context::from_waker(Waker::noop()));
            match request {
                Request::Refuse => assert!(matches!(result, Poll::Ready(Err(Fault::Host(_))))),
                Request::Short | Request::Long => {
                    assert_eq!(result, Poll::Ready(Err(Fault::Capacity)))
                }
                Request::Delay => assert_eq!(result, Poll::Pending),
                Request::Ready => unreachable!(),
            }
            assert_eq!(host.live.load(Relaxed), 2);
            assert_eq!(budget.used(Resource::MemoryBytes), bytes);
            assert_eq!(heap.slot_count(), Ok(8));
        }
        *host.slots.lock().unwrap() = Request::Ready;
        finish(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
        assert_eq!(
            finish(heap.add_instance_methods(&host, &mut Budget::new(&policy), class, target)),
            Err(Fault::InvalidState)
        );
        let setup = {
            let (mut heap, mut attempt, class, target) = prepare(&host, &policy);
            finish(heap.reserve(&host, &mut attempt, 2, 0)).unwrap();
            let setup = attempt.used(Resource::Fuel);
            host.cancel_on_write.store(true, Relaxed);
            assert_eq!(
                finish(heap.add_instance_methods(&host, &mut attempt, class, target)),
                Err(Fault::Cancelled)
            );
            host.cancelled.store(false, Relaxed);
            assert_eq!(heap.slot_count(), Ok(8));
            setup
        };
        let mut limit = policy.clone();
        for fuel in 0..5 {
            limit.set(Resource::Fuel, Limit::Finite(setup + fuel));
            let (mut heap, mut attempt, class, target) = prepare(&host, &limit);
            finish(heap.reserve(&host, &mut attempt, 2, 0)).unwrap();
            assert_eq!(
                finish(heap.add_instance_methods(&host, &mut attempt, class, target)),
                Err(Fault::Exhausted(Resource::Fuel))
            );
            assert_eq!(heap.slot_count(), Ok(8));
        }
        for n in [1, 2] {
            assert_eq!(heap.private(&host, &mut budget, target, name(n)), Ok(None));
        }
        assert!(finish(heap.add_instance_methods(&host, &mut budget, class, target)).unwrap());
        assert_eq!(heap.slot_count(), Ok(10));
    }
}

/// Restore derives all property links, including across large slot gaps.
/// A repeated key is valid only when its earlier record was deleted.
#[test]
fn restore_property_duplicates() {
    let owner = ObjectId::new(0);
    let mut rows = vec![Record::Object {
        realm: jillclimb_value::RealmId::PRIMARY,
        kind: ObjectKind::Ordinary,
        prototype: None,
        extensible: true,
    }];
    let mut first = None;
    for i in 0..768 {
        if i == 128 {
            rows.extend((0..300).map(|_| Record::Symbol(None)));
        }
        let id = jillclimb_value::SymbolId::new(u32::try_from(rows.len()).unwrap());
        rows.push(Record::Symbol(None));
        let record = Record::Property {
            owner,
            key: PropertyKey::Symbol(id),
            descriptor: Some(Descriptor::data(Value::Null)),
        };
        if i == 0 {
            first = Some((rows.len(), id));
        }
        rows.push(record);
    }
    let (index, id) = first.unwrap();
    rows.push(Record::Property {
        owner,
        key: PropertyKey::Symbol(id),
        descriptor: Some(Descriptor::data(Value::Boolean(true))),
    });
    check_image(&rows, &[], false);
    let Record::Property { descriptor, .. } = &mut rows[index] else {
        panic!();
    };
    *descriptor = None;
    check_image(&rows, &[], true);
}

/// A snapshot property record accepts only strings and symbols. Even a
/// well-formed value of another kind must be rejected without coercion.
#[test]
fn snapshot_key_types() {
    let host = Provider::default();
    let policy = Policy::default();
    let budget = Budget::new(&policy);
    for value in [
        Value::Undefined,
        Value::Null,
        Value::Boolean(true),
        Value::Number(1.0),
        Value::Object(ObjectId::new(0)),
        Value::BigInt(BigIntId::ZERO),
    ] {
        let mut data = Packet::default();
        let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
        out.u8(5).unwrap();
        out.u32(0).unwrap();
        out.value(value).unwrap();
        out.flag(false).unwrap();
        let cp = out.finish().unwrap();
        let (mut input, _) = Decoder::new(&host, &mut data, &cp, &policy, 1).unwrap();
        assert!(matches!(
            Record::read(&mut input),
            Err(SnapshotError::Invalid)
        ));
    }
}

/// A slot scan can observe internal await records but guest object lookups
/// cannot. Neither operation may trust the extent seen by an earlier read.
#[test]
fn compact_reads_check_identity_and_each_host_view() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        finish(heap.reserve(&host, &mut budget, 12, 12)).unwrap();
        let id = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let text = heap.intern(&host, &mut budget, &[65, 66]).unwrap();
        let source = heap
            .create_promise(&host, &mut budget, FreshPromise::Completed(Ok(())), None)
            .unwrap();
        let (internal, _) =
            jillclimb_heap::PromiseFunctions::with_prototype(&host, &mut budget, &mut heap, None)
                .unwrap()
                .await_pair(source, None)
                .unwrap();
        assert_eq!(heap.slot_count_compact(), Ok(12));
        assert!(matches!(heap.object_at_compact(text.index()), Ok(None)));
        assert!(matches!(
            heap.kind_compact(ObjectId::new(text.index())),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            heap.object_at_compact(internal.index()),
            Ok(Some(ObjectKind::Await { .. }))
        ));
        assert!(matches!(
            heap.kind_compact(internal),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            heap.object_at_compact(12),
            Err(Fault::InvalidState)
        ));
        host.short_read.store(2, Relaxed);
        assert!(matches!(heap.kind_compact(id), Ok(ObjectKind::Ordinary)));
        assert!(matches!(
            heap.object_at_compact(id.index()),
            Err(Fault::Capacity)
        ));
        host.short_read.store(1, Relaxed);
        assert!(matches!(heap.kind_compact(id), Err(Fault::Capacity)));
        assert!(matches!(
            heap.object_at(id.index()),
            Ok(Some(ObjectKind::Ordinary))
        ));
    }
}

/// Date images accept clipped instants and preserve NaN payloads.
/// Corrupt the encoded slot because raw numbers cannot enter a Date record.
#[test]
fn date_images() {
    const LIMIT: f64 = 8_640_000_000_000_000.0;
    let records = [Record::Object {
        realm: jillclimb_value::RealmId::PRIMARY,
        kind: ObjectKind::Date(jillclimb_date::DateValue::new(None)),
        prototype: None,
        extensible: true,
    }];
    let check = |number: f64, valid| {
        check_edited_image(&records, &[], valid, |packet| {
            let Some(Atom::U64(bits)) = packet.0.back_mut() else {
                panic!("missing date slot");
            };
            *bits = number.to_bits();
        });
    };
    for number in [0.0, LIMIT, -LIMIT, f64::from_bits(f64::NAN.to_bits() | 1)] {
        check(number, true);
    }
    for number in [
        -0.0,
        1.5,
        f64::INFINITY,
        f64::NEG_INFINITY,
        LIMIT + 1.0,
        -LIMIT - 1.0,
    ] {
        check(number, false);
    }
}

/// A second host view cannot borrow syntax proof for different UTF-16 bytes.
#[test]
fn raw_json_rejects_replayed_units() {
    let read = Arc::new(AtomicUsize::new(0));
    let host = Provider {
        replay_units: Some(Arc::clone(&read)),
        ..Provider::default()
    };
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 4, 16)).unwrap();
    let valid = heap.intern_str(&host, &mut budget, "true").unwrap();
    finish(heap.parse_raw_json(valid, || Ok(()))).unwrap();
    let raw = heap.strings().unwrap().raw_json(valid).unwrap();
    read.store(1, Relaxed);
    assert!(matches!(heap.strings(), Err(Fault::InvalidState)));
    read.store(0, Relaxed);
    // Matching locations still cannot certify contents rewritten in place.
    *host.swap.lock().unwrap() = Some((0, 1));
    heap.write_string(&host, &mut budget, None, 0, |_, _, _| Ok(0))
        .unwrap();
    assert_eq!(
        finish(raw.resolve::<Infallible>(heap.strings().unwrap(), || Ok(()))),
        Err(Fault::InvalidState)
    );
    *host.swap.lock().unwrap() = Some((0, 1));
    heap.write_string(&host, &mut budget, None, 0, |_, _, _| Ok(0))
        .unwrap();
    let mut fuel = 0;
    let recovered = finish(raw.resolve::<Infallible>(heap.strings().unwrap(), || {
        fuel += 1;
        Ok(())
    }))
    .unwrap();
    assert_eq!(fuel, recovered.units().len());
    assert_eq!(recovered.units(), b"true".map(u16::from));
}

/// Rolling back a batch cannot transfer raw syntax proof to a reused slot.
#[test]
fn raw_json_proof_is_slot_local() {
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 2, 8)).unwrap();
    let raw = {
        let mut batch = heap.batch();
        let id = batch.intern_str(&host, &mut budget, "true").unwrap();
        assert!(batch.strings().unwrap().raw_json(id).is_none());
        finish(batch.parse_raw_json(id, || Ok(()))).unwrap();
        let raw = batch.strings().unwrap().raw_json(id).unwrap();
        assert_eq!(
            finish(raw.resolve::<Infallible>(batch.strings().unwrap(), || Ok(())))
                .unwrap()
                .units(),
            b"true".map(u16::from)
        );
        raw
    };
    let id = heap.intern_str(&host, &mut budget, "1,2").unwrap();
    assert_eq!(id, raw.string());
    assert!(finish(heap.parse_raw_json(id, || Ok(()))).is_err());
    assert_eq!(
        finish(raw.resolve::<Infallible>(heap.strings().unwrap(), || Ok(()))),
        Err(Fault::InvalidState)
    );
    for spelling in ["0", "9", "-", "(", "１"] {
        let id = heap.intern_str(&host, &mut budget, spelling).unwrap();
        assert_eq!(
            heap.strings().unwrap().raw_json(id).is_some(),
            matches!(spelling, "0" | "9")
        );
    }
}

/// An observation of an internal handler cannot hide another guest object
/// or create a linked rejection without a matching suspension.
#[test]
fn detached_await_handler() {
    let host = Provider::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
    let source = heap
        .create_promise(&host, &mut budget, FreshPromise::Completed(Ok(())), None)
        .unwrap();
    let guest = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let handler = ObjectKind::Await {
        source,
        handler: jillclimb_heap::AwaitHandler::Reject { owner: guest },
        linked: true,
    };
    assert_eq!(
        heap.replace_kind(&host, &mut budget, guest, handler),
        Err(Fault::InvalidState)
    );
    assert_eq!(heap.kind(guest), Ok(ObjectKind::Ordinary));
    assert_eq!(
        heap.create_object(&host, &mut budget, handler, None),
        Err(Fault::InvalidState)
    );
    assert_eq!(heap.slot_count(), Ok(2));
}

/// A handler cannot hide an object that an earlier method still uses as its home.
#[test]
fn await_handlers_do_not_take_method_homes() {
    let host = Provider::default();
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    finish(heap.reserve(&host, &mut budget, 12, 10)).unwrap();
    let source = heap
        .create_promise(&host, &mut budget, FreshPromise::Pending, None)
        .unwrap();
    let mut batch = heap.batch();
    let home = batch
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let method = batch
        .create_object(
            &host,
            &mut budget,
            ObjectKind::Function {
                program: 0,
                function: 0,
                environment: 0,
                home: None,
            },
            None,
        )
        .unwrap();
    batch.set_home(method, FunctionHome::Method(home)).unwrap();
    let (owner, _) =
        jillclimb_heap::PromiseFunctions::with_prototype(&host, &mut budget, &mut batch, None)
            .unwrap()
            .await_pair(source, None)
            .unwrap();
    assert_ne!(owner, home);
    assert_eq!(batch.kind(home).unwrap(), ObjectKind::Ordinary);
    assert!(
        matches!(batch.kind(method).unwrap(),ObjectKind::Function{home:Some(id),..} if id==home)
    );
    assert!(matches!(batch.kind(owner), Err(Fault::InvalidState)));
}

/// Both handlers are fresh, ordered and exclusive to one source. A failed
/// admission must leave no jobs, hidden slots or charges to the job quota.
#[test]
fn await_reaction_admission() {
    use jillclimb_jobs::{OwnedJobs, Reactions};
    use jillclimb_value::RealmId;
    let host = Provider::default();
    let policy = Policy::permissive();
    let mut heap = Heap::new();
    let mut budget = Budget::new(&policy);
    let mut jobs = OwnedJobs::new();
    finish(heap.reserve(&host, &mut budget, 11, 10)).unwrap();
    finish(jobs.reserve(&host, &mut budget)).unwrap();
    let [source, other] = [(); 2].map(|()| {
        heap.create_promise(&host, &mut budget, FreshPromise::Completed(Ok(())), None)
            .unwrap()
    });
    let count = heap.slot_count().unwrap();
    for (target, swap) in [(other, false), (source, true), (source, false)] {
        let mut batch = heap.batch();
        let (_, pair) =
            jillclimb_heap::PromiseFunctions::with_prototype(&host, &mut budget, &mut batch, None)
                .unwrap()
                .await_pair(source, None)
                .unwrap();
        let Reactions::Await {
            fulfilled: owner,
            rejected: reject,
        } = pair
        else {
            panic!("expected await handlers")
        };
        let request = if swap {
            Reactions::Await {
                fulfilled: reject,
                rejected: owner,
            }
        } else {
            pair
        };
        let result = batch.commit_reaction(
            &host,
            &mut budget,
            &mut jobs,
            target,
            request,
            RealmId::PRIMARY,
        );
        if target != source || swap {
            assert_eq!(result, Err(Fault::InvalidState));
            assert_eq!(heap.slot_count().unwrap(), count);
            assert_eq!(jobs.ready(), 0);
            assert_eq!(budget.used(Resource::Jobs), 0);
        } else {
            result.unwrap();
            assert_eq!(
                heap.batch().commit_reaction(
                    &host,
                    &mut budget,
                    &mut jobs,
                    target,
                    pair,
                    RealmId::PRIMARY
                ),
                Err(Fault::InvalidState)
            );
            assert_eq!(jobs.ready(), 1);
            assert_eq!(budget.used(Resource::Jobs), 1);
        }
    }
}

/// A live raw JSON brand cannot escape without its frozen own spelling.
#[test]
fn raw_json_publication() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 5, 11)).unwrap();
        assert_eq!(
            heap.create_object(&host, &mut budget, ObjectKind::RawJson, None),
            Err(Fault::InvalidState)
        );
        let plain = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        assert_eq!(
            heap.replace_kind(&host, &mut budget, plain, ObjectKind::RawJson),
            Err(Fault::InvalidState)
        );
        let id = heap.intern_str(&host, &mut budget, "true").unwrap();
        let wrapper = finish(heap.parse_raw_json(id, || Ok(()))).unwrap();
        host.cancel_on_write.store(true, Relaxed);
        assert_eq!(
            finish(wrapper.publish(&host, &mut budget)),
            Err(Fault::Cancelled)
        );
        host.cancelled.store(false, Relaxed);
        assert_eq!(budget.check(&host), Err(Fault::Cancelled));
        let mut budget = Budget::new(&policy);
        let mut heap = finish(heap.duplicate(&host, &mut budget)).unwrap();
        let wrapper = finish(heap.parse_raw_json(id, || Ok(()))).unwrap();
        let object = finish(wrapper.publish(&host, &mut budget)).unwrap();
        let raw = heap.strings().unwrap().raw_json(id).unwrap();
        assert_eq!(
            heap.replace_kind(&host, &mut budget, object, ObjectKind::Ordinary),
            Err(Fault::InvalidState)
        );
        let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
        let (mut input, mut restored) =
            Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
        let copy = finish(Heap::stage_snapshot(
            &host,
            &mut restored,
            &mut input,
            |_| Ok(false),
        ))
        .unwrap();
        input.finish().unwrap();
        assert_eq!(copy.kind(object), Ok(ObjectKind::RawJson));
        assert_eq!(copy.kind(plain), Ok(ObjectKind::Ordinary));
        assert_eq!(
            finish(raw.resolve::<Infallible>(copy.strings().unwrap(), || Ok(())))
                .unwrap()
                .units(),
            b"true".map(u16::from)
        );
    }
}

/// A short host view cannot publish half a reaction or prevent retry.
#[test]
fn link_both_await_handlers_in_one_write() {
    use jillclimb_heap::{AwaitHandlers, JobLinks};

    let policy = Policy::permissive();
    let host = Provider::default();
    let mut heap = Heap::new();
    let mut budget = Budget::new(&policy);
    finish(heap.reserve(&host, &mut budget, 10, 10)).unwrap();
    let sent = Value::Number(-0.0);
    let source = heap
        .create_promise(&host, &mut budget, FreshPromise::Completed(Err(sent)), None)
        .unwrap();
    let (_, pair) =
        jillclimb_heap::PromiseFunctions::with_prototype(&host, &mut budget, &mut heap, None)
            .unwrap()
            .await_pair(source, None)
            .unwrap();
    let jillclimb_jobs::Reactions::Await {
        fulfilled: owner,
        rejected: reject,
    } = pair
    else {
        panic!("expected await handlers")
    };
    // Only decoding produces inactive handlers.
    let (mut packet, checkpoint) = Packet::capture(&host, &budget, &heap);
    // Cancellation latches on the live meter. The saved pair has its own.
    let pair = AwaitHandlers::resume(&host, &mut budget, &mut heap, reject, sent).unwrap();
    host.cancelled.store(true, Relaxed);
    assert_eq!(pair.complete(&mut budget, None), Err(Fault::Cancelled));
    host.cancelled.store(false, Relaxed);
    assert_eq!(AwaitHandlers::active(&heap, owner).unwrap().reject, reject);
    let (mut input, mut budget) =
        Decoder::new(&host, &mut packet, &checkpoint, &policy, 1).unwrap();
    let mut heap = finish(Heap::stage_snapshot(
        &host,
        &mut budget,
        &mut input,
        |kind| {
            Ok(matches!(
                kind,
                ObjectKind::Promise(_) | ObjectKind::Await { .. }
            ))
        },
    ))
    .unwrap();
    input.finish().unwrap();
    let mut links = JobLinks::new(&mut heap);
    host.short_write.store(1, Relaxed);
    let result = AwaitHandlers::link(&mut links, source, owner, reject);
    assert!(matches!(result, Err(Fault::Capacity)));
    for id in [owner, reject] {
        assert!(matches!(
            links.object_at(id.index()),
            Ok(Some(ObjectKind::Await { linked: false, .. }))
        ));
    }
    host.short_write.store(2, Relaxed);
    AwaitHandlers::link(&mut links, source, owner, reject).unwrap();
    assert_eq!(AwaitHandlers::active(&links, reject).unwrap().owner, owner);
    assert!(matches!(
        AwaitHandlers::link(&mut links, source, owner, reject),
        Err(Fault::InvalidState)
    ));
    // Retirement must also secure the second write before publishing the first.
    host.short_write.store(0, Relaxed);
    assert_eq!(
        heap.replace_kind(&host, &mut budget, owner, ObjectKind::Ordinary),
        Err(Fault::InvalidState)
    );
    assert!(matches!(
        AwaitHandlers::resume(&host, &mut budget, &mut heap, reject, Value::Number(0.0)),
        Err(Fault::InvalidState)
    ));
    host.short_write.store(1, Relaxed);
    assert!(matches!(
        AwaitHandlers::resume(&host, &mut budget, &mut heap, reject, sent),
        Err(Fault::Capacity)
    ));
    let pair = AwaitHandlers::resume(&host, &mut budget, &mut heap, reject, sent).unwrap();
    let mut foreign = Budget::new(&policy);
    assert_eq!(pair.complete(&mut foreign, None), Err(Fault::InvalidState));
    assert_eq!(AwaitHandlers::active(&heap, reject).unwrap().owner, owner);
    host.short_write.store(2, Relaxed);
    let pair = AwaitHandlers::resume(&host, &mut budget, &mut heap, reject, sent).unwrap();
    assert_eq!(pair.owner(), owner);
    assert_eq!(pair.complete(&mut budget, None), Ok(true));
    assert_eq!(host.short_write.swap(0, Relaxed), 1);
    assert_eq!(heap.kind(owner).unwrap(), ObjectKind::Ordinary);
    assert_eq!(heap.kind(reject).unwrap(), ObjectKind::Ordinary);
}

/// A foreign reply cannot rebrand a coincident object. Only one of the
/// issued load and the rejection can consume the shell, even after retry.
#[test]
fn import_shell_ownership() {
    use jillclimb_jobs::{OwnedJobs, Promise};
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let mut peer = Heap::new();
        finish(heap.reserve(&host, &mut budget, 3, 1)).unwrap();
        finish(peer.reserve(&host, &mut budget, 1, 0)).unwrap();
        let unrelated = peer
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let shell = heap
            .create_import_shell(&host, &mut budget, None, Some(0))
            .unwrap();
        let name =
            jillclimb_value::ModuleName::source(heap.intern(&host, &mut budget, &[65]).unwrap());
        let mut jobs = OwnedJobs::new();
        finish(jobs.reserve(&host, &mut budget)).unwrap();
        assert_eq!(
            peer.reject_import(&host, &mut budget, shell, Value::Null),
            Err(Fault::InvalidState)
        );
        assert_eq!(peer.kind(unrelated), Ok(ObjectKind::Ordinary));
        assert!(matches!(
            shell.prepare(&peer, name),
            Err(Fault::InvalidState)
        ));
        // A different payer cannot publish even a rejection on the issuing heap.
        let mut other = Budget::new(&policy);
        assert_eq!(
            heap.reject_import(&host, &mut other, shell, Value::Null),
            Err(Fault::InvalidState)
        );
        assert_eq!(shell.check(&heap), Ok(()));
        let prepared = shell.prepare(&heap, name).unwrap();
        assert_eq!(
            heap.replace_kind(&host, &mut budget, unrelated, ObjectKind::Error),
            Err(Fault::InvalidState)
        );
        host.short_write.store(1, Relaxed);
        assert_eq!(
            heap.reject_import(&host, &mut budget, shell, Value::Null),
            Err(Fault::Capacity)
        );
        assert_eq!(shell.check(&heap), Ok(()));
        let id = heap
            .reject_import(&host, &mut budget, shell, Value::Null)
            .unwrap();
        assert_eq!(id, unrelated);
        assert_eq!(
            heap.enqueue_import(&host, &mut budget, &mut jobs, prepared),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            heap.reject_import(&host, &mut budget, shell, Value::Undefined),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            heap.kind(id),
            Ok(ObjectKind::Promise(Promise::completed(
                id,
                Err(Value::Null)
            )))
        );
        assert!(jobs.peek().unwrap().is_none());
        assert_eq!(budget.used(Resource::Jobs), 0);
    }
}

/// Numeric twins can both be unpublished and have the same payer.
#[test]
fn disposal_requires_the_issuing_heap_and_both_writable_places() {
    use jillclimb_jobs::OwnedJobs;
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut allocate = || {
            let mut heap = Heap::new();
            finish(heap.reserve(&host, &mut budget, 4, 0)).unwrap();
            let proto = heap
                .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
                .unwrap();
            let key = heap.create_disposal(&host, &mut budget, proto).unwrap();
            (heap, key, proto)
        };
        let (mut heap, own, proto) = allocate();
        let (mut peer, foreign, _) = allocate();
        assert_eq!(own.promise(), foreign.promise());
        let source = heap
            .create_promise(&host, &mut budget, FreshPromise::Completed(Ok(())), None)
            .unwrap();
        let second = heap.create_disposal(&host, &mut budget, proto).unwrap();
        let other = second.promise();
        let mut jobs = OwnedJobs::new();
        finish(jobs.reserve(&host, &mut budget)).unwrap();
        let initial = heap.kind(source).unwrap();
        assert_eq!(
            heap.finish_disposal(&host, &mut budget, foreign, Ok(())),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            heap.queue_disposal(&host, &mut budget, &mut jobs, source, foreign),
            Err(Fault::InvalidState)
        );
        // Attaching here would mark the unpublished source handled.
        // Neither key could then settle and the job would remain dormant.
        assert_eq!(
            heap.queue_disposal(&host, &mut budget, &mut jobs, other, own),
            Err(Fault::InvalidState)
        );
        heap.check_disposal(&budget, second).unwrap();
        for id in [source, own.promise()] {
            let pair = Some((id.index() as usize, other.index() as usize));
            *host.swap.lock().unwrap() = pair;
            assert_eq!(
                heap.queue_disposal(&host, &mut budget, &mut jobs, source, own),
                Err(Fault::InvalidState)
            );
            assert!(host.swap.lock().unwrap().is_none());
            // Return the rows on the next write loan.
            *host.swap.lock().unwrap() = pair;
            heap.claim_parked_token(other).unwrap();
            assert_eq!(heap.kind(source), Ok(initial));
            heap.check_disposal(&budget, own).unwrap();
            assert!(jobs.peek().unwrap().is_none());
            assert_eq!(budget.used(Resource::Jobs), 0);
        }
        heap.queue_disposal(&host, &mut budget, &mut jobs, source, own)
            .unwrap();
        assert!(jobs.peek().unwrap().is_some());
        assert_eq!(budget.used(Resource::Jobs), 1);
        assert_eq!(
            heap.finish_disposal(&host, &mut budget, own, Ok(())),
            Err(Fault::InvalidState)
        );
        heap.finish_disposal(&host, &mut budget, second, Ok(()))
            .unwrap();
        peer.finish_disposal(&host, &mut budget, foreign, Ok(()))
            .unwrap();
    }
}

/// A short heap view cannot charge a delivery, queue a reaction or mark
/// its evaluation handled. Retry must enqueue and charge exactly once.
#[test]
fn import_delivery_checks_writes_before_enqueue() {
    use jillclimb_jobs::{Import, Job, OwnedJobs, Promise};
    use jillclimb_module_jobs::{ModuleResult, deliver};
    for policy in [Policy::default(), Policy::permissive()] {
        for evaluates in [true, false] {
            let host = Provider::default();
            let mut budget = Budget::new(&policy);
            let mut heap = finish(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
            let namespace = finish(heap.create_namespace(&host, &mut budget, 0)).unwrap();
            let owner_id = ObjectId::new(heap.slot_count().unwrap());
            let evaluation_id = ObjectId::new(owner_id.index() + 1);
            let evaluation = evaluates.then_some(evaluation_id);
            let mut jobs = OwnedJobs::new();
            finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
            finish(jobs.reserve(&host, &mut budget)).unwrap();
            let request = Import {
                promise: owner_id,
                referrer: 0,
                name: jillclimb_value::ModuleName::source(StringId::new(0)),
            };
            let shell = heap
                .create_import_shell(&host, &mut budget, None, Some(request.referrer))
                .unwrap();
            let prepared = shell.prepare(&heap, request.name).unwrap();
            assert_eq!(
                heap.enqueue_import(&host, &mut budget, &mut jobs, prepared)
                    .unwrap(),
                owner_id
            );
            let selection = jobs.select().unwrap().unwrap();
            assert_eq!(selection.job(), Job::Import(request));
            heap.dispatch_job(&host, &mut budget, &mut jobs, selection.dispatch().unwrap())
                .unwrap();
            let pending = heap.kind(owner_id).unwrap();
            let finished = ObjectKind::Promise(Promise::completed(evaluation_id, Err(Value::Null)));
            heap.create_object(&host, &mut budget, finished, None)
                .unwrap();
            let result = Ok(ModuleResult {
                namespace,
                evaluation,
            });
            // A wrong queue must not spend the correct payer's storage or fuel.
            let memory = budget.used(Resource::MemoryBytes);
            let fuel = budget.used(Resource::Fuel);
            let mut other = OwnedJobs::new();
            assert!(matches!(
                finish(deliver(
                    &host,
                    &mut budget,
                    &mut heap,
                    &mut other,
                    owner_id,
                    result,
                )),
                Err(Fault::InvalidState)
            ));
            assert_eq!(budget.used(Resource::MemoryBytes), memory);
            assert_eq!(budget.used(Resource::Fuel), fuel);

            // A foreign payer with no job quota must remain usable.
            let mut limited = policy.clone();
            limited.set(Resource::Jobs, Limit::Finite(0));
            let mut peer = Budget::new(&limited);
            assert!(matches!(
                finish(deliver(
                    &host, &mut peer, &mut heap, &mut jobs, owner_id, result,
                )),
                Err(Fault::InvalidState)
            ));
            peer.check(&host).unwrap();
            if evaluation.is_some() {
                let stale = Promise::completed(owner_id, Err(Value::Null));
                assert!(matches!(
                    heap.replace_kind(
                        &host,
                        &mut budget,
                        evaluation_id,
                        ObjectKind::Promise(stale)
                    ),
                    Err(Fault::InvalidState)
                ));
                assert_eq!(heap.kind(evaluation_id).unwrap(), finished);
                assert_eq!(jobs.ready(), 0);
            }
            host.short_write.store(1, Relaxed);
            assert!(matches!(
                finish(deliver(
                    &host,
                    &mut budget,
                    &mut heap,
                    &mut jobs,
                    owner_id,
                    result
                )),
                Err(Fault::Capacity)
            ));
            assert_eq!(heap.kind(owner_id).unwrap(), pending);
            assert_eq!(heap.kind(evaluation_id).unwrap(), finished);
            assert_eq!(budget.used(Resource::Jobs), 0);
            assert_eq!(jobs.ready(), 0);
            host.short_write.store(2, Relaxed);
            finish(deliver(
                &host,
                &mut budget,
                &mut heap,
                &mut jobs,
                owner_id,
                result,
            ))
            .unwrap();
            assert_eq!(host.short_write.swap(0, Relaxed), 1);
            assert_ne!(heap.kind(owner_id).unwrap(), pending);
            assert_eq!(budget.used(Resource::Jobs), 1);
            assert_eq!(jobs.ready(), 1);
            assert!(matches!(
                (jobs.peek().unwrap(), evaluation),
                (Some(Job::Imported { .. }), None) | (Some(Job::ImportReaction { .. }), Some(_))
            ));
            let selected = jobs.select().unwrap().unwrap().prepare_issue().unwrap();
            heap.batch()
                .commit_issue(&host, &mut budget, &mut jobs, selected)
                .unwrap();
            assert_eq!(budget.used(Resource::Jobs), 0);
        }
    }
}

/// Dropping either half of a failed revocable allocation leaves no live
/// object and no stale revoker. Retained observations cannot undo revocation.
#[test]
fn proxy_observation_is_irreversible() {
    let policy = Policy::default();
    let host = Provider::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
    let target = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let slots = ProxySlots {
        target,
        handler: target,
    };
    let bytes = budget.used(Resource::MemoryBytes);
    let fuel = budget.used(Resource::Fuel);
    assert_eq!(
        heap.create_revocable_proxy(
            &host,
            &mut budget,
            ProxyKind::Object,
            slots,
            Some(ObjectId::new(u32::MAX))
        ),
        Err(Fault::InvalidState)
    );
    assert_eq!(budget.used(Resource::Fuel), fuel + 2);
    assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    let (proxy, revoke) = heap
        .create_revocable_proxy(&host, &mut budget, ProxyKind::Object, slots, None)
        .unwrap();
    assert_eq!(proxy.index(), target.index() + 1);
    assert_eq!(revoke.index(), proxy.index() + 1);
    let live = heap.kind(proxy).unwrap();
    heap.revoke_proxy(&host, &mut budget, revoke).unwrap();
    assert_eq!(
        heap.replace_kind(&host, &mut budget, proxy, live),
        Err(Fault::InvalidState)
    );
    heap.revoke_proxy(&host, &mut budget, revoke).unwrap();
    let cleared = heap.kind(proxy).unwrap();
    assert_ne!(cleared, live);
    for copied in [cleared, heap.kind(revoke).unwrap()] {
        assert_eq!(
            heap.create_object(&host, &mut budget, copied, None),
            Err(Fault::InvalidState)
        );
    }
    let (mut records, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut records, &checkpoint, &policy, 1).unwrap();
    let mut restored = finish(Heap::stage_snapshot(
        &host,
        &mut resumed,
        &mut input,
        |kind| Ok(kind == cleared),
    ))
    .unwrap();
    input.reconcile(&resumed).unwrap();
    input.finish().unwrap();
    assert_eq!(
        restored.replace_kind(&host, &mut resumed, proxy, live),
        Err(Fault::InvalidState)
    );
    assert_eq!(restored.kind(proxy).unwrap(), cleared);
}

/// A writable host function with an identical service must not inherit
/// a revocation. A foreign payer cannot revoke or spend fuel.
#[test]
fn rebinding_checks_the_writable_service() {
    let host = Provider::default();
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    finish(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
    let brand = ObjectKind::host_function(HostCallable::HtmlDda);
    let a = heap.create_object(&host, &mut budget, brand, None).unwrap();
    let b = heap.create_object(&host, &mut budget, brand, None).unwrap();
    let grant = Some(ExtensionId::new(u32::MAX));
    heap.bind_service(&host, &mut budget, a, grant).unwrap();

    heap.bind_service(&host, &mut budget, b, grant).unwrap();
    let mut other = Budget::new(&Policy::default());
    assert!(matches!(
        finish(heap.duplicate(&host, &mut other)),
        Err(Fault::InvalidState)
    ));
    let swap = Some((a.index() as usize, b.index() as usize));
    *host.swap.lock().unwrap() = swap;
    assert_eq!(
        heap.bind_service(&host, &mut budget, b, None),
        Err(Fault::InvalidState)
    );
    assert_eq!(heap.service(b), Err(Fault::InvalidState));
    *host.swap.lock().unwrap() = swap;
    assert_eq!(
        heap.replace_kind(&host, &mut budget, a, ObjectKind::Ordinary),
        Err(Fault::InvalidState)
    );
    assert_eq!(heap.service(a), Ok(grant));
    assert_eq!(heap.service(b), Ok(grant));

    assert_eq!(
        heap.bind_service(&host, &mut other, a, None),
        Err(Fault::InvalidState)
    );
    assert_eq!(other.used(Resource::Fuel), 0);
    assert_eq!(heap.service(a), Ok(grant));
    let fuel = budget.used(Resource::Fuel);
    heap.bind_service(&host, &mut budget, a, None).unwrap();
    assert_eq!(budget.used(Resource::Fuel), fuel + 1);
    assert_eq!(heap.kind(a), Ok(brand));
    assert_eq!(heap.service(a), Ok(None));
    // Cancellation while borrowing the writable slot keeps the grant live.
    host.cancel_on_write.store(true, Relaxed);
    assert_eq!(
        heap.bind_service(&host, &mut budget, b, None),
        Err(Fault::Cancelled)
    );
    assert_eq!(heap.service(b), Ok(grant));
}

/// An interrupted claim leaves the grant available. Neither revocation
/// nor a matching same-slot service permits the original claim to be replayed.
#[test]
fn service_claim_uses_the_live_slot_once() {
    let host = Provider::default();
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
    let brand = ObjectKind::host_function(HostCallable::Function);
    let a = heap.create_object(&host, &mut budget, brand, None).unwrap();
    let b = heap.create_object(&host, &mut budget, brand, None).unwrap();
    let grant = ExtensionId::new(0);
    let swap = Some((a.index() as usize, b.index() as usize));
    *host.swap.lock().unwrap() = swap;
    assert_eq!(
        heap.claim_service(&host, &mut budget, b, grant, || Ok(())),
        Err(Fault::InvalidState)
    );
    *host.swap.lock().unwrap() = swap;
    assert_eq!(
        heap.replace_kind(&host, &mut budget, a, ObjectKind::Ordinary),
        Err(Fault::InvalidState)
    );
    let mut attempt = Budget::new(&Policy::default());
    assert_eq!(
        heap.claim_service(&host, &mut attempt, a, grant, || Ok(())),
        Err(Fault::InvalidState)
    );
    assert_eq!(attempt.used(Resource::Fuel), 0);
    assert_eq!(
        heap.claim_service(&host, &mut budget, a, grant, || Err::<(), _>(
            Fault::InvalidState
        )),
        Err(Fault::InvalidState)
    );
    for id in [a, b] {
        assert_eq!(heap.service(id), Ok(None));
        heap.claim_service(&host, &mut budget, id, grant, || Ok(()))
            .unwrap();
        for next in [Some(grant), None, Some(ExtensionId::new(u32::MAX)), None] {
            heap.bind_service(&host, &mut budget, id, next).unwrap();
            let before = budget.used(Resource::Fuel);
            assert_eq!(
                heap.claim_service(&host, &mut budget, id, grant, || Ok(())),
                Err(Fault::InvalidState)
            );
            assert_eq!(budget.used(Resource::Fuel), before);
            assert_eq!(heap.service(id), Ok(next));
        }
    }
    // A terminal stop must leave the final unclaimed function unmodified.
    let c = heap.create_object(&host, &mut budget, brand, None).unwrap();
    host.cancel_on_write.store(true, Relaxed);
    assert_eq!(
        heap.claim_service(&host, &mut budget, c, grant, || Ok(())),
        Err(Fault::Cancelled)
    );
    assert_eq!(heap.service(c), Ok(None));
}

/// Equal cell ids, bindings and initialization bits still name independent stores.
#[test]
fn forked_exports_keep_their_own_cells_and_links() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let count = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 12;
        finish(heap.reserve(&host, &mut budget, count, 32)).unwrap();
        heap.initialize_roots(&host, &mut budget).unwrap();
        heap.create_well_known(&host, &mut budget, WellKnownSymbol::ToStringTag)
            .unwrap();
        let marker = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let ns = finish(heap.create_namespace(&host, &mut budget, 7)).unwrap();
        let name = heap.intern_index(&host, &mut budget, 2).unwrap();
        let mut batch = heap.batch();
        let id = batch.create_export(&host, &mut budget, 1, None).unwrap();
        batch.commit();
        let target = jillclimb_heap::NamespaceTarget::Cell(id);
        let link = heap.slot_count().unwrap();
        let mut payer = Budget::new(&policy);
        let fuel = payer.used(Resource::Fuel);
        assert_eq!(
            heap.prepend_export(&host, &mut payer, ns, name, target),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            heap.edit_export(id, 1)
                .unwrap()
                .set(&host, &mut payer, Value::Null),
            Err(Fault::InvalidState)
        );
        assert_eq!(payer.used(Resource::Fuel), fuel);
        heap.prepend_export(&host, &mut budget, ns, name, target)
            .unwrap();
        let mut copy = finish(heap.duplicate(&host, &mut payer)).unwrap();
        let touch = |heap: &mut Heap<Provider>, budget: &mut Budget| {
            heap.replace_kind(&host, budget, marker, ObjectKind::Ordinary)
                .unwrap();
        };
        for slot in [id.index(), link] {
            *host.exchange.lock().unwrap() = Some((slot as usize, HeapSlot::default()));
            touch(&mut heap, &mut budget);
            if slot == id.index() {
                let edit = copy.edit_export(id, 1).unwrap();
                assert_eq!(
                    edit.set(&host, &mut payer, Value::Null),
                    Err(Fault::InvalidState)
                );
            } else {
                touch(&mut copy, &mut payer);
            }
            assert!(matches!(
                copy.read_own(&host, &mut payer, ns, PropertyKey::String(name)),
                Err(Fault::InvalidState)
            ));
            touch(&mut copy, &mut payer);
            touch(&mut heap, &mut budget);
            *host.exchange.lock().unwrap() = None;
        }
        for (heap, budget) in [(&mut heap, &mut budget), (&mut copy, &mut payer)] {
            assert!(matches!(
                heap.read_own(&host, budget, ns, PropertyKey::String(name)),
                Ok(jillclimb_heap::PropertyRead::Uninitialized)
            ));
            heap.edit_export(id, 1)
                .unwrap()
                .set(&host, budget, Value::Null)
                .unwrap();
            assert_eq!(heap.owned_export(id, 1), Ok(Some(Value::Null)));
        }
    }
}

/// A host substituting a different export on write cannot redirect initialization.
#[test]
fn reject_substituted_export() {
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
    let ordinary = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let mut batch = heap.batch();
    let first = batch.create_export(&host, &mut budget, 1, None).unwrap();
    let second = batch
        .create_export(&host, &mut budget, 2, Some(Value::Null))
        .unwrap();
    batch.commit();
    let swap = Some((first.index() as usize, second.index() as usize));
    *host.swap.lock().unwrap() = swap;
    assert_eq!(heap.export_owner(first), Ok(1));
    assert_eq!(heap.export(first), Ok(None));
    assert_eq!(
        heap.edit_export(first, 1)
            .unwrap()
            .set(&host, &mut budget, Value::Undefined),
        Err(Fault::InvalidState)
    );
    assert_eq!(heap.export_owner(first), Err(Fault::InvalidState));
    assert_eq!(heap.export(second), Err(Fault::InvalidState));
    *host.swap.lock().unwrap() = swap;
    // Request a writable view to let the provider undo its substitution.
    heap.replace_kind(&host, &mut budget, ordinary, ObjectKind::Ordinary)
        .unwrap();
    heap.edit_export(first, 1)
        .unwrap()
        .set(&host, &mut budget, Value::Undefined)
        .unwrap();
    assert_eq!(heap.export(first), Ok(Some(Value::Undefined)));
    assert_eq!(heap.export(second), Ok(Some(Value::Null)));
}

/// A stale row at a reused slot cannot change the owner or turn an
/// initialization into an assignment while the host lends a writable view.
#[test]
fn reject_stale_export() {
    for (stale_owner, stale_value) in [(1, None), (2, Some(Value::Null))] {
        let host = Provider::default();
        let mut budget = Budget::new(&Policy::default());
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
        heap.create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let mut batch = heap.batch();
        let id = batch
            .create_export(&host, &mut budget, stale_owner, stale_value)
            .unwrap();
        let swap = Some((id.index() as usize, 2));
        *host.swap.lock().unwrap() = swap;
        assert_eq!(
            batch
                .edit_export(id, stale_owner)
                .unwrap()
                .set(&host, &mut budget, Value::Undefined),
            Err(Fault::InvalidState)
        );
        drop(batch);
        let mut batch = heap.batch();
        assert_eq!(batch.create_export(&host, &mut budget, 2, None), Ok(id));
        batch.commit();
        assert_eq!(heap.owned_export(id, 1), Err(Fault::InvalidState));
        *host.swap.lock().unwrap() = swap;
        assert_eq!(
            heap.edit_export(id, 2)
                .unwrap()
                .set(&host, &mut budget, Value::Undefined),
            Err(Fault::InvalidState)
        );
        assert_eq!(heap.owned_export(id, stale_owner), Ok(stale_value));
        *host.swap.lock().unwrap() = swap;
        assert_eq!(
            heap.edit_export(id, stale_owner)
                .unwrap()
                .set(&host, &mut budget, Value::Undefined),
            Err(Fault::InvalidState)
        );
        let fuel = budget.used(Resource::Fuel);
        heap.edit_export(id, 2)
            .unwrap()
            .set(&host, &mut budget, Value::Undefined)
            .unwrap();
        assert_eq!(budget.used(Resource::Fuel), fuel + 1);
        assert_eq!(heap.owned_export(id, 2), Ok(Some(Value::Undefined)));
    }
}

/// A host remapping its next writable view cannot redirect a successful
/// grammar check from a valid spelling to an invalid one.
#[test]
fn pattern_cache_follows_its_spelling() {
    let host = Provider::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 8, 8)).unwrap();
    let valid = heap.intern_str(&host, &mut budget, "ab").unwrap();
    let invalid = heap.intern_str(&host, &mut budget, "((").unwrap();
    let flags = heap.intern_str(&host, &mut budget, "u").unwrap();
    let swap = Some((valid.index() as usize, invalid.index() as usize));

    let mut scratch = [Default::default(); 7];
    let request = heap
        .restored_pattern::<Infallible>(valid, flags)
        .unwrap()
        .unwrap();
    *host.swap.lock().unwrap() = swap;
    let checked = request
        .parse(&mut scratch, || Ok::<_, Infallible>(()))
        .unwrap();
    checked.publish();
    assert!(matches!(
        heap.restored_pattern::<Infallible>(valid, flags),
        Err(SnapshotError::Fault(Fault::InvalidState))
    ));
    assert_eq!(heap.string(valid), Err(Fault::InvalidState));
    assert_eq!(heap.string(invalid), Err(Fault::InvalidState));
    *host.swap.lock().unwrap() = swap;
    assert!(
        heap.restored_pattern::<Infallible>(valid, flags)
            .unwrap()
            .is_none()
    );
    assert!(
        heap.restored_pattern::<Infallible>(invalid, flags)
            .unwrap()
            .is_some()
    );
}

/// Editing a live cursor cannot move it into the middle of a grapheme.
#[test]
fn segment_cursor_edit() {
    let policy = Policy::permissive();
    let host = Provider::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 6, 14)).unwrap();
    let locale = heap.intern_str(&host, &mut budget, "en").unwrap();
    let granularity = heap.intern_str(&host, &mut budget, "grapheme").unwrap();
    let input = heap.intern_str(&host, &mut budget, "a\u{301}x").unwrap();
    let segmenter = heap
        .create_object(
            &host,
            &mut budget,
            ObjectKind::Segmenter {
                locale,
                granularity,
            },
            None,
        )
        .unwrap();
    let segments = heap
        .create_object(
            &host,
            &mut budget,
            ObjectKind::Segments { segmenter, input },
            None,
        )
        .unwrap();
    let kind = |index| ObjectKind::SegmentIterator { segments, index };
    let cursor = heap
        .create_segment_iterator(&host, &mut budget, segments, None)
        .unwrap();
    let result = heap.replace_kind(&host, &mut budget, cursor, kind(1));
    let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut reader, mut restored) =
        Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
    let mut copy = finish(Heap::read_snapshot(&host, &mut restored, &mut reader)).unwrap();
    reader.finish().unwrap();
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert_eq!(copy.kind(cursor).unwrap(), kind(0));
    // A valid cursor in the restored heap can have the same local
    // index, but the suspended result belongs to the source heap.
    let foreign = heap
        .segment_step(&host, &mut budget, cursor)
        .unwrap()
        .unwrap();
    let step = copy
        .segment_step(&host, &mut restored, cursor)
        .unwrap()
        .unwrap();
    // Cancellation on acquiring the physical write view must not publish
    // a cursor, and a previously prepared transition can still succeed.
    let cancelled = heap
        .segment_step(&host, &mut budget, cursor)
        .unwrap()
        .unwrap();
    host.cancel_on_write.store(true, Relaxed);
    assert!(matches!(
        heap.batch().commit_segment(&host, &mut budget, cancelled),
        Err(Fault::Cancelled)
    ));
    host.cancelled.store(false, Relaxed);
    assert_eq!(heap.kind(cursor).unwrap(), kind(0));
    let peer = copy
        .segment_step(&host, &mut restored, cursor)
        .unwrap()
        .unwrap();
    let mut unrelated = Budget::new(&policy);
    assert!(matches!(
        copy.batch().commit_segment(&host, &mut unrelated, peer),
        Err(Fault::InvalidState)
    ));
    assert_eq!(unrelated.used(Resource::Fuel), 0);
    assert_eq!(copy.kind(cursor).unwrap(), kind(0));
    let stale = copy
        .segment_step(&host, &mut restored, cursor)
        .unwrap()
        .unwrap();
    assert!(matches!(
        copy.batch().commit_segment(&host, &mut restored, foreign),
        Err(Fault::InvalidState)
    ));
    assert_eq!(copy.kind(cursor).unwrap(), kind(0));
    copy.batch()
        .commit_segment(&host, &mut restored, step)
        .unwrap();
    assert!(matches!(
        copy.batch().commit_segment(&host, &mut restored, stale),
        Err(Fault::InvalidState)
    ));
    assert_eq!(copy.kind(cursor).unwrap(), kind(2));
}

/// A matching writable extent cannot transfer raw syntax to a different spelling.
#[test]
fn raw_json_proof_checks_the_writable_spelling() {
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 4, 16)).unwrap();
    let valid = heap.intern_str(&host, &mut budget, "true").unwrap();
    let invalid = heap.intern_str(&host, &mut budget, "1,23").unwrap();
    let pair = (valid.index() as usize, invalid.index() as usize);
    *host.swap.lock().unwrap() = Some(pair);
    assert!(finish(heap.parse_raw_json(valid, || Ok(()))).is_err());
    assert!(heap.strings().unwrap().raw_json(valid).is_none());
    *host.swap.lock().unwrap() = Some(pair);
    assert!(finish(heap.parse_raw_json(valid, || Ok(()))).is_err());
    heap.create_symbol(&host, &mut budget, None).unwrap();
    finish(heap.parse_raw_json(valid, || Ok(()))).unwrap();
    let raw = heap.strings().unwrap().raw_json(valid).unwrap();
    assert_eq!(
        finish(raw.resolve::<Infallible>(heap.strings().unwrap(), || Ok(())))
            .unwrap()
            .units(),
        b"true".map(u16::from)
    );
    // Neither the spelling nor its syntax proof may move to the other ID.
    *host.swap.lock().unwrap() = Some(pair);
    heap.create_symbol(&host, &mut budget, None).unwrap();
    assert!(heap.strings().unwrap().get(invalid).is_none());
    assert!(heap.strings().unwrap().raw_json(invalid).is_none());
}
/// A published proxy retains its target's callability even across restore.
/// Unpublished callbacks later in heap order may still acquire callable slots.
#[test]
fn proxy_target_cannot_gain_call() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 5, 0)).unwrap();
        let ordinary = ObjectKind::Ordinary;
        let call = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call));
        let target = heap
            .create_object(&host, &mut budget, ordinary, None)
            .unwrap();
        let fresh = heap
            .create_object(&host, &mut budget, ordinary, None)
            .unwrap();
        let slots = ProxySlots {
            target,
            handler: target,
        };
        // A proxy with a hidden ordinary parent cannot round-trip.
        let live = ObjectKind::Proxy {
            kind: ProxyKind::Object,
            slots: Some(slots),
        };
        assert_eq!(
            heap.create_object(&host, &mut budget, live, Some(fresh)),
            Err(Fault::InvalidState)
        );
        {
            let mut batch = heap.batch();
            batch
                .create_revocable_proxy(&host, &mut budget, ProxyKind::Object, slots, None)
                .unwrap();
        }
        // Abandonment restores the previous publication boundary.
        heap.replace_kind(&host, &mut budget, fresh, call).unwrap();
        heap.create_revocable_proxy(&host, &mut budget, ProxyKind::Object, slots, None)
            .unwrap();
        assert_eq!(
            heap.replace_kind(&host, &mut budget, target, call),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            heap.batch().commit_kind(&host, &mut budget, target, call),
            Err(Fault::InvalidState)
        );
        let wrong = ObjectKind::Proxy {
            kind: ProxyKind::Function,
            slots: Some(slots),
        };
        assert_eq!(
            heap.create_object(&host, &mut budget, wrong, None),
            Err(Fault::InvalidState)
        );
        let later = heap
            .create_object(&host, &mut budget, ordinary, None)
            .unwrap();
        let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
        let (mut input, mut resumed) =
            Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
        let mut restored = finish(Heap::stage_snapshot(
            &host,
            &mut resumed,
            &mut input,
            |_| Ok(true),
        ))
        .unwrap();
        input.finish().unwrap();
        for (heap, budget) in [(&mut heap, &mut budget), (&mut restored, &mut resumed)] {
            assert_eq!(
                heap.replace_kind(&host, budget, target, call),
                Err(Fault::InvalidState)
            );
            heap.replace_kind(&host, budget, later, call).unwrap();
        }
    }
}

/// Changing [[Construct]] alone would also invalidate a saved proxy.
#[test]
fn proxy_constructor_is_stable() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
    let constructor = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Constructor));
    let target = heap
        .create_object(&host, &mut budget, constructor, None)
        .unwrap();
    let slots = ProxySlots {
        target,
        handler: target,
    };
    heap.create_revocable_proxy(&host, &mut budget, ProxyKind::Constructor, slots, None)
        .unwrap();
    let callable = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call));
    assert_eq!(
        heap.replace_kind(&host, &mut budget, target, callable),
        Err(Fault::InvalidState)
    );
    assert_eq!(heap.kind(target).unwrap(), constructor);
    assert_eq!(
        heap.create_object(
            &host,
            &mut budget,
            ObjectKind::Proxy {
                kind: ProxyKind::Function,
                slots: Some(slots)
            },
            None
        ),
        Err(Fault::InvalidState)
    );
}

/// A proxy captures the actual builtin, even when both methods are callable.
#[test]
fn proxy_method_is_stable() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
    let call = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call));
    let apply = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Apply));
    let target = heap.create_object(&host, &mut budget, call, None).unwrap();
    let slots = ProxySlots {
        target,
        handler: target,
    };
    heap.create_revocable_proxy(&host, &mut budget, ProxyKind::Function, slots, None)
        .unwrap();
    assert_eq!(
        heap.batch().commit_kind(&host, &mut budget, target, apply),
        Err(Fault::InvalidState)
    );
    assert_eq!(heap.kind(target).unwrap(), call);
}

/// Generic edits cannot split a surrogate pair or rewind it. Neither a
/// restored heap with identical slots nor an advanced cursor accepts an old step.
#[test]
fn string_cursor_edit() {
    let policy = Policy::permissive();
    let host = Provider::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 2, 2)).unwrap();
    let string = heap.intern(&host, &mut budget, &[0xd800, 0xdc00]).unwrap();
    let kind = |index| ObjectKind::StringIterator { string, index };
    let cursor = heap
        .create_string_iterator(&host, &mut budget, string, None)
        .unwrap();
    assert_eq!(
        heap.replace_kind(&host, &mut budget, cursor, kind(1)),
        Err(Fault::InvalidState)
    );
    let foreign = heap.string_step(cursor).unwrap().unwrap();
    let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut reader, mut restored) =
        Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
    let mut copy = finish(Heap::read_snapshot(&host, &mut restored, &mut reader)).unwrap();
    reader.finish().unwrap();
    let step = copy.string_step(cursor).unwrap().unwrap();
    assert_eq!(
        copy.batch()
            .commit_string_step(&host, &mut restored, foreign),
        Err(Fault::InvalidState)
    );
    let peer = copy.string_step(cursor).unwrap().unwrap();
    let spent = budget.used(Resource::Fuel);
    assert_eq!(
        copy.batch().commit_string_step(&host, &mut budget, peer),
        Err(Fault::InvalidState)
    );
    assert_eq!(budget.used(Resource::Fuel), spent);
    let stale = copy.string_step(cursor).unwrap().unwrap();
    copy.batch()
        .commit_string_step(&host, &mut restored, step)
        .unwrap();
    assert_eq!(
        copy.batch().commit_string_step(&host, &mut restored, stale),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        copy.replace_kind(&host, &mut restored, cursor, kind(0)),
        Err(Fault::InvalidState)
    );
    assert_eq!(copy.kind(cursor).unwrap(), kind(2));
}

/// An array-like source exists before its iterator is allocated. An image
/// cannot assign a self reference or a later, otherwise valid source.
#[test]
fn restore_array_iterator_source_order() {
    let object = |kind| Record::Object {
        realm: jillclimb_value::RealmId::PRIMARY,
        kind,
        prototype: None,
        extensible: true,
    };
    for source in 0..=2 {
        check_image(
            &[
                object(ObjectKind::Ordinary),
                object(ObjectKind::ArrayIterator {
                    array: Some(jillclimb_value::ObjectId::new(source)),
                    index: 0,
                    kind: jillclimb_heap::ArrayIteration::Value,
                }),
                object(ObjectKind::Ordinary),
            ],
            &[],
            source == 0,
        );
    }
}

/// A copied array iterator cannot replace its captured source. Restoring
/// the same indices must retire steps issued by the previous heap.
#[test]
fn array_step_restore() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 4, 0)).unwrap();
    let source = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let mut batch = heap.batch();
    let mode = jillclimb_heap::ArrayIteration::Value;
    let id = batch
        .array_iterator(&host, &mut budget, source, mode, None)
        .unwrap();
    batch.commit();
    let forged = ObjectKind::ArrayIterator {
        array: Some(jillclimb_value::ObjectId::new(12)),
        index: 0,
        kind: mode,
    };
    assert!(matches!(
        heap.replace_kind(&host, &mut budget, id, forged),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        heap.create_object(&host, &mut budget, forged, None),
        Err(Fault::InvalidState)
    ));
    let length = jillclimb_length::Length::new(1).unwrap();
    let step = heap
        .array_cursor(id)
        .unwrap()
        .advance(&heap, length)
        .unwrap();
    let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) = Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
    let mut restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    let cursor = restored.array_cursor(id).unwrap();
    // Local authority cannot charge the previous heap to advance this one.
    let peer = cursor.advance(&restored, length).unwrap();
    let spent = budget.used(Resource::Fuel);
    assert!(matches!(
        restored.batch().commit_array_step(&host, &mut budget, peer),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::Fuel), spent);
    let local = cursor.advance(&restored, length).unwrap();
    let stale = cursor.advance(&restored, length).unwrap();
    assert!(matches!(
        restored
            .batch()
            .commit_array_step(&host, &mut resumed, step),
        Err(Fault::InvalidState)
    ));
    restored
        .batch()
        .commit_array_step(&host, &mut resumed, local)
        .unwrap();
    assert!(matches!(
        restored
            .batch()
            .commit_array_step(&host, &mut resumed, stale),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        restored.kind(id).unwrap(),
        ObjectKind::ArrayIterator { index: 1, .. }
    ));
}

/// A live `RegExp` root never outlives its original brand or either history row.
#[test]
fn regexp_root_publication() {
    use jillclimb_intrinsic::RegExpMethod;
    let policy = Policy::default();
    let host = Provider::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 4;
    finish(heap.reserve(&host, &mut budget, slots, 0)).unwrap();
    heap.initialize_roots(&host, &mut budget).unwrap();
    let other = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let before = Packet::capture(&host, &budget, &heap).0;
    assert_eq!(
        heap.install_intrinsic(Intrinsic::RegExp, other),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.batch().install_regexp(&host, &mut budget, None),
        Err(Fault::InvalidState)
    );
    let mut interrupted = Budget::new(&policy);
    let mut copy = finish(heap.duplicate(&host, &mut interrupted)).unwrap();
    host.cancel_on_write.store(true, Relaxed);
    assert_eq!(
        copy.install_regexp(&host, &mut interrupted, None),
        Err(Fault::Cancelled)
    );
    host.cancelled.store(false, Relaxed);
    // Inspect the stopped heap through a fresh, independently funded copy.
    let inspect = |stopped: &Heap<Provider>| {
        let mut live = Budget::new(&policy);
        let copy = finish(stopped.duplicate(&host, &mut live)).unwrap();
        assert_eq!(Packet::capture(&host, &live, &copy).0.0, before.0);
    };
    inspect(&copy);
    for fuel in 0..3 {
        let mut limited = Policy::default();
        limited.set(Resource::Fuel, Limit::Finite(fuel));
        let mut budget = Budget::new(&limited);
        let mut copy = finish(heap.duplicate(&host, budget.host_setup().budget())).unwrap();
        assert_eq!(
            copy.install_regexp(&host, &mut budget, None),
            Err(Fault::Exhausted(Resource::Fuel))
        );
        inspect(&copy);
    }
    let spent = budget.used(Resource::Fuel);
    let ctor = heap.install_regexp(&host, &mut budget, None).unwrap();
    assert_eq!(budget.used(Resource::Fuel), spent + 3);
    assert_eq!(
        heap.install_intrinsic(Intrinsic::Global, ctor),
        Err(Fault::InvalidState)
    );
    let method = ObjectKind::Builtin(Builtin::RegExp(RegExpMethod::Test));
    assert_eq!(
        heap.replace_kind(&host, &mut budget, ctor, method),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.batch().commit_kind(&host, &mut budget, ctor, method),
        Err(Fault::InvalidState)
    );
    let (mut packet, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut packet, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    assert_eq!(restored.intrinsic(Intrinsic::RegExp), Ok(ctor));
    assert_eq!(restored.regexp_history(), heap.regexp_history());
}

/// Captured arguments must retain their mandatory thrower.
#[test]
fn unmapped_arguments_require_their_callee() {
    let policy = Policy::permissive();
    let host = Provider::default();
    let mut budget = Budget::new(&policy);
    let mut heap = finish(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
    finish(heap.reserve(&host, &mut budget, 10, 12)).unwrap();
    let raw = ObjectKind::Arguments { mapped: false };
    let before = Packet::capture(&host, &budget, &heap).0;
    assert!(matches!(
        heap.create_object(&host, &mut budget, raw, None),
        Err(Fault::InvalidState)
    ));

    // A borrowed payer must own the shell before even the first index.
    let mut peer = Budget::new(&policy);
    assert!(matches!(
        heap.arguments(&host, &mut peer),
        Err(Fault::InvalidState)
    ));
    assert_eq!(peer.used(Resource::Fuel), 0);

    // Cancellation while installing attributes discards the indexed shell.
    let mut args = heap.arguments(&host, &mut budget).unwrap();
    finish(args.push(Value::Null)).unwrap();
    host.cancel_on_write.store(true, Relaxed);
    assert!(matches!(args.finish(None), Err(Fault::Cancelled)));
    host.cancelled.store(false, Relaxed);
    assert_eq!(budget.check(&host), Err(Fault::Cancelled));
    let mut fresh = Budget::new(&policy);
    heap = finish(heap.duplicate(&host, &mut fresh)).unwrap();
    budget = fresh;
    assert_eq!(Packet::capture(&host, &budget, &heap).0.0, before.0);

    let mut args = heap.arguments(&host, &mut budget).unwrap();
    finish(args.push(Value::Null)).unwrap();
    let (batch, id) = args.finish(None).unwrap();
    batch.commit();
    let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) = Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
    let mut restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    assert_eq!(budget.used(Resource::Fuel), resumed.used(Resource::Fuel));
    for (heap, budget) in [(&mut heap, &mut budget), (&mut restored, &mut resumed)] {
        assert_eq!(heap.kind(id).unwrap(), raw);
        assert!(matches!(
            heap.parameter_map(id, 1),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            heap.replace_kind(&host, budget, id, ObjectKind::Ordinary),
            Err(Fault::InvalidState)
        ));
    }
}

/// A root binds one writable object and keeps its original brand after restore.
#[test]
fn original_roots_are_distinct() {
    let policy = Policy::default();
    let host = Provider::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 2;
    finish(heap.reserve(&host, &mut budget, slots, 0)).unwrap();
    heap.initialize_roots(&host, &mut budget).unwrap();
    let object = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let proto = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let mut other = Budget::new(&policy);
    let mut copy = finish(heap.duplicate(&host, &mut other)).unwrap();
    host.short_write.store(1, Relaxed);
    assert_eq!(
        heap.install_intrinsic(Intrinsic::Global, object),
        Err(Fault::Capacity)
    );
    heap.install_intrinsic(Intrinsic::Global, object).unwrap();
    assert_eq!(
        heap.install_intrinsic(Intrinsic::ObjectPrototype, object),
        Err(Fault::InvalidState)
    );
    // Even the same vacant position in a duplicate belongs to another heap.
    *host.exchange.lock().unwrap() = Some((Intrinsic::Global.index(), HeapSlot::default()));
    copy.replace_kind(&host, &mut other, object, ObjectKind::Ordinary)
        .unwrap();
    assert_eq!(
        heap.install_intrinsic(Intrinsic::Global, proto),
        Err(Fault::InvalidState)
    );
    heap.replace_kind(&host, &mut budget, proto, ObjectKind::Ordinary)
        .unwrap();
    copy.replace_kind(&host, &mut other, object, ObjectKind::Ordinary)
        .unwrap();
    *host.exchange.lock().unwrap() = None;
    copy.install_intrinsic(Intrinsic::Global, proto).unwrap();
    assert_eq!(heap.intrinsic(Intrinsic::Global), Ok(object));
    // A vacancy from a different root cannot authorize a second original.
    let swap = Some((
        Intrinsic::Global.index(),
        Intrinsic::ObjectPrototype.index(),
    ));
    *host.swap.lock().unwrap() = swap;
    assert_eq!(
        heap.install_intrinsic(Intrinsic::Global, proto),
        Err(Fault::InvalidState)
    );
    *host.swap.lock().unwrap() = swap;
    heap.install_intrinsic(Intrinsic::ObjectPrototype, proto)
        .unwrap();
    // A host that permutes root rows must neither redirect lookup nor
    // disable the object's immutable prototype.
    *host.swap.lock().unwrap() = swap;
    heap.replace_kind(&host, &mut budget, object, ObjectKind::Ordinary)
        .unwrap();
    let mut data = Packet::default();
    let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
    assert!(matches!(
        heap.write_snapshot(&mut out),
        Err(SnapshotError::Fault(Fault::InvalidState))
    ));
    let redirected = heap.intrinsic(Intrinsic::Global);
    let changed = heap.set_prototype(&host, &mut budget, proto, Some(object));
    *host.swap.lock().unwrap() = swap;
    heap.replace_kind(&host, &mut budget, object, ObjectKind::Ordinary)
        .unwrap();
    assert_eq!((redirected, changed), (Err(Fault::InvalidState), Ok(false)));
    assert_eq!(heap.prototype(proto), Ok(None));
    assert_eq!(heap.intrinsic(Intrinsic::Global), Ok(object));
    assert!(
        heap.set_prototype(&host, &mut budget, object, Some(proto))
            .unwrap()
    );
    assert_eq!(
        heap.replace_kind(&host, &mut budget, object, ObjectKind::Boolean(false)),
        Err(Fault::InvalidState)
    );
    let (mut packet, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut packet, &checkpoint, &policy, 1).unwrap();
    let mut restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    assert_eq!(
        restored.install_intrinsic(Intrinsic::BooleanPrototype, object),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        restored.replace_kind(&host, &mut resumed, object, ObjectKind::Boolean(false)),
        Err(Fault::InvalidState)
    );
}

/// Staging must reconstruct both earlier and final realm roots before
/// validating their native identities. A matching name cannot change realms.
#[test]
fn staged_originals_keep_their_realm() {
    let host = Provider::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut heap = finish(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
    let primary = heap.realm();
    let (slots, units) = jillclimb_bootstrap::additional_capacity().unwrap();
    let [first, last] = [1, 2].map(|scope| {
        finish(heap.reserve(&host, &mut budget, slots, units)).unwrap();
        let batch = jillclimb_bootstrap::populate(
            &host,
            &mut budget,
            heap.batch(),
            NonZeroU32::new(scope).unwrap(),
        )
        .unwrap();
        batch.commit();
        heap.realm()
    });
    heap.enter_realm(primary).unwrap();
    let (mut packet, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut packet, &checkpoint, &policy, 1).unwrap();
    let mut staged = finish(Heap::stage_snapshot(
        &host,
        &mut resumed,
        &mut input,
        |_| Ok(false),
    ))
    .unwrap();
    staged.check_realm(&mut input).unwrap();
    input.reconcile(&resumed).unwrap();
    input.finish().unwrap();

    let name = Intrinsic::Global;
    let global = staged.intrinsic(name).unwrap();
    // A host cannot exchange lexical scopes while retaining the original globals.
    let headers = Some((first.index() as usize - 1, last.index() as usize - 1));
    for (arena, meter) in [(&mut heap, &mut budget), (&mut staged, &mut resumed)] {
        *host.swap.lock().unwrap() = headers;
        arena
            .replace_kind(&host, meter, global, ObjectKind::Ordinary)
            .unwrap();
        for realm in [first, last] {
            assert_eq!(arena.global_scope(realm), Err(Fault::InvalidState));
            assert_eq!(arena.enter_realm(realm), Err(Fault::InvalidState));
            assert_eq!(arena.realm(), primary);
        }
        let mut invalid = Packet::default();
        let mut out = Encoder::new(&host, &mut invalid, meter, 1).unwrap();
        assert_eq!(
            arena.write_snapshot(&mut out),
            Err(SnapshotError::Fault(Fault::InvalidState))
        );
        *host.swap.lock().unwrap() = headers;
        arena
            .replace_kind(&host, meter, global, ObjectKind::Ordinary)
            .unwrap();
        assert_eq!(arena.global_scope(first), Ok(1));
        assert_eq!(arena.global_scope(last), Ok(2));
    }
    let swap = Some((name.index(), last.index() as usize + name.index()));
    *host.swap.lock().unwrap() = swap;
    staged
        .replace_kind(&host, &mut resumed, global, ObjectKind::Ordinary)
        .unwrap();
    for realm in [primary, last] {
        assert_eq!(staged.intrinsic_in(realm, name), Err(Fault::InvalidState));
    }
    *host.swap.lock().unwrap() = swap;
    staged
        .replace_kind(&host, &mut resumed, global, ObjectKind::Ordinary)
        .unwrap();
    assert_eq!(
        staged.intrinsic_in(last, name),
        heap.intrinsic_in(last, name)
    );
}

/// Publishing an original function must claim its own vacant root exactly once.
#[test]
fn bind_original_function_once() {
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 2;
    finish(heap.reserve(&host, &mut budget, slots, 0)).unwrap();
    heap.initialize_roots(&host, &mut budget).unwrap();
    let function = Intrinsic::Eval.function().unwrap();
    let mut foreign = Budget::new(&Policy::permissive());
    assert_eq!(
        heap.install_builtin(&host, &mut foreign, function, None),
        Err(Fault::InvalidState)
    );
    let before = heap.slot_count().unwrap();
    host.short_write.store(2, Relaxed);
    assert_eq!(
        heap.install_builtin(&host, &mut budget, function, None),
        Err(Fault::Capacity)
    );
    assert_eq!(heap.slot_count(), Ok(before));
    assert_eq!(heap.intrinsic(Intrinsic::Eval), Err(Fault::InvalidState));
    // Displace the vacancy after admission. Neither root can authorize
    // the other's publication. Retry after the host repairs the row order.
    let swap = Some((Intrinsic::Eval.index(), Intrinsic::Object.index()));
    *host.swap.lock().unwrap() = swap;
    assert_eq!(
        heap.install_builtin(&host, &mut budget, function, None),
        Err(Fault::InvalidState)
    );
    assert_eq!(heap.slot_count(), Ok(before));
    *host.swap.lock().unwrap() = swap;
    let ordinary = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    assert_eq!(heap.kind(ordinary), Ok(ObjectKind::Ordinary));
    let id = heap
        .install_builtin(&host, &mut budget, function, None)
        .unwrap();
    assert_eq!(heap.kind(id), Ok(ObjectKind::Builtin(function.builtin())));
    let spent = budget.used(Resource::Fuel);
    assert_eq!(
        heap.install_builtin(&host, &mut budget, function, None),
        Err(Fault::InvalidState)
    );
    assert_eq!(budget.used(Resource::Fuel), spent);
    assert_eq!(heap.intrinsic(Intrinsic::Eval), Ok(id));
}

/// A cancelled publication never exposes a callable or its original root.
#[test]
fn cancelled_original_is_unpublished() {
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 1;
    finish(heap.reserve(&host, &mut budget, slots, 0)).unwrap();
    heap.initialize_roots(&host, &mut budget).unwrap();
    let function = Intrinsic::Eval.function().unwrap();
    let before = heap.slot_count().unwrap();
    host.cancel_on_write.store(true, Relaxed);
    assert_eq!(
        heap.install_builtin(&host, &mut budget, function, None),
        Err(Fault::Cancelled)
    );
    assert_eq!(heap.slot_count(), Ok(before));
    assert_eq!(heap.intrinsic(Intrinsic::Eval), Err(Fault::InvalidState));
    host.cancelled.store(false, Relaxed);
    assert_eq!(budget.check(&host), Err(Fault::Cancelled));
}

/// A claimed placeholder can never become a callable original.
#[test]
fn stale_original_stays_ordinary() {
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 2;
    finish(heap.reserve(&host, &mut budget, slots, 0)).unwrap();
    heap.initialize_roots(&host, &mut budget).unwrap();
    let function = Intrinsic::Eval.function().unwrap();
    let id = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::Eval, id).unwrap();
    assert_eq!(
        heap.replace_kind(
            &host,
            &mut budget,
            id,
            ObjectKind::Builtin(function.builtin())
        ),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.install_builtin(&host, &mut budget, function, None),
        Err(Fault::InvalidState)
    );
    assert_eq!(heap.kind(id), Ok(ObjectKind::Ordinary));
}

/// A retained import.meta cannot double as an uninitialized native placeholder.
#[test]
fn module_metadata_cannot_become_an_original() {
    let policy = Policy::default();
    let host = Provider::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 2;
    finish(heap.reserve(&host, &mut budget, slots, 0)).unwrap();
    heap.initialize_roots(&host, &mut budget).unwrap();
    let registration =
        jillclimb_module_owner::Registration::issue(budget.account().unwrap()).unwrap();
    let (_, meta) = finish(heap.create_import_meta(&host, &mut budget, &registration)).unwrap();
    let function = Intrinsic::Object.function().unwrap();
    assert_eq!(
        heap.install_intrinsic(Intrinsic::Object, meta),
        Err(Fault::InvalidState)
    );
    let other = heap
        .install_builtin(&host, &mut budget, function, None)
        .unwrap();
    assert_eq!(heap.intrinsic(Intrinsic::Object), Ok(other));
    assert_eq!(heap.kind(meta), Ok(ObjectKind::Ordinary));
}

#[test]
fn iterator_reply_keeps_its_completion_flag() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
    let more = ObjectKind::IteratorUnwrap(false);
    let callback = heap.create_object(&host, &mut budget, more, None).unwrap();
    let shell = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let (mut records, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut records, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    for (mut heap, mut budget) in [(heap, budget), (restored, resumed)] {
        // A published reaction cannot turn a pending iterator result into completion.
        assert_eq!(
            heap.replace_kind(
                &host,
                &mut budget,
                callback,
                ObjectKind::IteratorUnwrap(true)
            ),
            Err(Fault::InvalidState)
        );
        // A copied reaction cannot brand a different shell through batch publication.
        assert_eq!(
            heap.batch().commit_kind(&host, &mut budget, shell, more),
            Err(Fault::InvalidState)
        );
        assert_eq!(heap.kind(callback).unwrap(), more);
        assert_eq!(heap.kind(shell).unwrap(), ObjectKind::Ordinary);
    }
}

/// Equal Map indices cannot link storage paid for by another restore.
#[test]
fn restored_map_keeps_its_payer() {
    restore_map(jillclimb_collection::Kind::Map);
}

/// Refusing a registered symbol leaves a restorable weak map and its payer intact.
#[test]
fn weak_map_admission_preserves_restore() {
    restore_map(jillclimb_collection::Kind::WeakMap);
}

fn restore_map(kind: jillclimb_collection::Kind) {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
    let prototype = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let mut tables = Collections::<Provider>::new();
    finish(tables.reserve(&host, &mut budget, 2)).unwrap();
    let map = heap
        .batch()
        .collections(&mut tables)
        .unwrap()
        .create(&host, &mut budget, kind, prototype)
        .unwrap();
    let ObjectKind::Collection(id) = heap.kind(map).unwrap() else {
        panic!()
    };
    let key = if kind.is_weak() {
        finish(heap.reserve(&host, &mut budget, 4, 8)).unwrap();
        let name = heap.intern_str(&host, &mut budget, "weak").unwrap();
        let registered = heap.registered_symbol(&host, &mut budget, name).unwrap();
        assert!(matches!(
            heap.collection_insertion(&mut tables, id, Value::Symbol(registered), Value::Null),
            Err(Fault::InvalidState)
        ));
        Value::Symbol(heap.create_symbol(&host, &mut budget, Some(name)).unwrap())
    } else {
        Value::Null
    };
    let mut save = |value| {
        finish(
            heap.collection_insertion(&mut tables, id, key, value)
                .unwrap()
                .put(&host, &mut budget),
        )
        .unwrap();
        let mut fields = Packet::default();
        let mut out = Encoder::new(&host, &mut fields, &budget, 1).unwrap();
        tables.write_snapshot(&mut out).unwrap();
        heap.write_snapshot(&mut out).unwrap();
        let checkpoint = out.finish().unwrap();
        (fields, checkpoint)
    };
    let (mut fields, checkpoint) = save(Value::Boolean(true));
    let (copy, second) = save(Value::Boolean(false));
    let (mut input, mut receiver) =
        Decoder::new(&host, &mut fields, &checkpoint, &policy, 1).unwrap();
    let original = finish(Collections::<Provider>::read_snapshot(
        &host,
        &mut receiver,
        &mut input,
    ))
    .unwrap();
    let mut restored = finish(Heap::stage_snapshot(
        &host,
        &mut receiver,
        &mut input,
        |k| Ok(matches!(k, ObjectKind::Collection(_))),
    ))
    .unwrap();
    for peer_pays in [false, true] {
        let mut copy = copy.clone();
        let (mut other, mut peer) = Decoder::new(&host, &mut copy, &second, &policy, 1).unwrap();
        let foreign = finish(Collections::<Provider>::read_snapshot(
            &host, &mut peer, &mut other,
        ))
        .unwrap();
        let payer = if peer_pays { &peer } else { &receiver };
        assert!(matches!(
            restored.link_restored_collections(payer, &mut input, foreign, |_, _| panic!()),
            Err(SnapshotError::Fault(Fault::InvalidState))
        ));
    }
    let linked = restored
        .link_restored_collections(&receiver, &mut input, original, |_, _| Ok(true))
        .unwrap();
    input.reconcile(&receiver).unwrap();
    input.finish().unwrap();
    assert_eq!(
        linked.get(&host, &mut receiver, id, key).unwrap(),
        Some(Value::Boolean(true))
    );
}

/// Equal positions across independent heaps or a duplicate cannot redirect
/// a secondary realm's global environment or produce a decreasing scope list.
#[test]
fn secondary_global_links_authenticate_the_heap() {
    let host = Provider::default();
    let policy = Policy::permissive();
    let (slots, units) = jillclimb_bootstrap::additional_capacity().unwrap();
    let [
        (mut heap, mut budget, first),
        (mut foreign, mut meter, other),
    ] = [[1, 2], [3, 4]].map(|scopes| {
        let mut budget = Budget::new(&policy);
        let mut heap = finish(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
        let primary = heap.realm();
        let [first, _] = scopes.map(|scope| {
            finish(heap.reserve(&host, &mut budget, slots, units)).unwrap();
            let batch = jillclimb_bootstrap::populate(
                &host,
                &mut budget,
                heap.batch(),
                NonZeroU32::new(scope).unwrap(),
            )
            .unwrap();
            batch.commit();
            heap.realm()
        });
        heap.enter_realm(primary).unwrap();
        (heap, budget, first)
    });
    assert_eq!(first, other);
    let mut payer = Budget::new(&policy);
    let mut copy = finish(heap.duplicate(&host, &mut payer)).unwrap();
    let index = first.index() - 1;
    let global = heap.intrinsic(Intrinsic::Global).unwrap();
    let exchange = |heap: &mut Heap<Provider>, budget: &mut Budget, slot| {
        *host.exchange.lock().unwrap() = Some((index as usize, slot));
        heap.replace_kind(&host, budget, global, ObjectKind::Ordinary)
            .unwrap();
        host.exchange.lock().unwrap().take().unwrap().1
    };
    for (source, funding, scope) in [(&mut foreign, &mut meter, 3), (&mut copy, &mut payer, 1)] {
        let row = exchange(source, funding, HeapSlot::default());
        exchange(source, funding, row);
        assert_eq!(source.global_scope(first), Ok(scope));
        let original = exchange(&mut heap, &mut budget, row);
        assert_eq!(heap.global_at(index), Err(Fault::InvalidState));
        assert_eq!(heap.enter_realm(first), Err(Fault::InvalidState));
        let mut invalid = Packet::default();
        let mut out = Encoder::new(&host, &mut invalid, &budget, 1).unwrap();
        assert_eq!(
            heap.write_snapshot(&mut out),
            Err(SnapshotError::Fault(Fault::InvalidState))
        );
        let mut retry = Budget::new(&policy);
        assert!(matches!(
            finish(heap.duplicate(&host, &mut retry)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(retry.used(Resource::MemoryBytes), 0);
        exchange(&mut heap, &mut budget, original);
        assert_eq!(heap.global_scope(first), Ok(1));
        let repaired = finish(heap.duplicate(&host, &mut retry)).unwrap();
        assert_eq!(repaired.global_scope(first), Ok(1));
    }
}

/// Replaying an abandoned realm's header must never resurrect its scope,
/// either before or after the next secondary table is installed.
#[test]
fn discarded_realm_scope_is_not_a_host_record() {
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, Intrinsic::ALL.len() * 4, 0)).unwrap();
    heap.initialize_roots(&host, &mut budget).unwrap();
    let primary = heap.realm();
    let global = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::Global, global).unwrap();
    let (index, abandoned) = {
        let mut batch = heap.batch();
        let realm = batch
            .append_roots(&host, &mut budget, NonZeroU32::MAX)
            .unwrap();
        let index = realm.index() as usize - 1;
        *host.exchange.lock().unwrap() = Some((index, HeapSlot::default()));
        batch
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        host.exchange.lock().unwrap().take().unwrap()
    };
    let mut batch = heap.batch();
    let first = batch
        .append_roots(&host, &mut budget, NonZeroU32::MIN)
        .unwrap();
    batch.enter_realm(primary).unwrap();
    batch.commit();
    let replay = |heap: &mut Heap<Provider>, budget: &mut Budget, slot| {
        *host.exchange.lock().unwrap() = Some((index, slot));
        heap.replace_kind(&host, budget, global, ObjectKind::Ordinary)
            .unwrap();
        host.exchange.lock().unwrap().take().unwrap().1
    };
    replay(&mut heap, &mut budget, abandoned);
    assert_eq!(heap.global_scope(first), Ok(1));

    // Abandoning the next table must leave its committed predecessor usable.
    let scope = NonZeroU32::new(2).unwrap();
    let fuel = budget.used(Resource::Fuel);
    // Validate the predecessor on the write view before charging.
    *host.exchange.lock().unwrap() = Some((index, HeapSlot::default()));
    assert_eq!(
        heap.batch().append_roots(&host, &mut budget, scope),
        Err(Fault::InvalidState)
    );
    assert_eq!(budget.used(Resource::Fuel), fuel);
    let saved = host.exchange.lock().unwrap().take().unwrap().1;
    replay(&mut heap, &mut budget, saved);
    {
        let mut batch = heap.batch();
        batch.append_roots(&host, &mut budget, scope).unwrap();
        batch.enter_realm(primary).unwrap();
        // Neither a second table nor an inner batch can anchor the
        // unpublished scope while the outer batch can still rewind it.
        let fuel = budget.used(Resource::Fuel);
        assert_eq!(
            batch.append_roots(&host, &mut budget, NonZeroU32::MAX),
            Err(Fault::InvalidState)
        );
        assert_eq!(
            batch
                .batch()
                .append_roots(&host, &mut budget, NonZeroU32::MAX),
            Err(Fault::InvalidState)
        );
        assert_eq!(budget.used(Resource::Fuel), fuel);
    }
    assert_eq!(heap.global_scope(first), Ok(1));
    let mut batch = heap.batch();
    batch.append_roots(&host, &mut budget, scope).unwrap();
    batch.enter_realm(primary).unwrap();
    batch.commit();
    let original = replay(&mut heap, &mut budget, abandoned);
    assert_eq!(heap.global_scope(first), Err(Fault::InvalidState));
    replay(&mut heap, &mut budget, original);
    assert_eq!(heap.global_scope(first), Ok(1));
}

/// A supplied pending queue cannot contain the same name twice.
#[test]
fn enumeration_seals_distinct_names() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 24, 3)).unwrap();
        let object = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let names =
            (*b"abc").map(|byte| heap.intern(&host, &mut budget, &[u16::from(byte)]).unwrap());
        for name in names {
            heap.define(
                &host,
                &mut budget,
                object,
                PropertyKey::String(name),
                Descriptor::data(Value::Null).into(),
            )
            .unwrap();
        }
        let mut batch = heap.batch();
        let id = batch
            .start_for_in(&host, &mut budget, Some(object))
            .unwrap();
        batch.commit();
        let scan = jillclimb_heap::ForInScan::open(&heap, id).unwrap().unwrap();
        // A refused third append must discard the preceding linked names.
        let count = heap.slot_count().unwrap();
        let batch = scan.stage(&host, &mut budget, &mut heap).unwrap();
        host.short_write.store(4, Relaxed);
        assert!(matches!(
            finish(batch.capture(object)),
            Err(Fault::Capacity)
        ));
        assert_eq!(heap.slot_count().unwrap(), count);
        assert_eq!(heap.for_in(id), Ok(scan.saved()));
        let mut queue = scan
            .stage(&host, &mut budget, &mut heap)
            .unwrap()
            .queue()
            .unwrap();
        for name in [names[0], names[1], names[1]] {
            queue.append(PropertyKey::String(name)).unwrap();
        }
        assert!(matches!(queue.finish(), Err(Fault::InvalidState)));
        assert_eq!(heap.for_in(id), Ok(scan.saved()));
        let batch = scan.stage(&host, &mut budget, &mut heap).unwrap();
        let mut batch = finish(batch.capture(object)).unwrap();
        assert_eq!(finish(batch.pop()), Ok(Some(names[0])));
        batch.commit(Some((object, names[0]))).unwrap();
        // A new visit cannot repeat any earlier visit, even across steps.
        let scan = jillclimb_heap::ForInScan::open(&heap, id).unwrap().unwrap();
        finish(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
        let mut batch = scan.stage(&host, &mut budget, &mut heap).unwrap();
        batch.visit(names[0]).unwrap();
        assert_eq!(
            batch.commit(Some((object, names[1]))),
            Err(Fault::InvalidState)
        );
        assert_eq!(heap.for_in(id), Ok(scan.saved()));
        let (mut image, checkpoint) = Packet::capture(&host, &budget, &heap);
        let (mut input, mut resumed) =
            Decoder::new(&host, &mut image, &checkpoint, &policy, 1).unwrap();
        let restored = finish(Heap::stage_snapshot(
            &host,
            &mut resumed,
            &mut input,
            |_| Ok(false),
        ))
        .unwrap();
        assert_eq!(heap.for_in(id), restored.for_in(id));
        input.finish().unwrap();
    }
}

/// Same-index keys from a peer must never acquire the recipient's place.
#[test]
fn parked_places_keep_their_heap() {
    let host = Provider::default();
    let policy = Policy::default();
    let build = |order: [usize; 3]| {
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 10, 3)).unwrap();
        let object = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let names =
            (*b"abc").map(|byte| heap.intern(&host, &mut budget, &[u16::from(byte)]).unwrap());
        let mut b = heap.batch();
        let id = b.start_for_in(&host, &mut budget, Some(object)).unwrap();
        b.commit();
        let scan = jillclimb_heap::ForInScan::open(&heap, id).unwrap().unwrap();
        let mut q = scan
            .stage(&host, &mut budget, &mut heap)
            .unwrap()
            .queue()
            .unwrap();
        for index in order {
            q.append(PropertyKey::String(names[index])).unwrap();
        }
        let mut b = q.finish().unwrap();
        assert_eq!(finish(b.pop()), Ok(Some(names[0])));
        b.commit(Some((object, names[0]))).unwrap();
        let args = heap.extend_list(&host, &mut budget, None).unwrap();
        (budget, heap, object, id, names, args)
    };
    let (mut budget, mut heap, obj, id, names, args) = build([0, 1, 2]);
    let (_peer, mut other, _, _, _, _) = build([0, 2, 1]);
    let key = heap.for_in(id).unwrap().pending.unwrap();

    // Both live and duplicated queues belong only to their own heap.
    let mut meter = Budget::new(&policy);
    let mut copy = finish(heap.duplicate(&host, &mut meter)).unwrap();
    for src in [&mut other, &mut copy] {
        for index in [id.0, key.0, args.index()] {
            let swap = |heap: &mut Heap<Provider>, slot| {
                *host.exchange.lock().unwrap() = Some((index as usize, slot));
                heap.claim_parked_token(obj).unwrap();
                host.exchange.lock().unwrap().take().unwrap().1
            };
            let mut scan = jillclimb_heap::ForInScan::open(&heap, id).unwrap().unwrap();
            let donor = swap(src, HeapSlot::default());
            let own = swap(&mut heap, donor);
            if index == args.index() {
                // A matching parked argument index cannot authorize a foreign row.
                assert_eq!(
                    heap.claim_parked_token(ObjectId::new(index)),
                    Err(Fault::InvalidState)
                );
                assert_eq!(heap.argument_count(args), Err(Fault::InvalidState));
            } else {
                assert_eq!(
                    finish(scan.pop(&host, &mut budget, &heap)),
                    Err(Fault::InvalidState)
                );
            }
            let mut packet = Packet::default();
            let mut out = Encoder::new(&host, &mut packet, &budget, 1).unwrap();
            assert!(matches!(
                heap.write_snapshot(&mut out),
                Err(SnapshotError::Fault(Fault::InvalidState))
            ));
            let donor = swap(&mut heap, own);
            swap(src, donor);
            assert_eq!(heap.argument_count(args), Ok(0));
            assert_eq!(
                finish(scan.pop(&host, &mut budget, &heap)),
                Ok(Some(names[1]))
            );
        }
    }
    // Restore builds a place in the new heap without transferring authority.
    let (mut image, checkpoint) = Packet::capture(&host, &meter, &copy);
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut image, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::stage_snapshot(
        &host,
        &mut resumed,
        &mut input,
        |_| Ok(false),
    ))
    .unwrap();
    input.finish().unwrap();
    let mut scan = jillclimb_heap::ForInScan::open(&restored, id)
        .unwrap()
        .unwrap();
    assert_eq!(
        finish(scan.pop(&host, &mut resumed, &restored)),
        Ok(Some(names[1]))
    );
}

/// A saved scan has no GC root. Even if its numbers stay put, it cannot
/// authorize records in another allocation cycle.
#[test]
fn collection_reissues_parked_places() {
    use jillclimb_gc::{Gc, GcSlot, Space};
    use jillclimb_heap::{ForInId, ForInScan};

    let policy = Policy::default();
    let host = Provider::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 12, 2)).unwrap();
    heap.create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let object = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let a = heap.intern_str(&host, &mut budget, "a").unwrap();
    let b = heap.intern_str(&host, &mut budget, "b").unwrap();
    let mut batch = heap.batch();
    let mut id = batch
        .start_for_in(&host, &mut budget, Some(object))
        .unwrap();
    batch.commit();
    let scan = ForInScan::open(&heap, id).unwrap().unwrap();
    let mut queue = scan
        .stage(&host, &mut budget, &mut heap)
        .unwrap()
        .queue()
        .unwrap();
    queue.append(PropertyKey::String(a)).unwrap();
    queue.append(PropertyKey::String(b)).unwrap();
    let mut step = queue.finish().unwrap();
    assert_eq!(finish(step.pop()), Ok(Some(a)));
    step.commit(Some((object, a))).unwrap();

    let storage = heap.module_heap(&budget).unwrap();
    for moved in [true, false] {
        let pending = heap.suspend_getter(id).unwrap();
        let before = ForInScan::open(&heap, id).unwrap().unwrap();
        let count = heap.slot_count().unwrap() as usize;
        let mut slots = vec![GcSlot::default(); count];
        let mut gc = Gc::new(&mut slots, [count, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
        let unplanned = heap.gc_roots(&mut gc).unwrap();
        assert_eq!(
            unplanned.compact(&mut gc, &mut budget),
            Err(Fault::InvalidState)
        );
        assert_eq!(before.check(&heap), Ok(()));
        let mut gc = Gc::new(&mut slots, [count, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
        let trace = heap.gc_roots(&mut gc).unwrap();
        gc.index(Space::Heap, id.0).unwrap();
        while let Some((space, index)) = gc.pop().unwrap() {
            assert!(space == Space::Heap);
            trace.visit(index, &mut gc).unwrap();
        }
        gc.plan().unwrap();
        trace.compact(&mut gc, &mut budget).unwrap();
        let current = ForInId(gc.index(Space::Heap, id.0).unwrap());
        assert_eq!(current != id, moved);
        id = current;
        assert_eq!(heap.check_module_heap(storage), Ok(()));
        assert_eq!(pending.enter(&heap), Err(Fault::InvalidState));
        assert_eq!(before.check(&heap), Err(Fault::InvalidState));
        let mut live = ForInScan::open(&heap, id).unwrap().unwrap();
        assert_eq!(finish(live.pop(&host, &mut budget, &heap)), Ok(Some(b)));
        let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
        let (mut input, mut resumed) =
            Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
        let restored = finish(Heap::stage_snapshot(
            &host,
            &mut resumed,
            &mut input,
            |_| Ok(false),
        ))
        .unwrap();
        input.finish().unwrap();
        assert_eq!(live.check(&restored), Err(Fault::InvalidState));
        let mut copy = ForInScan::open(&restored, id).unwrap().unwrap();
        assert_eq!(
            finish(copy.pop(&host, &mut resumed, &restored)),
            Ok(Some(b))
        );
    }
}

#[test]
fn collection_loan() {
    use jillclimb_gc::{Gc, GcSlot, Space};
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::default());
    let mut a = Heap::new();
    let mut b = Heap::new();
    for heap in [&mut a, &mut b] {
        finish(heap.reserve(&host, &mut budget, 2, 8)).unwrap();
        heap.intern_str(&host, &mut budget, "away").unwrap();
        heap.intern_str(&host, &mut budget, "back").unwrap();
        assert_eq!(heap.slot_count(), Ok(2));
    }
    let mut slots = [GcSlot::default(); 2];
    let mut gc = Gc::new(&mut slots, [2, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();

    let trace = a.gc_roots(&mut gc).unwrap();
    let mut other_slots = [GcSlot::default(); 2];
    let mut other = Gc::new(&mut other_slots, [2, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
    let foreign = b.gc_roots(&mut other).unwrap();
    gc.index(Space::Heap, 1).unwrap();
    while let Some((_, id)) = gc.pop().unwrap() {
        assert_eq!(foreign.visit(id, &mut gc), Err(Fault::InvalidState));
        trace.visit(id, &mut gc).unwrap();
    }
    gc.plan().unwrap();
    let bytes = budget.used(Resource::MemoryBytes);
    assert_eq!(
        foreign.compact(&mut gc, &mut budget),
        Err(Fault::InvalidState)
    );
    assert_eq!(b.slot_count(), Ok(2));
    assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    trace.compact(&mut gc, &mut budget).unwrap();
    assert_eq!(a.slot_count(), Ok(1));
}

/// A substituted bank or a stop between storage loans must leave every
/// object at its old index until a fresh collection completes.
#[test]
fn interrupted_collection_admission() {
    use jillclimb_gc::{Gc, GcSlot, Space};

    let replay = Arc::new(AtomicUsize::new(0));
    let host = Provider {
        clear_on_write: true,
        replay_units: Some(Arc::clone(&replay)),
        ..Provider::default()
    };
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 2, 2)).unwrap();
    let dead = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.prevent_extensions(&host, &mut budget, dead).unwrap();
    let live = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let (saved, _) = Packet::capture(&host, &budget, &heap);
    let fuel = budget.used(Resource::Fuel);
    let bytes = budget.used(Resource::MemoryBytes);

    let cancelled = || host.cancelled.load(Relaxed);
    for (substitute, read, write) in [
        (true, 0, false),
        (false, 1, false),
        (false, 2, false),
        (false, 0, true),
        (false, 0, false),
    ] {
        let mut slots = [GcSlot::default(); 2];
        let mut gc = Gc::new(&mut slots, [2, 0, 0, 0, 0, 0, 0, 0], &cancelled).unwrap();
        let trace = heap.gc_roots(&mut gc).unwrap();
        gc.index(Space::Heap, live.index()).unwrap();
        while let Some((_, index)) = gc.pop().unwrap() {
            trace.visit(index, &mut gc).unwrap();
        }
        gc.plan().unwrap();
        replay.store(usize::from(substitute), Relaxed);
        host.cancel_on_read.store(read, Relaxed);
        host.cancel_on_write.store(write, Relaxed);
        let result = trace.compact(&mut gc, &mut budget);
        replay.store(0, Relaxed);
        assert_eq!(budget.used(Resource::Fuel), fuel);
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        if substitute || read != 0 || write {
            if substitute {
                assert_eq!(result, Err(Fault::InvalidState));
            } else {
                assert_eq!(result, Err(Fault::Cancelled));
                assert!(host.cancelled.swap(false, Relaxed));
            }
            let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
            assert_eq!(data.0, saved.0);
            let (mut input, mut resumed) =
                Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
            let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
            input.finish().unwrap();
            assert_eq!(restored.extensible(dead), Ok(false));
            assert_eq!(heap.extensible(dead), Ok(false));
            assert_eq!(heap.extensible(live), Ok(true));
        } else {
            result.unwrap();
            assert_eq!(gc.index(Space::Heap, live.index()), Ok(dead.index()));
            assert_eq!(heap.extensible(dead), Ok(true));
            assert_eq!(heap.slot_count().unwrap(), 1);
        }
    }
}

/// A refused UTF-16 loan cannot retire suspended cursors or relocate
/// string records before the compactor holds both writable views.
#[test]
fn collection_requires_both_writable_views() {
    use jillclimb_gc::{Gc, GcSlot, Space};
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 2, 8)).unwrap();
    let first = heap.intern_str(&host, &mut budget, "away").unwrap();
    let saved = heap.intern_str(&host, &mut budget, "back").unwrap();
    let pending = heap.suspend_getter(saved).unwrap();
    let memory = budget.used(Resource::MemoryBytes);
    let fuel = budget.used(Resource::Fuel);
    for short in [1, 2, 0] {
        let mut slots = [GcSlot::default(); 2];
        let mut gc = Gc::new(&mut slots, [2, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
        let trace = heap.gc_roots(&mut gc).unwrap();
        gc.index(Space::Heap, saved.index()).unwrap();
        while let Some((_, id)) = gc.pop().unwrap() {
            trace.visit(id, &mut gc).unwrap();
        }
        gc.plan().unwrap();
        host.short_write.store(short, Relaxed);
        let result = trace.compact(&mut gc, &mut budget);
        if short != 0 {
            assert_eq!(result, Err(Fault::Capacity));
            assert_eq!(heap.slot_count(), Ok(2));
            assert_eq!(heap.string(first).unwrap(), b"away".map(u16::from));
            assert_eq!(heap.string(saved).unwrap(), b"back".map(u16::from));
            assert_eq!(pending.enter(&heap), Ok(saved));
        } else {
            result.unwrap();
            assert_eq!(heap.slot_count(), Ok(1));
            assert_eq!(heap.string(first).unwrap(), b"back".map(u16::from));
            assert_eq!(pending.enter(&heap), Err(Fault::InvalidState));
        }
        assert_eq!(budget.used(Resource::MemoryBytes), memory);
        assert_eq!(budget.used(Resource::Fuel), fuel);
    }
}

/// Interrupt at each poll, including after the first retained slot moves.
/// Standalone heap clients must never read a half-relocated spelling.
#[test]
fn interrupted_heap_relocation() {
    use jillclimb_gc::{Gc, GcSlot, Space};
    let host = Provider::default();
    let policy = Policy::default();
    for unwind in [false, true] {
        let mut intact = false;
        let mut retired = false;
        let mut completed = false;
        for cut in 1..100 {
            let mut budget = Budget::new(&policy);
            let mut heap = Heap::new();
            finish(heap.reserve(&host, &mut budget, 2, 8)).unwrap();
            let first = heap.intern_str(&host, &mut budget, "away").unwrap();
            let saved = heap.intern_str(&host, &mut budget, "back").unwrap();
            let pending = heap.suspend_getter(saved).unwrap();
            let memory = budget.used(Resource::MemoryBytes);
            let fuel = budget.used(Resource::Fuel);
            let (mut original, checkpoint) = Packet::capture(&host, &budget, &heap);
            let polls = AtomicUsize::new(usize::MAX);
            let cancelled = || {
                let hit = polls.fetch_sub(1, Relaxed) == 1;
                assert!(!(hit && unwind), "interrupted host poll");
                hit
            };
            let mut slots = [GcSlot::default(); 2];
            let mut gc = Gc::new(&mut slots, [2, 0, 0, 0, 0, 0, 0, 0], &cancelled).unwrap();
            let trace = heap.gc_roots(&mut gc).unwrap();
            gc.index(Space::Heap, saved.index()).unwrap();
            while let Some((_, id)) = gc.pop().unwrap() {
                trace.visit(id, &mut gc).unwrap();
            }
            gc.plan().unwrap();
            polls.store(cut, Relaxed);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                trace.compact(&mut gc, &mut budget)
            }));
            assert_eq!(budget.used(Resource::MemoryBytes), memory);
            assert_eq!(budget.used(Resource::Fuel), fuel);
            if matches!(result, Ok(Ok(()))) {
                assert_eq!(heap.slot_count(), Ok(1));
                assert_eq!(heap.string(first).unwrap(), b"back".map(u16::from));
                assert_eq!(pending.enter(&heap), Err(Fault::InvalidState));
                completed = true;
                break;
            }
            if unwind {
                assert_eq!(
                    result.unwrap_err().downcast_ref::<&str>(),
                    Some(&"interrupted host poll")
                );
            } else {
                assert_eq!(result.unwrap(), Err(Fault::Cancelled));
            }
            if let Ok(text) = heap.string(first) {
                assert_eq!(text, b"away".map(u16::from), "poll {cut}");
                assert_eq!(heap.string(saved).unwrap(), b"back".map(u16::from));
                assert_eq!(pending.enter(&heap), Ok(saved));
                let (current, _) = Packet::capture(&host, &budget, &heap);
                assert_eq!(current.0, original.0);
                intact = true;
            } else {
                assert_eq!(heap.string(first), Err(Fault::InvalidState));
                assert_eq!(heap.string(saved), Err(Fault::InvalidState));
                assert_eq!(pending.enter(&heap), Err(Fault::InvalidState));
                let mut data = Packet::default();
                let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
                assert!(heap.write_snapshot(&mut out).is_err());
                let (mut input, mut resumed) =
                    Decoder::new(&host, &mut original, &checkpoint, &policy, 1).unwrap();
                let restored =
                    finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
                input.finish().unwrap();
                assert_eq!(restored.string(first).unwrap(), b"away".map(u16::from));
                assert_eq!(restored.string(saved).unwrap(), b"back".map(u16::from));
                retired = true;
            }
        }
        assert!(intact && retired && completed);
    }
}

/// Saving a restored heap cannot turn a transient replacement view into
/// permanent text. Retry with the original bank must save the same records.
#[test]
fn checkpoint_keeps_restored_spelling() {
    let replay = Arc::new(AtomicUsize::new(0));
    let host = Provider {
        replay_units: Some(Arc::clone(&replay)),
        ..Provider::default()
    };
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    let text = [0xdfff, 0, 0x41];
    finish(heap.reserve(&host, &mut budget, 1, text.len())).unwrap();
    let key = heap.intern(&host, &mut budget, &text).unwrap();
    let (expected, checkpoint) = Packet::capture(&host, &budget, &heap);
    let mut packet = expected.clone();
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut packet, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();

    let mut data = Packet::default();
    let mut out = Encoder::new(&host, &mut data, &resumed, 1).unwrap();
    replay.store(1, Relaxed);
    assert_eq!(
        restored.write_snapshot(&mut out),
        Err(SnapshotError::Fault(Fault::InvalidState))
    );
    replay.store(0, Relaxed);
    assert_eq!(restored.string(key).unwrap(), text);
    let (retry, _) = Packet::capture(&host, &resumed, &restored);
    assert_eq!(retry.0, expected.0);
    for resource in [Resource::Fuel, Resource::MemoryBytes] {
        assert_eq!(resumed.used(resource), budget.used(resource));
    }
}

/// A snapshot must not revive an object's earlier extensibility.
#[test]
fn checkpoint_keeps_object_restrictions() {
    let replay = Arc::new(AtomicUsize::new(0));
    let host = Provider {
        replay_slots: Some(Arc::clone(&replay)),
        ..Provider::default()
    };
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
    let object = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.prevent_extensions(&host, &mut budget, object).unwrap();
    let (expected, checkpoint) = Packet::capture(&host, &budget, &heap);

    let mut data = Packet::default();
    let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
    replay.store(1, Relaxed);
    let result = heap.write_snapshot(&mut out);
    replay.store(0, Relaxed);
    assert_eq!(heap.extensible(object), Ok(false));
    assert_eq!(result, Err(SnapshotError::Fault(Fault::InvalidState)));
    let (mut retry, _) = Packet::capture(&host, &budget, &heap);
    assert_eq!(retry.0, expected.0);
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut retry, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    assert_eq!(restored.extensible(object), Ok(false));
    for resource in [Resource::Fuel, Resource::MemoryBytes] {
        assert_eq!(resumed.used(resource), budget.used(resource));
    }
}

/// Growing a slot bank must not publish an object's earlier extensibility.
#[test]
fn growth_keeps_object_restrictions() {
    let replay = Arc::new(AtomicUsize::new(0));
    let mut host = Provider {
        replay_slots: Some(Arc::clone(&replay)),
        ..Provider::default()
    };
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
    let object = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.prevent_extensions(&host, &mut budget, object).unwrap();
    host.replay_slots = None;
    let live = budget.used(Resource::MemoryBytes);
    let fuel = budget.used(Resource::Fuel);
    replay.store(1, Relaxed);
    let growth = finish(heap.reserve(&host, &mut budget, 1, 0));
    replay.store(0, Relaxed);
    assert_eq!(growth, Err(Fault::InvalidState));
    assert_eq!(heap.extensible(object), Ok(false));
    assert_eq!(host.live.load(Relaxed), 1);
    assert_eq!(budget.used(Resource::MemoryBytes), live);
    assert_eq!(budget.used(Resource::Fuel), fuel);
    finish(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
    assert_eq!(heap.extensible(object), Ok(false));
}

/// Equal live charges cannot authorize saving a heap with less spent fuel.
#[test]
fn checkpoint_requires_heap_payer() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut origin = Budget::new(&policy);
    let mut peer = Budget::new(&policy);
    let mut heap = Heap::new();
    let mut other = Heap::new();
    let spelling = [0x41, 0, 0xdfff];
    finish(heap.reserve(&host, &mut origin, 1, spelling.len())).unwrap();
    finish(other.reserve(&host, &mut peer, 1, spelling.len())).unwrap();
    let key = heap.intern(&host, &mut origin, &spelling).unwrap();
    assert_eq!(
        origin.used(Resource::MemoryBytes),
        peer.used(Resource::MemoryBytes)
    );
    assert!(origin.used(Resource::Fuel) > peer.used(Resource::Fuel));

    let mut data = Packet::default();
    let mut out = Encoder::new(&host, &mut data, &peer, 1).unwrap();
    assert_eq!(
        heap.write_snapshot(&mut out),
        Err(SnapshotError::Fault(Fault::InvalidState))
    );
    other.write_snapshot(&mut out).unwrap();
    out.finish().unwrap();
    let (expected, _) = Packet::capture(&host, &peer, &other);
    assert_eq!(data.0, expected.0);

    let (mut data, checkpoint) = Packet::capture(&host, &origin, &heap);
    let (mut input, mut resumed) = Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    assert_eq!(restored.string(key).unwrap(), spelling);
    for resource in [Resource::Fuel, Resource::MemoryBytes] {
        assert_eq!(resumed.used(resource), origin.used(resource));
    }
}

/// An interrupted resolver grants no aliases and can retry the complete key set.
#[test]
fn restored_function_grants_publish_together() {
    use jillclimb_heap::HostFunctionKey;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    struct FailedClose;

    impl Drop for FailedClose {
        fn drop(&mut self) {
            panic!("resolver close");
        }
    }

    let host = Provider::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut source = finish(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
    finish(source.reserve(&host, &mut budget, 4, 0)).unwrap();
    let first_key = HostFunctionKey(7);
    let second_key = HostFunctionKey(8);
    let ids = [first_key, second_key].map(|key| {
        source
            .create_host_function(
                &host,
                &mut budget,
                HostCallable::Keyed(key),
                ExtensionId::new(11),
            )
            .unwrap()
    });
    for id in ids {
        source
            .create_object(
                &host,
                &mut budget,
                ObjectKind::host_method(id, id, 0, false),
                None,
            )
            .unwrap();
    }
    let (mut data, checkpoint) = Packet::capture(&host, &budget, &source);
    let (mut input, mut resumed) = Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
    let mut heap = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    heap.check_realm(&mut input).unwrap();
    let mut done = input.finish_restore(&mut resumed).unwrap();
    let grant = ExtensionId::new(12);
    let failed = heap.restore_functions(
        &mut done,
        |_| false,
        |key| {
            if key == second_key {
                return Err("invalid".parse::<bool>().unwrap_err());
            }
            assert_eq!(key, first_key);
            Ok(Some(grant))
        },
    );
    assert!(matches!(failed, Err(Fault::Host(_))));
    assert_eq!(heap.service(ids[0]).unwrap(), None);
    // Resolver cleanup can fail even after granting the last key.
    let unwind = catch_unwind(AssertUnwindSafe(|| {
        let close = FailedClose;
        heap.restore_functions(
            &mut done,
            |_| false,
            move |_| {
                let _close = &close;
                Ok(Some(grant))
            },
        )
    }));
    assert_eq!(
        unwind.unwrap_err().downcast_ref::<&str>(),
        Some(&"resolver close")
    );
    for id in ids {
        assert_eq!(heap.service(id).unwrap(), None);
    }

    heap.restore_functions(
        &mut done,
        |_| false,
        |key| Ok((key == second_key).then_some(grant)),
    )
    .unwrap();
    // A retry cannot revoke a preexisting grant beyond the prefix it edited.
    assert!(matches!(
        heap.restore_functions(&mut done, |_| false, |_| Ok(Some(grant))),
        Err(Fault::InvalidState)
    ));
    assert_eq!(heap.service(ids[0]).unwrap(), None);
    assert_eq!(heap.service(ids[1]).unwrap(), Some(grant));

    // Both have native methods. Only the resolved key can authorize its
    // own service, and refusal must precede the one-time peer claim.
    let fuel = resumed.used(Resource::Fuel);
    for (id, service) in [(ids[0], grant), (ids[1], ExtensionId::new(13))] {
        assert_eq!(
            heap.claim_native_service(&host, &mut resumed, id, service, || {
                panic!("unresolved native claim")
            }),
            Err::<(), _>(Fault::MissingCapability(
                jillclimb_policy::Capability::Extension
            ))
        );
    }
    assert_eq!(resumed.used(Resource::Fuel), fuel);
    assert_eq!(
        heap.claim_native_service(&host, &mut resumed, ids[1], grant, || Err::<(), _>(
            Fault::InvalidState
        )),
        Err(Fault::InvalidState)
    );
    heap.claim_native_service(&host, &mut resumed, ids[1], grant, || Ok(()))
        .unwrap();
    assert_eq!(heap.service(ids[1]).unwrap(), Some(grant));
}

/// Equal guest slot numbers and host keys cannot select a foreign
/// service or method. Putting the records back restores each grant.
#[test]
fn live_service_cannot_change_realms() {
    let host = Provider::default();
    let policy = Policy::permissive();
    let create = |service| {
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
        let obj = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let kind =
            ObjectKind::host_function(HostCallable::Keyed(jillclimb_heap::HostFunctionKey(7)));
        let id = heap.create_object(&host, &mut budget, kind, None).unwrap();
        heap.bind_service(&host, &mut budget, id, Some(ExtensionId::new(service)))
            .unwrap();
        let kind = ObjectKind::host_method(id, obj, service, false);
        let method = heap.create_object(&host, &mut budget, kind, None).unwrap();
        (heap, budget, obj, id, method)
    };
    let (mut a, mut payer, obj, id, method) = create(0);
    let (mut b, _, _, _, _) = create(1);
    let fuel = payer.used(Resource::Fuel);
    let memory = payer.used(Resource::MemoryBytes);
    for target in [id, method] {
        let swap = |heap: &mut Heap<Provider>, slot| {
            *host.exchange.lock().unwrap() = Some((target.index() as usize, slot));
            heap.claim_parked_token(obj).unwrap();
            host.exchange.lock().unwrap().take().unwrap().1
        };
        let donor = swap(&mut b, HeapSlot::default());
        let own = swap(&mut a, donor);
        assert_eq!(a.kind(target), Err(Fault::InvalidState));
        if target == id {
            assert_eq!(a.service(id), Err(Fault::InvalidState));
            assert_eq!(
                a.bind_service(&host, &mut payer, id, None),
                Err(Fault::InvalidState)
            );
        }
        let mut packet = Packet::default();
        let mut out = Encoder::new(&host, &mut packet, &payer, 1).unwrap();
        assert!(a.write_snapshot(&mut out).is_err());
        let donor = swap(&mut a, own);
        swap(&mut b, donor);
    }
    assert_eq!(payer.used(Resource::Fuel), fuel);
    assert_eq!(payer.used(Resource::MemoryBytes), memory);
    assert_eq!(a.service(id), Ok(Some(ExtensionId::new(0))));
    assert_eq!(b.service(id), Ok(Some(ExtensionId::new(1))));
    assert_eq!(
        a.kind(method),
        Ok(ObjectKind::host_method(id, obj, 0, false))
    );
    assert_eq!(
        b.kind(method),
        Ok(ObjectKind::host_method(id, obj, 1, false))
    );
}

/// Full digest collisions cost bounded walks, including after a failed batch
/// reuses an earlier split slot and after restoring the exact same keys.
#[test]
fn collision_index_branch_reuse() {
    const COUNT: usize = 256;
    let host = Provider::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, COUNT, 16 * COUNT)).unwrap();
    let spelling = |i: usize| {
        (0..8)
            .flat_map(|bit| {
                if i & (1 << bit) == 0 {
                    [41727, 16531]
                } else {
                    [0, 0xd800]
                }
            })
            .collect::<Vec<u16>>()
    };
    let first = heap.intern(&host, &mut budget, &spelling(0)).unwrap();
    // Keep splits in the committed heap when the temporary branches roll back.
    for i in 1..8 {
        heap.intern(&host, &mut budget, &spelling(i)).unwrap();
    }
    // A displaced committed split is not a discarded child. Publishing a
    // duplicate would make even the repaired heap fail snapshot restore.
    let key = heap
        .find(&host, &mut budget, &spelling(5))
        .unwrap()
        .unwrap();
    {
        let mut batch = heap.batch();
        let kind = ObjectKind::Number(0.0);
        batch.create_object(&host, &mut budget, kind, None).unwrap();
        // A different string, a different object, or unused storage.
        for other in [6, 8, 15] {
            for displaced in [true, false] {
                *host.swap.lock().unwrap() = Some((5, other));
                batch
                    .batch()
                    .create_object(&host, &mut budget, kind, None)
                    .unwrap();
                let found = batch.find(&host, &mut budget, &spelling(5));
                let interned = batch.intern(&host, &mut budget, &spelling(5));
                if displaced {
                    assert_eq!(found, Err(Fault::InvalidState));
                    assert_eq!(interned, Err(Fault::InvalidState));
                } else {
                    assert_eq!(found, Ok(Some(key)));
                    assert_eq!(interned, Ok(key));
                }
                assert_eq!(batch.slot_count(), Ok(9));
            }
        }
    }
    {
        // A reserved intrinsic slot may have the correct position but
        // belong to an entirely different heap.
        let mut peer = Heap::new();
        let mut payer = Budget::new(&policy);
        let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
        finish(peer.reserve(&host, &mut payer, roots + 1, 0)).unwrap();
        peer.initialize_roots(&host, &mut payer).unwrap();
        let exchange = |heap: &mut Heap<Provider>, meter: &mut Budget, row| {
            *host.exchange.lock().unwrap() = Some((5, row));
            heap.batch()
                .create_object(&host, meter, ObjectKind::Number(0.0), None)
                .unwrap();
            host.exchange.lock().unwrap().take().unwrap().1
        };
        let vacancy = exchange(&mut peer, &mut payer, HeapSlot::default());
        let split = exchange(&mut heap, &mut budget, vacancy);
        assert_eq!(
            heap.intern(&host, &mut budget, &spelling(5)),
            Err(Fault::InvalidState)
        );
        let vacancy = exchange(&mut heap, &mut budget, split);
        exchange(&mut peer, &mut payer, vacancy);
        assert_eq!(heap.intern(&host, &mut budget, &spelling(5)), Ok(key));
    }
    {
        let mut batch = heap.batch();
        for i in 8..COUNT {
            batch.intern(&host, &mut budget, &spelling(i)).unwrap();
        }
    }
    {
        let mut batch = heap.batch();
        batch
            .create_object(&host, &mut budget, ObjectKind::Number(0.0), None)
            .unwrap();
        assert_eq!(batch.find(&host, &mut budget, &spelling(8)), Ok(None));
    }
    assert_eq!(heap.find(&host, &mut budget, &spelling(0)), Ok(Some(first)));
    let before = budget.used(Resource::Fuel);
    for i in (8..COUNT).rev() {
        assert_eq!(heap.find(&host, &mut budget, &spelling(i)), Ok(None));
        heap.intern(&host, &mut budget, &spelling(i)).unwrap();
    }
    let fuel = budget.used(Resource::Fuel) - before;
    assert!(fuel < 256 * COUNT, "used {fuel} fuel");
    let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) = Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    for i in 0..COUNT {
        let wanted = heap
            .find(&host, &mut budget, &spelling(i))
            .unwrap()
            .unwrap();
        assert_eq!(
            restored.find(&host, &mut resumed, &spelling(i)),
            Ok(Some(wanted))
        );
    }
    assert_eq!(budget.used(Resource::Fuel), resumed.used(Resource::Fuel));
}

/// Colliding shared views beyond the physical allowance must retain
/// their exact identities and lookup cost without copying their ranges.
#[test]
fn shared_collision_index() {
    const COUNT: usize = 16;
    const WIDTH: usize = 512;
    let host = Provider::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    let mut text = [41727, 16531].repeat(COUNT);
    text.extend([0, 0xd800]);
    text.extend([41727, 16531].repeat(WIDTH / 2));
    finish(heap.reserve(&host, &mut budget, COUNT + 1, text.len())).unwrap();
    let source = heap.intern(&host, &mut budget, &text).unwrap();
    let spans = (0..COUNT).map(|i| 2 * i..2 * i + WIDTH);
    let mut views = Vec::new();
    for span in spans.clone() {
        views.push(finish(heap.intern_slice(&host, &mut budget, source, span)).unwrap());
    }
    let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) = Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    for (span, id) in spans.zip(views) {
        assert_eq!(
            heap.find(&host, &mut budget, &text[span.clone()]),
            Ok(Some(id))
        );
        assert_eq!(
            restored.find(&host, &mut resumed, &text[span]),
            Ok(Some(id))
        );
    }
    assert_eq!(budget.used(Resource::Fuel), resumed.used(Resource::Fuel));
}

/// Disjoint colliding views need only one bounded comparison. Distance
/// between the ranges must not force a rank table over unrelated text.
#[test]
fn distant_colliding_views_restore_within_quota() {
    const WIDTH: usize = 258;
    const STRIDE: usize = 4096;
    let host = Provider::default();
    let mut policy = Policy::default();
    policy.set(Resource::MemoryBytes, Limit::Finite(32 << 10));
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    let mut text = vec![u16::from(b'z'); STRIDE + WIDTH];
    text[WIDTH - 2..WIDTH].copy_from_slice(&[0xa2ff, 0x4093]);
    text[STRIDE + WIDTH - 2..].copy_from_slice(&[0, 0xd800]);
    finish(heap.reserve(&host, &mut budget, 3, text.len())).unwrap();
    let source = heap.intern(&host, &mut budget, &text).unwrap();
    let spans = [0..WIDTH, STRIDE..STRIDE + WIDTH];
    let ids = spans
        .clone()
        .map(|span| finish(heap.intern_slice(&host, &mut budget, source, span)).unwrap());
    assert_ne!(ids[0], ids[1]);
    let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) = Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    for (span, id) in spans.into_iter().zip(ids) {
        assert_eq!(
            restored.find(&host, &mut resumed, &text[span]),
            Ok(Some(id))
        );
    }
}

/// Exact ranks must detect duplicate spellings at different offsets
/// even when every overlapping candidate fits in the radix bucket.
#[test]
fn overlapping_radix_views_reject_a_duplicate() {
    const WIDTH: u32 = 1024;
    let a = [0xa2ff, 0x4093];
    let b = [0, 0xd800];
    let period = [a, b, a].concat();
    let end = WIDTH + u32::try_from(period.len()).unwrap();
    let text: Vec<_> = period
        .into_iter()
        .cycle()
        .take(usize::try_from(end).unwrap())
        .collect();
    let mut records = vec![Record::String { end }];
    for start in [0, 2, 4] {
        records.push(Record::StringView {
            start,
            end: start + WIDTH,
        });
    }
    check_image(&records, &text, true);
    // One period later the first spelling repeats.
    records.push(Record::StringView {
        start: end - WIDTH,
        end,
    });
    check_image(&records, &text, false);
}

/// A moving marker gives each overlapping capture the same digest. In
/// either order, interning costs at most a few visits per logical unit.
#[test]
fn overlapping_capture_spelling_work() {
    for reverse in [false, true] {
        for count in [192, 384] {
            let host = Provider::default();
            let mut budget = Budget::new(&Policy::permissive());
            let mut heap = Heap::new();
            let filler = [0xa2ff, 0x4093];
            let width = filler.len() * count;
            let mut text = filler.repeat(count - 1);
            text.extend([0, 0xd800]);
            text.extend(filler.repeat(count - 1));
            finish(heap.reserve(&host, &mut budget, count + 1, text.len())).unwrap();
            let source = heap.intern(&host, &mut budget, &text).unwrap();
            let mut captures = Vec::new();
            let before = budget.used(Resource::Fuel);
            for i in 0..count {
                let start = filler.len() * if reverse { count - 1 - i } else { i };
                let span = start..start + width;
                let id =
                    finish(heap.intern_slice(&host, &mut budget, source, span.clone())).unwrap();
                assert_eq!(heap.string(id).unwrap(), &text[span.clone()]);
                captures.push((span, id));
            }
            let fuel = budget.used(Resource::Fuel) - before;
            assert!(
                fuel <= 10 * width * count,
                "{count} captures, reverse={reverse}, fuel={fuel}"
            );
            for (span, id) in captures {
                assert_eq!(
                    finish(heap.intern_slice(&host, &mut budget, source, span)),
                    Ok(id)
                );
            }
        }
    }
}

/// Collection may drop the original source, the trie anchor and several
/// intermediate splits. Rebuilt views must intern at the same price after
/// restore, even when their physical order differs from insertion order.
#[test]
fn collect_colliding_views() {
    use jillclimb_gc::{Gc, GcSlot, Space};

    const VIEWS: usize = 32;
    let host = Provider::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    let pair = [0xa2ff, 0x4093];
    let block = pair.repeat(255);
    let width = block.len() + pair.len();
    let units = [block.as_slice(), &[0, 0xd800], &block].concat();
    finish(heap.reserve(&host, &mut budget, VIEWS + 1, units.len() + width)).unwrap();
    let source = heap.intern(&host, &mut budget, &units).unwrap();
    let mut kept = Vec::new();
    for i in (0..VIEWS).rev() {
        let start = (i + 1) * pair.len();
        let range = start..start + width;
        let id = finish(heap.intern_slice(&host, &mut budget, source, range.clone())).unwrap();
        if i % 2 == 0 {
            kept.push((id, range));
        }
    }
    let mut scratch = [GcSlot::default(); VIEWS + 1];
    let mut gc = Gc::new(&mut scratch, [VIEWS + 1, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
    let trace = heap.gc_roots(&mut gc).unwrap();
    for &(id, _) in &kept {
        gc.string(id).unwrap();
    }
    while let Some((space, id)) = gc.pop().unwrap() {
        assert!(space == Space::Heap);
        trace.visit(id, &mut gc).unwrap();
    }
    gc.plan().unwrap();
    trace.compact(&mut gc, &mut budget).unwrap();
    assert_eq!(
        heap.slot_count().unwrap(),
        u32::try_from(kept.len()).unwrap()
    );

    let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) = Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
    let mut restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    for (old, range) in kept {
        let id = gc.string(old).unwrap();
        let text = &units[range];
        assert_eq!(heap.string(id).unwrap(), text);
        assert_eq!(heap.intern(&host, &mut budget, text), Ok(id));
        assert_eq!(restored.intern(&host, &mut resumed, text), Ok(id));
        assert_eq!(budget.used(Resource::Fuel), resumed.used(Resource::Fuel));
    }
}

/// Building the duplicate index never reacquires a partially linked root.
#[test]
fn duplicate_trap_keys_use_one_workspace_view() {
    let host = Provider {
        replay_slots: Some(Arc::new(AtomicUsize::new(0))),
        ..Provider::default()
    };
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::permissive());
    let first = PropertyKey::String(heap.intern(&host, &mut budget, &[0x61]).unwrap());
    let second = PropertyKey::String(heap.intern(&host, &mut budget, &[0x62]).unwrap());
    for duplicate in [true, false] {
        let mut list = jillclimb_heap::KeyBuilder::begin(&host, &mut budget, &mut heap).unwrap();
        for key in [first, second] {
            finish(list.push(&host, &mut budget, &mut heap, key)).unwrap();
        }
        if duplicate {
            finish(list.push(&host, &mut budget, &mut heap, second)).unwrap();
        }
        let keys = list.keys();
        // A third mutable view restores the root from before child insertion.
        host.rollback.store(3, Relaxed);
        let indexed = finish(keys.index(&host, &mut budget, &mut heap)).unwrap();
        assert_eq!(indexed, if duplicate { None } else { Some(2) });
        assert_eq!(host.rollback.swap(0, Relaxed), 2);
        keys.release(&mut budget, &mut heap).unwrap();
    }
}

/// A restored draft row cannot masquerade as an intentional omission.
#[test]
fn staged_descriptor_cannot_revert_to_unvisited() {
    let stale = Arc::new(AtomicUsize::new(0));
    let host = Provider {
        replay_slots: Some(Arc::clone(&stale)),
        ..Provider::default()
    };
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::permissive());
    let key = PropertyKey::String(heap.intern(&host, &mut budget, &[0x61]).unwrap());
    let mut list = jillclimb_heap::KeyBuilder::begin(&host, &mut budget, &mut heap).unwrap();
    finish(list.push(&host, &mut budget, &mut heap, key)).unwrap();
    let mut keys = list.keys();
    assert_eq!(keys.next(&host, &mut budget, &heap).unwrap(), Some(key));
    keys.stage(&host, &mut budget, &mut heap, Partial::value(Value::Null))
        .unwrap();
    stale.store(1, Relaxed);
    assert!(matches!(keys.staged(&heap), Err(Fault::InvalidState)));
    stale.store(0, Relaxed);
    assert!(keys.staged(&heap).unwrap().is_some());
    keys.release(&mut budget, &mut heap).unwrap();
}

/// Reinsertion after an array shrink must have the same preview order as a fresh append.
#[test]
fn preview_after_regrowth() {
    let host = Provider::default();
    let policy = Policy::permissive();
    let mut heap = Heap::new();
    let mut budget = Budget::new(&policy);
    finish(heap.reserve(&host, &mut budget, 32, 12)).unwrap();
    let [high, low, named, length] = ["2", "0", "name", "length"]
        .map(|s| PropertyKey::String(heap.intern_str(&host, &mut budget, s).unwrap()));
    let symbol = PropertyKey::Symbol(heap.create_symbol(&host, &mut budget, None).unwrap());
    let histories: [&[_]; 3] = [
        &[low, named, symbol, high],
        &[high, length, low, named, symbol, high],
        &[low, named, high, symbol, length, high],
    ];
    let arrays = histories.map(|keys| {
        let array = heap
            .create_object(
                &host,
                &mut budget,
                ObjectKind::Array {
                    length: 0,
                    writable: true,
                },
                None,
            )
            .unwrap();
        for &key in keys {
            let descriptor = if key == length {
                Partial::value(Value::Number(1.0))
            } else {
                Descriptor::data(Value::Null).into()
            };
            assert!(
                heap.define(&host, &mut budget, array, key, descriptor)
                    .unwrap()
            );
        }
        array
    });
    let (mut records, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut records, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    for heap in [&heap, &restored] {
        for array in arrays {
            // A symbol is hidden from the preview but still counts toward its scan limit.
            for (limit, expected) in [(1, &["2"][..]), (usize::MAX, &["2", "name", "0"][..])] {
                let mut names = Vec::new();
                let more = heap
                    .visit_enumerable(&host, array, limit, |name, _| {
                        names.push(String::from_utf16(name).unwrap());
                        std::ops::ControlFlow::Continue(())
                    })
                    .unwrap();
                assert_eq!(names, expected);
                assert_eq!(more, limit == 1);
            }
        }
    }
}

/// Refilling a deleted index needs the same slots and fuel after restore,
/// even when the index precedes another deleted row and no capacity remains.
#[test]
fn restored_array_refill() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 5, 2)).unwrap();
    let array = heap
        .create_object(
            &host,
            &mut budget,
            ObjectKind::Array {
                length: 0,
                writable: true,
            },
            None,
        )
        .unwrap();
    let data = Descriptor::data(Value::Null).into();
    let [first, _] = [0, 1].map(|i| {
        let key = PropertyKey::String(heap.intern_index(&host, &mut budget, i).unwrap());
        assert_eq!(heap.define(&host, &mut budget, array, key, data), Ok(true));
        key
    });
    finish(heap.collect(&host, &mut budget)).unwrap();
    let slots = heap.slot_count().unwrap();
    assert_eq!(
        heap.set_array_length(&host, &mut budget, array, 0),
        Ok(true)
    );

    let (mut packet, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut packet, &checkpoint, &policy, 1).unwrap();
    let mut restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();

    let refill = |heap: &mut Heap<Provider>, budget: &mut Budget| {
        let start = budget.used(Resource::Fuel);
        assert_eq!(heap.define(&host, budget, array, first, data), Ok(true));
        assert_eq!(heap.slot_count().unwrap(), slots);
        budget.used(Resource::Fuel) - start
    };
    let spent = refill(&mut heap, &mut budget);
    assert_eq!(refill(&mut restored, &mut resumed), spent);
}

/// Admission counts the old and new buffer. A skipped slot swap does not
/// prevent trimming UTF-16 and retrying later with the released credit.
#[test]
fn trim_peak() {
    const WIDTH: usize = size_of::<HeapSlot>();
    const SLOTS: usize = 1 << 15;
    const UNITS: usize = 1 << 20;
    const OLD: usize = SLOTS * WIDTH + UNITS * 2;
    for (spare, refuse) in [
        (0, false),
        (8, false),
        (2 * WIDTH, false),
        (2 * WIDTH, true),
    ] {
        let host = Provider::default();
        let mut policy = Policy::permissive();
        policy.set(Resource::MemoryBytes, Limit::Finite(OLD + spare));
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, SLOTS, UNITS)).unwrap();
        let name = heap.intern(&host, &mut budget, &[0xd800, 0]).unwrap();
        let fuel = budget.used(Resource::Fuel);
        if refuse {
            *host.slots.lock().unwrap() = Request::Refuse;
        }
        finish(heap.trim(&host, &mut budget)).unwrap();
        if spare == 0 {
            assert_eq!(budget.used(Resource::MemoryBytes), OLD);
            assert_eq!(budget.used(Resource::Fuel), fuel);
        } else {
            if spare == 8 || refuse {
                *host.slots.lock().unwrap() = Request::Ready;
                assert_eq!(budget.used(Resource::MemoryBytes), SLOTS * WIDTH + 8);
            }
            finish(heap.trim(&host, &mut budget)).unwrap();
            assert_eq!(budget.used(Resource::MemoryBytes), 2 * WIDTH + 8);
            assert_eq!(budget.used(Resource::Fuel), fuel + 3);
        }
        assert_eq!(heap.string(name).unwrap(), [0xd800, 0]);
    }
}

/// Malformed, abandoned and cancelled swaps keep the old charge
/// and its handles. Only an admitted replacement can retire a buffer.
#[test]
fn trim_failure() {
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::permissive());
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 1 << 15, 0)).unwrap();
    let id = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let old = budget.used(Resource::MemoryBytes);
    *host.slots.lock().unwrap() = Request::Short;
    assert_eq!(finish(heap.trim(&host, &mut budget)), Err(Fault::Capacity));
    *host.slots.lock().unwrap() = Request::Delay;
    for cancel in [false, true] {
        {
            let mut task = pin!(heap.trim(&host, &mut budget));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(task.as_mut().poll(&mut cx).is_pending());
            assert_eq!(host.live.load(Relaxed), 2);
            if cancel {
                host.cancelled.store(true, Relaxed);
                assert_eq!(task.poll(&mut cx), Poll::Ready(Err(Fault::Cancelled)));
            }
        }
        assert_eq!(budget.used(Resource::MemoryBytes), old);
        assert_eq!(host.live.load(Relaxed), 1);
        assert_eq!(heap.kind(id), Ok(ObjectKind::Ordinary));
    }
    assert_eq!(budget.check(&host), Err(Fault::Cancelled));
}

/// Empty arenas can be retired without a new request. Keep small slack.
#[test]
fn trim_empty() {
    const UNITS: usize = 1 << 19;
    for count in [UNITS - 1, UNITS] {
        let host = Provider::default();
        let mut budget = Budget::new(&Policy::permissive());
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 0, count)).unwrap();
        *host.units.lock().unwrap() = Request::Refuse;
        finish(heap.trim(&host, &mut budget)).unwrap();
        let retained = usize::from(count < UNITS);
        assert_eq!(budget.used(Resource::MemoryBytes), retained * count * 2);
        assert_eq!(host.live.load(Relaxed), retained);
    }
}

/// A fuel wait partway through a prefix copy keeps both buffers live.
/// Cancelling refunds the replacement and preserves work already charged.
#[test]
fn trim_copy_wait() {
    let host = Provider::default();
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(256));
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    let units = [0xd800; 257];
    let name = {
        let mut setup = budget.host_setup();
        finish(heap.reserve(&host, setup.budget(), 1, 1 << 20)).unwrap();
        heap.intern(&host, setup.budget(), &units).unwrap()
    };
    budget.start_execution();
    let old = budget.used(Resource::MemoryBytes);
    {
        let mut task = pin!(heap.trim(&host, &mut budget));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(task.as_mut().poll(&mut cx).is_pending());
        assert_eq!(host.live.load(Relaxed), 3);
        host.cancelled.store(true, Relaxed);
        assert_eq!(task.poll(&mut cx), Poll::Ready(Err(Fault::Cancelled)));
    }
    assert_eq!(host.live.load(Relaxed), 2);
    assert_eq!(heap.string(name).unwrap(), units);
    assert_eq!(budget.used(Resource::MemoryBytes), old);
    assert_eq!(budget.used(Resource::Fuel), 256);
}
