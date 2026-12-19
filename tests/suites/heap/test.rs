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

use jillclimb_disposal::{Action, List, Mode, Stack};
use jillclimb_duration::Duration;
use jillclimb_heap::{
    ActiveIterator, GeneratorState, Heap, HeapHost, HeapSlot, Integrity, JointItem, JointIterator,
    JointKind, ObjectKind, PrivateBinding, PrivateElement, PrivateSet, ProxyKind, ProxySlots,
    ZipMode,
};
use jillclimb_heap_record::{KeyRole, Record};
use jillclimb_intrinsic::{Builtin, FunctionMethod, Intrinsic, IteratorField, WellKnownSymbol};
use jillclimb_iterator_state::{BufferKind, Buffered, Cursor, Operation, State};
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_property::{Change, Descriptor, Kind, Partial};
use jillclimb_snapshot::{
    Atom, Checkpoint, Decoder, Encoder, Reader, SnapshotError, SnapshotRecordError, Writer,
};
use jillclimb_temporal::{Calendar, Date, Instant, Slots, Temporal, Zone};
use jillclimb_value::{BigIntId, ObjectId, ParameterId, PropertyKey, StringId, Value};

#[derive(Default)]
struct Provider {
    slots: Mutex<Request>,
    units: Mutex<Request>,
    live: Arc<AtomicUsize>,
    cancelled: Arc<AtomicBool>,
    cancel_on_write: Arc<AtomicBool>,
    short_read: Arc<AtomicUsize>,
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
            items: vec![initial; n],
            live: Arc::clone(&self.live),
            cancelled: Arc::clone(&self.cancelled),
            cancel_on_write: Arc::clone(&self.cancel_on_write),
            short_read: Arc::clone(&self.short_read),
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
        self.supply(request, count, HeapSlot::default()).await
    }
    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        let request = *self.units.lock().unwrap();
        self.supply(request, count, 0xffff).await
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
    items: Vec<T>,
    live: Arc<AtomicUsize>,
    cancelled: Arc<AtomicBool>,
    cancel_on_write: Arc<AtomicBool>,
    short_read: Arc<AtomicUsize>,
}

impl<T> AsRef<[T]> for Buffer<T> {
    fn as_ref(&self) -> &[T] {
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

impl<T> AsMut<[T]> for Buffer<T> {
    fn as_mut(&mut self) -> &mut [T] {
        if self.cancel_on_write.swap(false, Relaxed) {
            self.cancelled.store(true, Relaxed);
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
    budget: Budget,
    heap: Heap<Provider>,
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
            .map_parameter(&host, &mut budget, object, name, 1)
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
        Intrinsic::Intl,
    ] {
        let id = heap.intrinsic(name).unwrap();
        let original = heap.kind(id).unwrap();
        for replacement in [other, ObjectKind::Ordinary] {
            heap.set_kind(id, replacement).unwrap();
            assert!(matches!(
                heap.check_realm(&mut input),
                Err(SnapshotError::Invalid)
            ));
        }
        heap.set_kind(id, original).unwrap();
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
            let host = Provider::default();
            let mut budget = Budget::new(&policy);
            let mut heap = Heap::new();
            let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
            finish(heap.reserve(&host, &mut budget, roots + 4, text.len())).unwrap();
            heap.initialize_roots(&host, &mut budget).unwrap();
            let name = heap.intern_str(&host, &mut budget, text).unwrap();
            let fallback = if registered {
                heap.registered_symbol(&host, &mut budget, name).unwrap()
            } else {
                heap.create_symbol(&host, &mut budget, Some(name)).unwrap()
            };
            if extra {
                heap.create_symbol(&host, &mut budget, Some(name)).unwrap();
            }
            let kind = ObjectKind::Intl { fallback };
            let object = heap.create_object(&host, &mut budget, kind, None).unwrap();
            if install {
                heap.install_intrinsic(Intrinsic::Intl, object).unwrap();
            }
            let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
            drop(heap);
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

/// Ordinary heap paths must never skip traps. Revocation preserves
/// callability and clears both private references in a single transition.
#[test]
fn proxy_revocation() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 6, 1)).unwrap();
        let f = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call));
        let target = heap.create_object(&host, &mut budget, f, None).unwrap();
        let handler = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let active = ObjectKind::Proxy {
            kind: ProxyKind::Function,
            slots: Some(ProxySlots { target, handler }),
        };
        let proxy = heap
            .create_object(&host, &mut budget, active, None)
            .unwrap();
        let linked = ObjectKind::ProxyRevoker(Some(proxy));
        let revoker = heap
            .create_object(&host, &mut budget, linked, None)
            .unwrap();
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
        host.cancel_on_write.store(true, Relaxed);
        let mut interrupted = Budget::new(&policy);
        assert!(matches!(
            heap.revoke_proxy(&host, &mut interrupted, revoker),
            Err(Fault::Cancelled)
        ));
        assert_eq!(heap.kind(proxy).unwrap(), active);
        assert_eq!(heap.kind(revoker).unwrap(), linked);
        host.cancelled.store(false, Relaxed);
        assert_eq!(interrupted.check(&host), Err(Fault::Cancelled));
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
        let target = heap.create_object(&host, &mut budget, wrong, None).unwrap();
        assert_eq!(
            heap.revoke_proxy(&host, &mut budget, target),
            Err(Fault::InvalidState)
        );
        assert_eq!(heap.kind(target).unwrap(), wrong);
        assert_eq!(heap.symbol(symbol).unwrap(), None);

        heap.set_kind(target, ObjectKind::Ordinary).unwrap();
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
        let proxy = heap
            .create_object(&host, &mut budget, active, None)
            .unwrap();
        let linked = ObjectKind::ProxyRevoker(Some(proxy));
        let revoker = heap
            .create_object(&host, &mut budget, linked, None)
            .unwrap();
        for (first, second) in [
            (active, ObjectKind::Ordinary),
            (active, ObjectKind::ProxyRevoker(Some(other))),
            (ObjectKind::Ordinary, linked),
            (revoked, linked),
        ] {
            heap.set_kind(proxy, first).unwrap();
            heap.set_kind(revoker, second).unwrap();
            assert_eq!(
                heap.revoke_proxy(&host, &mut budget, revoker),
                Err(Fault::InvalidState)
            );
            assert_eq!(heap.kind(proxy).unwrap(), first);
            assert_eq!(heap.kind(revoker).unwrap(), second);
            assert_eq!(heap.kind(other).unwrap(), active);
        }

        heap.set_kind(proxy, active).unwrap();
        heap.set_kind(revoker, linked).unwrap();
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

/// Proxy validation requires an external verifier. A cleared pair still
/// requires both adjacent records, even when its two-way link is gone.
#[test]
fn proxy_snapshot_links() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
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
        let proxy = heap
            .create_object(&host, &mut budget, active, None)
            .unwrap();
        let linked = ObjectKind::ProxyRevoker(Some(proxy));
        let revoker = heap
            .create_object(&host, &mut budget, linked, None)
            .unwrap();
        let revoked = ObjectKind::Proxy { kind, slots: None };
        let cleared = ObjectKind::ProxyRevoker(None);
        let ordinary = ObjectKind::Ordinary;
        for (before, first, second, validate) in [
            (ordinary, active, linked, false),
            (ordinary, revoked, cleared, false),
            (ordinary, active, cleared, true),
            (ordinary, revoked, linked, true),
            (ordinary, revoked, ordinary, true),
            (ordinary, ordinary, cleared, true),
            (ordinary, ordinary, revoked, true),
            (cleared, ordinary, ordinary, true),
        ] {
            heap.set_kind(target, before).unwrap();
            heap.set_kind(proxy, first).unwrap();
            heap.set_kind(revoker, second).unwrap();
            let (mut records, checkpoint) = Packet::capture(&host, &budget, &heap);
            let (mut input, mut resumed) =
                Decoder::new(&host, &mut records, &checkpoint, &policy, 1).unwrap();
            let result = if validate {
                finish(Heap::stage_snapshot(
                    &host,
                    &mut resumed,
                    &mut input,
                    |kind| Ok(matches!(kind, ObjectKind::Proxy { .. })),
                ))
            } else {
                finish(Heap::read_snapshot(&host, &mut resumed, &mut input))
            };
            let expected = if validate {
                SnapshotError::Record(SnapshotRecordError::Reference)
            } else {
                SnapshotError::Invalid
            };
            assert_eq!(result.err(), Some(expected));
            assert_eq!(resumed.used(Resource::MemoryBytes), 0);
        }

        // Shorten the target and handler views or the cleared revoker view,
        // then the preceding proxy view. Retry the original image last.
        heap.set_kind(target, ordinary).unwrap();
        for (first, second, reads) in [(active, linked, 3), (revoked, cleared, 2)] {
            heap.set_kind(proxy, first).unwrap();
            heap.set_kind(revoker, second).unwrap();
            let (records, checkpoint) = Packet::capture(&host, &budget, &heap);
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
    let proxy = heap
        .create_object(
            &host,
            &mut budget,
            ObjectKind::Proxy {
                kind: ProxyKind::Object,
                slots: Some(ProxySlots {
                    target,
                    handler: target,
                }),
            },
            None,
        )
        .unwrap();
    let revoker = heap
        .create_object(
            &host,
            &mut budget,
            ObjectKind::ProxyRevoker(Some(proxy)),
            None,
        )
        .unwrap();
    let name = jillclimb_value::PrivateId::new(1).unwrap();
    let field = jillclimb_heap::PrivateElement::Field(Value::Object(proxy));
    assert!(
        heap.add_private(&host, &mut budget, proxy, name, field)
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
    let host = Provider::default();
    let policy = Policy::permissive();
    let mut original = Budget::new(&policy);
    original
        .charge(
            &host,
            Resource::MemoryBytes,
            records.len() * size_of::<HeapSlot>() + size_of_val(units),
        )
        .unwrap();
    let mut data = Packet::default();
    let mut out = Encoder::new(&host, &mut data, &original, 1).unwrap();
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
    let mut stream = data.clone();
    let (mut input, mut budget) =
        Decoder::new(&host, &mut stream, &checkpoint, &policy, 1).unwrap();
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
    let mut good = History::matched::<()>(Subject::String(text), 9, range).unwrap();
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
        &image(History::matched::<()>(wrong, 9, range).unwrap()),
        &units,
        false,
    );
    for capture in [0, 1, 7, 9, 12] {
        let invalid = History::matched::<()>(Subject::String(text), 12, |n| {
            if n == capture { Some(4..5) } else { range(n) }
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

/// History, lastIndex, iterator completion and new result identities change
/// together. Refusing the final destination or cancelling its host view
/// must leave the entire serialized heap intact.
#[test]
fn regexp_history_publication() {
    use jillclimb_intrinsic::RegExpMethod;
    use jillclimb_regexp_record::{History, Subject};

    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 10;
        finish(heap.reserve(&host, &mut budget, slots, 16)).unwrap();
        heap.initialize_roots(&host, &mut budget).unwrap();
        let kind = ObjectKind::Builtin(Builtin::RegExp(RegExpMethod::Constructor));
        let ctor = heap.create_object(&host, &mut budget, kind, None).unwrap();
        heap.install_intrinsic(Intrinsic::RegExp, ctor).unwrap();
        heap.initialize_regexp(&host, &mut budget).unwrap();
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
        let kind = ObjectKind::RegExpStringIterator {
            regexp,
            input,
            global: false,
            unicode: true,
            done: false,
        };
        let iter = heap.create_object(&host, &mut budget, kind, None).unwrap();
        let before = Packet::capture(&host, &budget, &heap).0;
        let history = History::matched::<()>(Subject::String(input), 1, |_| Some(0..2)).unwrap();
        let write = Some((regexp, key, Value::Number(2.0)));

        for target in [regexp, ObjectId::new(ctor.index() + 1), iter] {
            let mut batch = heap.batch();
            let pending = batch
                .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
                .unwrap();
            host.cancel_on_write.store(target == iter, Relaxed);
            let mut attempt = Budget::new(&policy);
            let result =
                batch.commit_regexp(&host, &mut attempt, Some(&history), write, Some(target));
            if target == iter {
                assert_eq!(result, Err(Fault::Cancelled));
                host.cancelled.store(false, Relaxed);
                assert_eq!(attempt.check(&host), Err(Fault::Cancelled));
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
        vec![head(), append(0, Value::BigInt(BigIntId::new(0)))],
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
        object(ObjectKind::HostFunction(None)),
        Record::Resource {
            root,
            action: Action::Defer(method),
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
        action: Action::Defer(method),
    };
    check_image(&records, &[], false);
    for action in [
        Action::Defer(root),
        Action::Use {
            method,
            receiver: future,
            fallback: false,
        },
        Action::Adopt {
            realm: jillclimb_value::RealmId::new(1),
            method,
            value: Value::Null,
        },
        Action::Adopt {
            realm: jillclimb_value::RealmId::PRIMARY,
            method,
            value: Value::Object(future),
        },
        Action::Adopt {
            realm: jillclimb_value::RealmId::PRIMARY,
            method,
            value: Value::String(StringId::new(1)),
        },
        Action::Adopt {
            realm: jillclimb_value::RealmId::PRIMARY,
            method,
            value: Value::BigInt(BigIntId::new(1)),
        },
    ] {
        records[3] = Record::Resource { root, action };
        check_image(&records, &[], false);
    }
    for action in [
        Action::Use {
            method,
            receiver: moved,
            fallback: true,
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

/// A transferred list keeps its identity, active owner, callbacks and values.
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
        .create_object(&host, &mut budget, ObjectKind::HostFunction(None), None)
        .unwrap();
    let mut owners = vec![root];
    let actions = [
        Action::Use {
            method,
            receiver: root,
            fallback: true,
        },
        Action::Adopt {
            realm: jillclimb_value::RealmId::PRIMARY,
            method,
            value: Value::Object(root),
        },
        Action::Empty,
    ];
    for action in actions {
        finish(heap.add_resource(&host, &mut budget, root, action)).unwrap();
        let (_, list) = heap.disposable_stack(root).unwrap().unwrap();
        let mut batch = heap.batch();
        let id = batch
            .create_object(
                &host,
                &mut budget,
                ObjectKind::DisposableStack(Stack::Moved(root)),
                None,
            )
            .unwrap();
        batch
            .commit_kind(
                &host,
                &mut budget,
                root,
                ObjectKind::DisposableStack(Stack::Original(list.transferred(id))),
            )
            .unwrap();
        owners.push(id);
    }
    let (mut image, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) =
        Decoder::new(&host, &mut image, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    for &id in &owners {
        let (first, list) = restored.disposable_stack(id).unwrap().unwrap();
        assert_eq!(heap.disposable_stack(id).unwrap(), Some((first, list)));
        assert_eq!(first, root);
        assert_eq!(list.owner(root), owners.last().copied());
        let mut next = list.head();
        for action in actions.iter().rev() {
            let key = next.unwrap();
            assert_eq!(
                restored.kind(ObjectId::new(key.index())),
                Err(Fault::InvalidState)
            );
            assert_eq!(restored.resource(method, key), Err(Fault::InvalidState));
            let (capture, previous) = restored.resource(root, key).unwrap();
            assert_eq!(capture, *action);
            next = previous;
        }
        assert_eq!(next, None);
    }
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
        let memory = budget.used(Resource::MemoryBytes);
        for request in [
            Request::Refuse,
            Request::Short,
            Request::Long,
            Request::Delay,
        ] {
            *host.slots.lock().unwrap() = request;
            {
                let mut task = pin!(heap.add_resource(&host, &mut budget, root, Action::Empty));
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
        finish(heap.add_resource(&host, &mut budget, root, Action::Empty)).unwrap();
        let retained = heap.kind(root).unwrap();
        let memory = budget.used(Resource::MemoryBytes);
        *host.slots.lock().unwrap() = Request::Delay;
        {
            let mut task = pin!(heap.add_resource(&host, &mut budget, root, Action::Empty));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(task.as_mut().poll(&mut cx).is_pending());
            host.cancelled.store(true, Relaxed);
            assert_eq!(task.poll(&mut cx), Poll::Ready(Err(Fault::Cancelled)));
        }
        assert_eq!(heap.kind(root).unwrap(), retained);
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

/// Nested bindings preserve object aliases, the exact receiver and private
/// argument order across a snapshot. No private slot becomes a guest object.
#[test]
fn restored_bound_function() {
    let host = Provider::default();
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 7, 0)).unwrap();
    let kind = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call));
    let target = heap.create_object(&host, &mut budget, kind, None).unwrap();
    let receiver = Value::Number(-0.0);
    let args = [Value::Object(target), Value::Null];
    let first = heap
        .create_bound_function(&host, &mut budget, target, None, receiver, &args)
        .unwrap();
    let outer = heap
        .create_bound_function(&host, &mut budget, first, None, Value::Object(first), &[])
        .unwrap();
    let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) = Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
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
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 3, 0)).unwrap();
        let fresh = ObjectKind::Collator {
            options,
            bound: None,
        };
        let collator = heap.create_object(&host, &mut budget, fresh, None).unwrap();
        let other = heap.create_object(&host, &mut budget, fresh, None).unwrap();
        let callable = ObjectKind::FormatFunction(collator);
        let function = heap
            .create_object(&host, &mut budget, callable, None)
            .unwrap();
        let cached = ObjectKind::Collator {
            options,
            bound: Some(function),
        };
        heap.set_kind(collator, cached).unwrap();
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
            .create_object(&host, &mut budget, callable, None)
            .unwrap();
        let cached = ObjectKind::DateTimeFormat {
            locale,
            options,
            bound: Some(function),
        };
        heap.set_kind(formatter, cached).unwrap();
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
    use jillclimb_call::{BuiltinStep, Call, CallStep, WorkStep};
    use jillclimb_list_format::{Output, render, resolved};
    let format = jillclimb_list_style::Format::default();
    match op {
        ListOp::Locale => {
            let call = Call {
                args: &[tag],
                receiver: Value::Null,
                new_target: None,
            };
            let result =
                pin!(resume.resume(host, budget, heap, call, tags, Ok(Value::Undefined))).await?;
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
        let object = heap.create_object(&host, &mut budget, kind, None).unwrap();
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
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut live, 6, 22)).unwrap();
        let source = heap.intern_str(&host, &mut live, "a+").unwrap();
        let flags = heap.intern_str(&host, &mut live, "yg").unwrap();
        let key = heap.intern_str(&host, &mut live, name).unwrap();
        let object = heap
            .create_object(
                &host,
                &mut live,
                ObjectKind::RegExp {
                    source,
                    flags,
                    legacy: true,
                },
                None,
            )
            .unwrap();
        let descriptor = Descriptor {
            configurable,
            enumerable,
            kind: Kind::Data {
                writable,
                value: Value::Object(object),
            },
        };
        assert!(
            heap.define(
                &host,
                &mut live,
                object,
                PropertyKey::String(key),
                descriptor.into()
            )
            .unwrap()
        );
        let (records, checkpoint) = Packet::capture(&host, &live, &heap);
        drop(heap);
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
        let kind = ObjectKind::RegExpStringIterator {
            regexp,
            input,
            global: !done,
            unicode: true,
            done,
        };
        heap.create_object(&host, &mut budget, kind, None).unwrap();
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
            next,
        }));
        check_image(
            &[
                method(),
                owner(pause, kind, 1),
                item(live),
                object(ObjectKind::Ordinary),
            ],
            &[],
            valid,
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
                padding: Value::BigInt(BigIntId::new(0)),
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
            Record::BoundArgument(Value::BigInt(BigIntId::new(u32::MAX))),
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
        vec![Record::Object {
            realm: jillclimb_value::RealmId::PRIMARY,
            kind: ObjectKind::Date(1.5),
            prototype: None,
            extensible: true,
        }],
    ] {
        check_image(&records, &[], false);
    }
}

/// Neither boxed integers nor primitive property values can be restored
/// into a standalone heap without an integer store.
#[test]
fn missing_bigint_store() {
    for number in [0, 1, u32::MAX] {
        let id = BigIntId::new(number);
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
    let id = BigIntId::new(5);
    let object = heap
        .create_object(&host, &mut budget, ObjectKind::BigInt(id), None)
        .unwrap();
    let (data, checkpoint) = Packet::capture(&host, &budget, &heap);
    for accepted in [Some(BigIntId::new(4)), None, Some(id)] {
        let mut stream = data.clone();
        let (mut input, mut budget) =
            Decoder::new(&host, &mut stream, &checkpoint, &policy, 1).unwrap();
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
            value: Some(Value::Number(17.0)),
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
        finish(heap.reserve(&host, &mut budget, 6, 0)).unwrap();
        let site = jillclimb_heap::TemplateSite {
            program: 3,
            target: 5,
        };
        let kind = ObjectKind::Array {
            length: 1,
            writable: false,
        };
        let mut batch = heap.batch();
        let object = batch.create_object(&host, &mut budget, kind, None).unwrap();
        assert_eq!(
            finish(batch.commit_template(&host, &mut budget, site, object)),
            Err(Fault::InvalidState)
        );
        assert_eq!(heap.kind(object), Err(Fault::InvalidState));
        assert_eq!(finish(heap.template(&host, &mut budget, site)), Ok(None));
        let mut batch = heap.batch();
        let array = batch.create_object(&host, &mut budget, kind, None).unwrap();
        batch.prevent_extensions(&host, &mut budget, array).unwrap();
        finish(batch.commit_template(&host, &mut budget, site, array)).unwrap();
        let mut batch = heap.batch();
        let other = batch.create_object(&host, &mut budget, kind, None).unwrap();
        batch.prevent_extensions(&host, &mut budget, other).unwrap();
        assert_eq!(
            finish(batch.commit_template(&host, &mut budget, site, other)),
            Err(Fault::InvalidState)
        );
        assert_eq!(heap.kind(other), Err(Fault::InvalidState));
        assert_eq!(
            finish(heap.template(&host, &mut budget, site)),
            Ok(Some(array))
        );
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
        let mut restricted = policy;
        restricted.set(Resource::Fuel, Limit::Finite(0));
        assert_eq!(
            finish(heap.template(&host, &mut Budget::new(&restricted), site)),
            Err(Fault::Exhausted(Resource::Fuel))
        );
        host.cancelled.store(true, Relaxed);
        assert_eq!(
            finish(heap.template(&host, &mut budget, site)),
            Err(Fault::Cancelled)
        );
    }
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
        assert_eq!(batch.set_home(first, home), Err(Fault::InvalidState));
        let second = batch.create_object(&host, &mut budget, kind, None).unwrap();
        assert_eq!(batch.set_home(second, second), Err(Fault::InvalidState));
        batch.set_home(second, home).unwrap();
        assert_eq!(batch.set_home(second, first), Err(Fault::InvalidState));
        assert_eq!(batch.home(second), Ok(Some(home)));
        drop(batch);
        assert_eq!(heap.home(first), Ok(None));
        assert_eq!(heap.home(second), Err(Fault::InvalidState));
        let mut batch = heap.batch();
        let reused = batch.create_object(&host, &mut budget, kind, None).unwrap();
        assert_eq!(reused, second);
        batch.set_home(reused, first).unwrap();
        batch.commit();
        assert_eq!(heap.home(reused), Ok(Some(first)));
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
            .create_object(&host, &mut budget, ObjectKind::Date(0.), None)
            .unwrap();
        let function = |home| ObjectKind::Function {
            program: 0,
            function: 0,
            environment: 0,
            home: Some(home),
        };
        let method = heap
            .create_object(&host, &mut budget, function(home), None)
            .unwrap();
        let later = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        for id in [home, other, method, later, ObjectId::new(u32::MAX)] {
            heap.set_kind(method, function(id)).unwrap();
            let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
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
    heap.initialize_roots(&host, &mut inspection).unwrap();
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
        CommitSetKind,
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
            Write::CommitSetKind,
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
                Write::CommitSetKind => heap
                    .batch()
                    .commit_set_kind(
                        &host,
                        &mut budget,
                        (owner, key, Value::Object(other)),
                        other,
                        ObjectKind::Error,
                    )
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
        let mut batch = heap.batch().globals().unwrap();
        assert!(batch.stage_global_var(&host, &mut budget, y).unwrap());
        assert_eq!(
            batch.stage_global_var(&host, &mut budget, z),
            Err(Fault::Capacity)
        );
        assert!(
            batch
                .own(&host, &mut budget, global, new)
                .unwrap()
                .is_none()
        );
    }
    assert!(heap.own(&host, &mut budget, global, new).unwrap().is_none());
    let mut batch = heap.batch().globals().unwrap();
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
    let mut batch = heap.batch().globals().unwrap();
    assert!(batch.stage_global_var(&host, &mut budget, x).unwrap());
    assert!(!batch.stage_global_var(&host, &mut budget, z).unwrap());
}

/// Replacing a configurable global accessor preserves key order. The write
/// disappears on rollback, including cancellation during the final host view.
#[test]
fn global_functions() {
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
        let [a, b, c] = [97, 98, 99].map(|unit| heap.intern(&host, &mut budget, &[unit]).unwrap());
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
        let mut batch = heap.batch().globals().unwrap();
        assert!(batch.stage_eval_var(&host, &mut budget, b).unwrap());
        batch.commit(&host, &mut budget).unwrap();

        let mut interrupted = Budget::new(&policy);
        let mut batch = heap.batch().globals().unwrap();
        assert!(
            batch
                .stage_global_function(&host, &mut interrupted, a, false)
                .unwrap()
        );
        assert!(
            batch
                .stage_global_function(&host, &mut interrupted, c, true)
                .unwrap()
        );
        assert!(matches!(
            batch.create_symbol(&host, &mut interrupted, None),
            Err(Fault::Capacity)
        ));
        host.cancel_on_write.store(true, Relaxed);
        assert_eq!(batch.commit(&host, &mut interrupted), Err(Fault::Cancelled));
        host.cancelled.store(false, Relaxed);
        assert_eq!(interrupted.used(Resource::MemoryBytes), 0);
        assert!(matches!(
            heap.own(&host, &mut budget, global, key)
                .unwrap()
                .unwrap()
                .kind,
            Kind::Accessor { .. }
        ));
        assert!(
            heap.own(&host, &mut budget, global, PropertyKey::String(c))
                .unwrap()
                .is_none()
        );
        let mut batch = heap.batch().globals().unwrap();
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
    let mut batch = heap.batch().globals().unwrap();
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
    let id = heap.create_object(&host, &mut budget, kind, None).unwrap();
    let mut batch = heap.batch();
    let result = batch
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    host.cancelled.store(true, Relaxed);
    assert_eq!(
        batch.commit_kind(
            &host,
            &mut budget,
            id,
            ObjectKind::StringIterator { string, index: 1 }
        ),
        Err(Fault::Cancelled)
    );
    assert_eq!(heap.kind(id), Ok(kind));
    assert_eq!(heap.kind(result), Err(Fault::InvalidState));
}

/// Both destinations and the new data value must be live, and a nested
/// batch cannot mutate either destination outside its enclosing batch.
#[test]
fn batch_property_and_kind() {
    let host = Provider::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    finish(heap.reserve(&host, &mut budget, 6, 9)).unwrap();
    let owner = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let target = heap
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
    let stale = ObjectId::new(u32::MAX);
    for (property, object, value) in [
        (stale, target, Value::Undefined),
        (owner, stale, Value::Undefined),
        (owner, target, Value::Object(stale)),
    ] {
        let mut batch = heap.batch();
        let result = batch
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        assert_eq!(
            batch.commit_set_kind(
                &host,
                &mut budget,
                (property, key, value),
                object,
                ObjectKind::Error
            ),
            Err(Fault::InvalidState)
        );
        assert_eq!(heap.kind(result), Err(Fault::InvalidState));
    }
    let mut batch = heap.batch();
    let result = batch
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let write = (owner, key, Value::Object(result));
    assert_eq!(
        batch
            .batch()
            .commit_set_kind(&host, &mut budget, write, target, ObjectKind::Error),
        Err(Fault::InvalidState)
    );
    let before = batch.own(&host, &mut budget, owner, key).unwrap().unwrap();
    assert!(matches!(
        before.kind,
        Kind::Data {
            value: Value::Null,
            ..
        }
    ));
    assert_eq!(batch.kind(target), Ok(ObjectKind::Ordinary));
    batch
        .commit_set_kind(&host, &mut budget, write, target, ObjectKind::Error)
        .unwrap();
    let after = heap.own(&host, &mut budget, owner, key).unwrap().unwrap();
    assert!(matches!(after.kind, Kind::Data { value: Value::Object(id), .. } if id == result));
    assert_eq!(heap.kind(target), Ok(ObjectKind::Error));
    assert_eq!(heap.kind(result), Ok(ObjectKind::Ordinary));
}

/// A pair of writes cannot also update an aliased parameter cell. Failure
/// must leave both the parameter and the arguments object intact.
#[test]
fn reject_mapped_batch_pair() {
    let mut m = Mapped::new();
    assert_eq!(
        m.heap.batch().commit_set_kind(
            &m.host,
            &mut m.budget,
            (m.object, m.key, Value::Number(42.0)),
            m.object,
            ObjectKind::Ordinary,
        ),
        Err(Fault::InvalidState)
    );
    assert_eq!(m.data(), Value::Null);
    assert_eq!(m.heap.parameter(m.cell).unwrap(), Value::Null);
    assert!(matches!(
        m.heap.kind(m.object),
        Ok(ObjectKind::Arguments { mapped: true })
    ));
}

/// Dropping a prepared update rolls back the new records. Publishing
/// moves the rollback point and protects those records until batch drop.
#[test]
fn prepared_kind() {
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
        {
            let final_write = batch
                .prepare_kind(&host, &mut budget, owner, ObjectKind::Error)
                .unwrap();
            if publish {
                final_write();
            }
        }
        if publish {
            assert_eq!(
                batch.set_kind(value, ObjectKind::Error),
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

/// Preparation retains an enclosing batch's write floor and rechecks
/// cancellation after acquiring the final mutable storage view.
#[test]
fn interrupted_preparation() {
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
            .prepare_kind(&host, &mut budget, owner, ObjectKind::Error),
        Err(Fault::InvalidState)
    ));
    host.cancel_on_write.store(true, Relaxed);
    assert!(matches!(
        batch.prepare_kind(&host, &mut budget, owner, ObjectKind::Error),
        Err(Fault::Cancelled)
    ));
    drop(batch);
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
            change: Change::Data {
                value,
                writable: Some(false)
            },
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
                change: Change::Accessor {
                    get: Some(None),
                    set: None
                },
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
        change: Change::Accessor {
            get: Some(None),
            set: None
        },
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
    let PropertyKey::String(name) = m.key else {
        panic!("expected index")
    };
    assert_eq!(
        m.heap
            .map_parameter(&m.host, &mut m.budget, m.object, name, 1),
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

/// Neither addition nor mutation can survive a cancelled host view.
#[test]
fn cancel_private_elements() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        finish(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
        let object = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let name = jillclimb_value::PrivateId::new(1).unwrap();
        let element = jillclimb_heap::PrivateElement::Field(Value::Null);
        assert_eq!(
            heap.add_private(&host, &mut budget, object, name, element),
            Err(Fault::Capacity)
        );
        finish(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
        let mut attempt = Budget::new(&policy);
        host.cancel_on_write.store(true, Relaxed);
        assert_eq!(
            heap.add_private(&host, &mut attempt, object, name, element),
            Err(Fault::Cancelled)
        );
        host.cancelled.store(false, Relaxed);
        assert_eq!(attempt.check(&host), Err(Fault::Cancelled));
        assert_eq!(heap.private(&host, &mut budget, object, name), Ok(None));
        assert_eq!(heap.slot_count(), Ok(1));
        assert!(
            heap.add_private(&host, &mut budget, object, name, element)
                .unwrap()
        );
        assert_eq!(
            heap.batch()
                .set_private(&host, &mut budget, object, name, Value::Undefined),
            Err(Fault::InvalidState)
        );
        let mut attempt = Budget::new(&policy);
        host.cancel_on_write.store(true, Relaxed);
        assert_eq!(
            heap.set_private(&host, &mut attempt, object, name, Value::Undefined),
            Err(Fault::Cancelled)
        );
        host.cancelled.store(false, Relaxed);
        assert_eq!(attempt.check(&host), Err(Fault::Cancelled));
        assert_eq!(
            heap.private(&host, &mut budget, object, name),
            Ok(Some(element))
        );
        assert_eq!(
            heap.set_private(&host, &mut budget, object, name, Value::Undefined),
            Ok(jillclimb_heap::PrivateSet::Written)
        );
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

/// Keep only overlapping slices, with a gap and reversed physical
/// order. All live spellings survive relocation, interning and restore.
#[test]
fn collect_shared_string_views() {
    use jillclimb_gc::{Gc, GcSlot, Space};

    let host = Provider::default();
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    let units = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
    finish(heap.reserve(&host, &mut budget, 5, units.len())).unwrap();
    let source = heap.intern(&host, &mut budget, &units).unwrap();
    let ranges = [8..11, 1..4, 3..6, 0..0];
    let views = ranges
        .clone()
        .map(|range| finish(heap.intern_slice(&host, &mut budget, source, range)).unwrap());
    let mut scratch = [GcSlot::default(); 5];
    let mut gc = Gc::new(&mut scratch, [5, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
    heap.gc_roots(&mut gc).unwrap();
    for view in views {
        gc.string(view).unwrap();
    }
    while let Some((space, id)) = gc.pop().unwrap() {
        assert!(space == Space::Heap);
        heap.gc_visit(id, &mut gc).unwrap();
    }
    gc.plan().unwrap();
    heap.gc_compact(&mut gc, &mut budget).unwrap();
    assert_eq!(heap.slot_count(), Ok(4));
    let (mut data, checkpoint) = Packet::capture(&host, &budget, &heap);
    let (mut input, mut resumed) = Decoder::new(&host, &mut data, &checkpoint, &policy, 1).unwrap();
    let restored = finish(Heap::read_snapshot(&host, &mut resumed, &mut input)).unwrap();
    input.finish().unwrap();
    for (view, range) in views.into_iter().zip(ranges) {
        let id = gc.string(view).unwrap();
        let text = &units[range];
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
        let mut attempt = Budget::new(&policy);
        host.cancel_on_write.store(true, Relaxed);
        assert_eq!(
            finish(heap.intern_slice(&host, &mut attempt, source, 1..4)),
            Err(Fault::Cancelled)
        );
        host.cancelled.store(false, Relaxed);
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
        let mut attempt = Budget::new(&policy);
        assert_eq!(
            heap.write_string(&host, &mut attempt, Some(id), 1, |_, suffix, _| {
                suffix[0] = 0xdc00;
                host.cancel_on_write.store(true, Relaxed);
                Ok(1)
            }),
            Err(Fault::Cancelled)
        );
        host.cancelled.store(false, Relaxed);
        assert_eq!(attempt.check(&host), Err(Fault::Cancelled));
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
        assert_eq!(
            heap.write_string(&host, &mut attempt, Some(prefix), 257, |_, _, _| {
                panic!("partial initialization reached the writer")
            }),
            Err(Fault::Exhausted(Resource::Fuel))
        );
        assert_eq!(attempt.used(Resource::Fuel), 257);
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
            heap.create_duration(&host, &mut Budget::new(&policy), duration, None),
            Err(Fault::Cancelled)
        ));
        assert_eq!(heap.slot_count().unwrap(), 0);
        host.cancelled.store(false, Relaxed);
        let id = heap
            .create_duration(&host, &mut budget, duration, None)
            .unwrap();
        assert_eq!(heap.slot_count().unwrap(), 2);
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
        heap.set_export(&host, &mut budget, id, Value::Undefined)
            .unwrap();
        assert_eq!(
            heap.set_export(
                &host,
                &mut budget,
                id,
                Value::Object(ObjectId::new(u32::MAX))
            ),
            Err(Fault::InvalidState)
        );
        assert_eq!(heap.export(id).unwrap(), Some(Value::Undefined));
        heap.set_export(&host, &mut budget, id, Value::Null)
            .unwrap();
        host.cancel_on_write.store(true, Relaxed);
        assert_eq!(
            heap.set_export(&host, &mut budget, id, Value::Undefined),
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
        heap.set_export(&host, &mut budget, cell, Value::Object(right))
            .unwrap();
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
    heap.set_export(&host, &mut budget, cell, Value::Null)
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
    assert_eq!(
        heap.set_integrity(&host, &mut restricted, ns, Integrity::Sealed),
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
        heap.set_export(&host, &mut budget, cell, v).unwrap();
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
        let owner = heap
            .create_object(&host, &mut budget, kind(0, prototype), None)
            .unwrap();
        let method = heap
            .create_object(&host, &mut budget, kind(1, owner), None)
            .unwrap();
        let get = heap
            .create_object(&host, &mut budget, kind(2, owner), None)
            .unwrap();
        let set = heap
            .create_object(&host, &mut budget, kind(3, owner), None)
            .unwrap();
        let integer = BigIntId::new(77);
        let elements = [
            jillclimb_heap::PrivateElement::Field(Value::Null),
            jillclimb_heap::PrivateElement::Method(method),
            jillclimb_heap::PrivateElement::Accessor {
                get: Some(get),
                set: Some(set),
            },
            jillclimb_heap::PrivateElement::Field(Value::BigInt(integer)),
        ];
        for (n, element) in (1..).zip(elements) {
            assert!(
                heap.add_private(&host, &mut budget, owner, name(n), element)
                    .unwrap()
            );
        }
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
            Some((field + 5, Atom::U32(5))),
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
                    target.private_at(5),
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
    let suspended = |cursor, valid| image(State::Suspended(cursor), valid);
    let iterator = ObjectId::new(1);
    let method = ObjectId::new(2);
    let start = Cursor {
        iterator,
        next: Some(method),
        operation: Operation::FlatMap(method),
        count: 0.0,
        yielded: false,
    };
    let inner = |id, next| Operation::Inner {
        mapper: method,
        iterator: ObjectId::new(id),
        next: ObjectId::new(next),
    };
    let live = Cursor {
        operation: inner(4, 5),
        count: 1.0,
        yielded: true,
        ..start
    };
    suspended(start, true);
    suspended(live, true);
    for next in [None, Some(iterator)] {
        suspended(Cursor { next, ..start }, true);
        suspended(Cursor { next, ..live }, false);
    }
    for index in [0, 3, 5, u32::MAX] {
        let id = ObjectId::new(index);
        suspended(
            Cursor {
                iterator: id,
                ..start
            },
            false,
        );
        suspended(
            Cursor {
                next: Some(id),
                ..start
            },
            false,
        );
        suspended(
            Cursor {
                operation: Operation::Map(id),
                ..start
            },
            false,
        );
    }
    for operation in [
        inner(0, 2),
        inner(1, 4),
        inner(4, 6),
        Operation::FlatMap(method),
    ] {
        suspended(Cursor { operation, ..live }, false);
    }
    suspended(
        Cursor {
            operation: Operation::Filter(iterator),
            ..start
        },
        false,
    );
    suspended(
        Cursor {
            operation: inner(4, 5),
            ..start
        },
        false,
    );
    let last = 9_007_199_254_740_992.0;
    for count in [-0.0, -1.0, f64::NAN, 0.5, f64::NEG_INFINITY, last + 2.0] {
        suspended(Cursor { count, ..live }, false);
    }
    suspended(
        Cursor {
            count: last,
            ..live
        },
        true,
    );
    suspended(Cursor { count: 0.0, ..live }, false);
    for operation in [Operation::Take, Operation::Drop] {
        let start = Cursor { operation, ..start };
        suspended(
            Cursor {
                count: last - 1.0,
                ..start
            },
            true,
        );
        suspended(
            Cursor {
                count: f64::INFINITY,
                ..start
            },
            true,
        );
        suspended(
            Cursor {
                count: last,
                ..start
            },
            false,
        );
        let live = Cursor { operation, ..live };
        suspended(Cursor { count: 0.0, ..live }, true);
        suspended(
            Cursor {
                count: last - 1.0,
                ..live
            },
            false,
        );
        suspended(
            Cursor {
                count: last - 2.0,
                ..live
            },
            operation == Operation::Take,
        );
    }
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

/// An executing native frame has no serializable cursor.
#[test]
fn reject_executing_helper() {
    let host = Provider::default();
    let budget = Budget::new(&Policy::permissive());
    let mut data = Packet::default();
    let mut out = Encoder::new(&host, &mut data, &budget, 1).unwrap();
    assert!(matches!(
        State::Executing.write(&mut out),
        Err(SnapshotError::Invalid)
    ));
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
        let class = heap
            .create_object(&host, &mut budget, guest(0, prototype), None)
            .unwrap();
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
            let id = batch
                .create_object(&host, &mut budget, guest(function, home), None)
                .unwrap();
            captures.push(id);
            let element = match function {
                1 | 5 => PrivateElement::Accessor {
                    get: Some(id),
                    set: None,
                },
                3 => PrivateElement::Method(id),
                _ => PrivateElement::Accessor {
                    get: None,
                    set: Some(id),
                },
            };
            assert!(
                batch
                    .define_private_method(&host, &mut budget, class, name(key), element, is_static)
                    .unwrap()
            );
        }
        let start = heap.slot_count().unwrap();
        for owner in [class, receiver] {
            assert!(finish(heap.add_instance_methods(&host, &mut budget, class, owner)).unwrap());
        }
        let later = heap
            .create_object(&host, &mut budget, guest(6, prototype), None)
            .unwrap();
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
        let pair = PrivateElement::Accessor {
            get: Some(captures[0]),
            set: Some(captures[3]),
        };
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
                Ok(Some(pair))
            );
            assert_eq!(
                target.private(&host, &mut resumed, owner, name(3)),
                Ok(Some(PrivateElement::Method(captures[2])))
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
            Ok(Some(PrivateElement::Accessor {
                get: Some(captures[4]),
                set: Some(captures[1]),
            }))
        );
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
        let mut swapped = data.clone();
        for i in 0..5 {
            swapped.0.swap(first + i, second + i);
        }
        reject(swapped);
    }
}

/// Failed or suspended growth and fuel exhaustion partway through installation
/// publish no brands. A subsequent attempt with a fresh budget sees all methods.
#[test]
fn atomic_instance_methods() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Provider::default();
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        finish(heap.reserve(&host, &mut budget, 6, 0)).unwrap();
        let kind = |function| ObjectKind::Function {
            program: 0,
            function,
            environment: 0,
            home: None,
        };
        let mut constructors = heap.batch();
        let class = constructors
            .create_object(&host, &mut budget, kind(0), None)
            .unwrap();
        let target = constructors
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        constructors.set_home(class, target).unwrap();
        constructors.commit();
        let name = |n| jillclimb_value::PrivateId::new(n).unwrap();
        for index in 1..=2 {
            let mut batch = heap.batch();
            let method = batch
                .create_object(&host, &mut budget, kind(index), None)
                .unwrap();
            batch.set_home(method, target).unwrap();
            assert!(
                batch
                    .define_private_method(
                        &host,
                        &mut budget,
                        class,
                        name(index),
                        jillclimb_heap::PrivateElement::Method(method),
                        false
                    )
                    .unwrap()
            );
        }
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
            assert_eq!(host.live.load(Relaxed), 1);
            assert_eq!(budget.used(Resource::MemoryBytes), bytes);
            assert_eq!(heap.slot_count(), Ok(6));
        }
        *host.slots.lock().unwrap() = Request::Ready;
        finish(heap.reserve(&host, &mut budget, 2, 0)).unwrap();
        let mut limit = policy.clone();
        for fuel in 0..5 {
            limit.set(Resource::Fuel, Limit::Finite(fuel));
            let mut attempt = Budget::new(&limit);
            assert_eq!(
                finish(heap.add_instance_methods(&host, &mut attempt, class, target)),
                Err(Fault::Exhausted(Resource::Fuel))
            );
            assert_eq!(heap.slot_count(), Ok(6));
        }
        host.cancel_on_write.store(true, Relaxed);
        let mut attempt = Budget::new(&policy);
        assert_eq!(
            finish(heap.add_instance_methods(&host, &mut attempt, class, target)),
            Err(Fault::Cancelled)
        );
        host.cancelled.store(false, Relaxed);
        for n in [1, 2] {
            assert_eq!(heap.private(&host, &mut budget, target, name(n)), Ok(None));
        }
        assert!(finish(heap.add_instance_methods(&host, &mut budget, class, target)).unwrap());
        assert_eq!(heap.slot_count(), Ok(8));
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
        Value::BigInt(BigIntId::new(0)),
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
        finish(heap.reserve(&host, &mut budget, 3, 2)).unwrap();
        let id = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let text = heap.intern(&host, &mut budget, &[65, 66]).unwrap();
        let internal = heap
            .create_object(
                &host,
                &mut budget,
                ObjectKind::Await {
                    source: id,
                    peer: id,
                    rejected: false,
                    linked: false,
                    output: None,
                },
                None,
            )
            .unwrap();
        assert_eq!(heap.slot_count_compact(), Ok(3));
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
            heap.object_at_compact(3),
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
    {
        let mut batch = heap.batch();
        for i in 8..COUNT {
            batch.intern(&host, &mut budget, &spelling(i)).unwrap();
        }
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
    heap.gc_roots(&mut gc).unwrap();
    for &(id, _) in &kept {
        gc.string(id).unwrap();
    }
    while let Some((space, id)) = gc.pop().unwrap() {
        assert!(space == Space::Heap);
        heap.gc_visit(id, &mut gc).unwrap();
    }
    gc.plan().unwrap();
    heap.gc_compact(&mut gc, &mut budget).unwrap();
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
