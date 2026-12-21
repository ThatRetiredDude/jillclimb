//! Live view bounds and atomic publication across two metered stores.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::future::pending;
use std::pin::pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Waker};

use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_binary::ElementType;
use jillclimb_buffers::{BufferHost, BufferId, Buffers};
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{ArrayMethod, Intrinsic, TypedArrayMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Host, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_typed_array::Buffer;
use jillclimb_value::{ObjectId, PropertyKey, Value};
use jillclimb_view_access::Views;

#[derive(Default)]
struct Controller {
    checks: AtomicUsize,
    cancel_at: Mutex<Option<usize>>,
    suspend: AtomicBool,
}

impl Host for Controller {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        let check = self.checks.fetch_add(1, Relaxed) + 1;
        self.cancel_at.lock().unwrap().is_some_and(|at| check >= at)
    }
}

impl HeapHost for Controller {
    type HeapSlots = <Local as HeapHost>::HeapSlots;
    type StringUnits = <Local as HeapHost>::StringUnits;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
        Local.heap_slots(count).await
    }
    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        Local.string_units(count).await
    }
}

impl BufferHost for Controller {
    type BufferSlots = <Local as BufferHost>::BufferSlots;
    type BufferBytes = <Local as BufferHost>::BufferBytes;

    async fn buffer_slots(&self, count: usize) -> Result<Self::BufferSlots, Self::Error> {
        Local.buffer_slots(count).await
    }
    async fn buffer_bytes(&self, count: usize) -> Result<Self::BufferBytes, Self::Error> {
        Local.buffer_bytes(count).await
    }
}

impl BigIntHost for Controller {
    type BigIntBuffer = <Local as BigIntHost>::BigIntBuffer;

    async fn bigint_buffer(&self, count: usize) -> Result<Self::BigIntBuffer, Self::Error> {
        if self.suspend.load(Relaxed) {
            pending::<()>().await;
        }
        Local.bigint_buffer(count).await
    }
}

struct Realm {
    host: Controller,
    budget: OwnedBudget,
    heap: OwnedHeap<Controller>,
    buffers: Buffers<Controller>,
    integers: BigInts<Controller>,
    id: BufferId,
    source: ObjectId,
}

impl Realm {
    fn new(policy: &Policy, element: ElementType, length: Option<usize>) -> Self {
        let host = Controller::default();
        let mut budget = Budget::new(policy);
        let mut heap = Heap::new();
        let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 32;
        ready(heap.reserve(&host, &mut budget, slots, 64)).unwrap();
        heap.initialize_roots(&host, &mut budget).unwrap();
        for name in [
            Intrinsic::ObjectPrototype,
            Intrinsic::ArrayPrototype,
            Intrinsic::ArrayIteratorPrototype,
        ] {
            let object = heap
                .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
                .unwrap();
            heap.install_intrinsic(name, object).unwrap();
        }
        let mut buffers = Buffers::new();
        let shape = Buffer::new(8, Some(16)).unwrap();
        let prepared = ready(buffers.prepare(&host, &mut budget, shape)).unwrap();
        let buffer = ready(heap.publish_buffer(prepared.ready(), None, None)).unwrap();
        let ObjectKind::ArrayBuffer(id) = heap.kind(buffer).unwrap() else {
            unreachable!()
        };
        buffers
            .get_mut(&host, &mut budget, id)
            .unwrap()
            .1
            .fill(0xff);

        let source = ready(heap.create_buffer_alias(
            &host,
            &mut budget,
            &buffers,
            buffer,
            jillclimb_heap::BufferAlias::Elements {
                element,
                byte_offset: 0,
                length,
            },
            None,
        ))
        .unwrap()
        .unwrap();
        Self {
            host,
            budget,
            heap,
            buffers,
            integers: BigInts::new(),
            id,
            source,
        }
    }

    fn views(&mut self) -> Views<'_, Controller> {
        Views {
            host: &self.host,
            budget: &mut self.budget,
            heap: &mut self.heap,
            buffers: &mut self.buffers,
            integers: &mut self.integers,
        }
    }

    fn create(&mut self, method: TypedArrayMethod) -> BuiltinStep {
        let call = call(self.source);
        ready(jillclimb_typed_iterator::create(
            &mut self.views(),
            method,
            call,
        ))
        .unwrap()
    }

    fn step(&mut self, id: ObjectId) -> Result<BuiltinStep, Fault<TryReserveError>> {
        let call = call(id);
        if let Some(step) = ready(jillclimb_typed_iterator::next(&mut self.views(), call))? {
            return Ok(step);
        }
        let CallStep::Complete(done) = ready(jillclimb_array_iterator::begin(
            &self.host,
            &mut self.budget,
            &mut self.heap,
            ArrayMethod::Next,
            call,
        ))?
        else {
            panic!("unexpected getter");
        };
        Ok(done)
    }

    fn data(&mut self, id: ObjectId, name: &str) -> Value {
        let name: Vec<_> = name.encode_utf16().collect();
        let field = self
            .heap
            .lookup_units(&self.host, &mut self.budget, id, &name)
            .unwrap()
            .unwrap();
        let Kind::Data { value, .. } = field.kind else {
            panic!()
        };
        value
    }

    fn next(&mut self, iterator: ObjectId) -> Option<Value> {
        let id = object(self.step(iterator).unwrap());
        let done = self.data(id, "done");
        let value = self.data(id, "value");
        if done == Value::Boolean(true) {
            assert_eq!(value, Value::Undefined);
            None
        } else {
            assert_eq!(done, Value::Boolean(false));
            Some(value)
        }
    }

    fn resize(&mut self, n: usize) {
        let shape = self.buffers.get(self.id).unwrap().0.resized(n).unwrap();
        ready(
            self.buffers
                .resize(&self.host, &mut self.budget, self.id, shape),
        )
        .unwrap();
    }

    fn unchanged(&self, iterator: ObjectId, slots: u32, memory: usize) {
        assert!(matches!(
            self.heap.kind(iterator).unwrap(),
            ObjectKind::ArrayIterator {
                index: 0,
                array: Some(_),
                ..
            }
        ));
        assert_eq!(self.heap.slot_count().unwrap(), slots);
        assert!(self.integers.id_at(1).is_none());
        assert_eq!(self.budget.used(Resource::MemoryBytes), memory);
    }
}

fn call(id: ObjectId) -> Call<'static> {
    Call {
        receiver: Value::Object(id),
        new_target: None,
        args: &[],
    }
}

fn object(step: BuiltinStep) -> ObjectId {
    let BuiltinStep::Return(Value::Object(id)) = step else {
        panic!("expected object, got {step:?}")
    };
    id
}

/// A typed iterator uses the backing length despite an own length override.
/// Length-tracking views observe growth until exhausted.
#[test]
fn tracking() {
    let mut r = Realm::new(&Policy::default(), ElementType::Uint32, None);
    let key = r.heap.intern_str(&r.host, &mut r.budget, "length").unwrap();
    assert!(
        r.heap
            .define(
                &r.host,
                &mut r.budget,
                r.source,
                PropertyKey::String(key),
                Descriptor::data(Value::Null).into()
            )
            .unwrap()
    );
    let iter = object(r.create(TypedArrayMethod::Values));
    assert_eq!(r.next(iter), Some(Value::Number(f64::from(u32::MAX))));
    r.resize(14);
    assert_eq!(r.next(iter), Some(Value::Number(f64::from(u32::MAX))));
    assert_eq!(r.next(iter), Some(Value::Number(0.0)));
    assert_eq!(r.next(iter), None);
    r.resize(16);
    assert_eq!(r.next(iter), None);
}

/// Out-of-bounds or detached typed sources throw without consuming an
/// index. A generic Array method defers validation until next.
#[test]
fn fixed_bounds() {
    let mut r = Realm::new(&Policy::default(), ElementType::Int32, Some(2));
    let original = object(r.create(TypedArrayMethod::Keys));
    let error = BuiltinStep::Error(ErrorKind::Type);
    r.resize(4);
    assert_eq!(r.create(TypedArrayMethod::Values), error);
    assert_eq!(r.step(original).unwrap(), error);
    let CallStep::Complete(new) = ready(jillclimb_array_iterator::begin(
        &r.host,
        &mut r.budget,
        &mut r.heap,
        ArrayMethod::Keys,
        call(r.source),
    ))
    .unwrap() else {
        panic!()
    };
    let borrowed = object(new);
    assert_eq!(r.step(borrowed).unwrap(), error);
    r.resize(8);
    for iter in [original, borrowed] {
        assert_eq!(r.next(iter), Some(Value::Number(0.0)));
    }
    r.buffers.detach(&r.host, &mut r.budget, r.id).unwrap();
    assert_eq!(r.create(TypedArrayMethod::Entries), error);
    assert_eq!(r.step(original).unwrap(), error);
}

/// Signed and unsigned views interpret identical bytes differently.
/// Iterating their keys cannot create an integer handle.
#[test]
fn integer_entries() {
    for (element, negative) in [
        (ElementType::BigInt64, true),
        (ElementType::BigUint64, false),
    ] {
        let mut r = Realm::new(&Policy::default(), element, None);
        let keys = object(r.create(TypedArrayMethod::Keys));
        assert_eq!(r.next(keys), Some(Value::Number(0.0)));
        assert!(r.integers.id_at(1).is_none());
        let entries = object(r.create(TypedArrayMethod::Entries));
        let Some(Value::Object(pair)) = r.next(entries) else {
            panic!()
        };
        assert_eq!(r.data(pair, "0"), Value::Number(0.0));
        let Value::BigInt(id) = r.data(pair, "1") else {
            panic!()
        };
        assert_eq!(r.integers.bits64(id).unwrap(), u64::MAX);
        assert_eq!(r.integers.get(id).unwrap().negative(), negative);
    }
}

/// Every interrupted step rolls back the entry, index, result and fresh
/// `BigInt`, including cancellation just before the final publication.
#[test]
fn atomic_integer() {
    let prepare = |policy: &Policy| {
        let mut r = Realm::new(policy, ElementType::BigUint64, None);
        let iter = object(r.create(TypedArrayMethod::Entries));
        (r, iter)
    };
    for mut policy in [Policy::default(), Policy::permissive()] {
        let (mut r, iter) = prepare(&policy);
        let slots = r.heap.slot_count().unwrap();
        let memory = r.budget.used(Resource::MemoryBytes);
        let first = r.budget.used(Resource::Fuel);
        let start = r.host.checks.load(Relaxed);
        let expected = object(r.step(iter).unwrap());
        let end = r.budget.used(Resource::Fuel);
        let checks = r.host.checks.load(Relaxed);
        for at in start + 1..=checks {
            let (mut r, iter) = prepare(&policy);
            *r.host.cancel_at.lock().unwrap() = Some(at);
            assert!(matches!(r.step(iter), Err(Fault::Cancelled)));
            r.unchanged(iter, slots, memory);
        }
        for limit in first..=end {
            policy.set(Resource::Fuel, Limit::Finite(limit));
            let (mut r, iter) = prepare(&policy);
            let step = r.step(iter);
            if limit == end {
                assert_eq!(object(step.unwrap()), expected);
            } else {
                assert!(matches!(step, Err(Fault::Exhausted(Resource::Fuel))));
                r.unchanged(iter, slots, memory);
            }
        }
    }
}

/// Dropping suspended integer storage leaves a usable cursor and both
/// stores unchanged. A later attempt consumes the same value.
#[test]
fn suspended_integer() {
    let mut r = Realm::new(&Policy::permissive(), ElementType::BigInt64, None);
    let iter = object(r.create(TypedArrayMethod::Values));
    let slots = r.heap.slot_count().unwrap();
    let memory = r.budget.used(Resource::MemoryBytes);
    r.host.suspend.store(true, Relaxed);
    {
        let mut views = r.views();
        let mut step = pin!(jillclimb_typed_iterator::next(&mut views, call(iter)));
        assert!(
            step.as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
    }
    r.unchanged(iter, slots, memory);
    r.host.suspend.store(false, Relaxed);
    let Some(Value::BigInt(id)) = r.next(iter) else {
        panic!()
    };
    assert!(r.integers.get(id).unwrap().negative());
}

/// A rejected cursor write preserves replacement charges, unused index
/// buckets and previously interned identities in both table layouts.
#[test]
fn interrupted_integer_publication() {
    for (count, existing) in [(1, true), (1, false), (u32::BITS + 1, false)] {
        let bits = |id| if existing { u64::MAX } else { u64::from(id) };
        let prepare = || {
            let mut r = Realm::new(&Policy::permissive(), ElementType::BigUint64, None);
            for i in 1..=count {
                ready(r.integers.intern64(&r.host, &mut r.budget, bits(i), false)).unwrap();
            }
            let iter = object(r.create(TypedArrayMethod::Entries));
            (r, iter)
        };
        let (mut r, iter) = prepare();
        r.step(iter).unwrap();
        let final_poll = r.host.checks.load(Relaxed);
        let (mut r, iter) = prepare();
        let cursor = r.heap.kind(iter).unwrap();
        let slots = r.heap.slot_count().unwrap();
        let memory = r.budget.used(Resource::MemoryBytes);
        *r.host.cancel_at.lock().unwrap() = Some(final_poll);
        assert!(matches!(r.step(iter), Err(Fault::Cancelled)));
        assert_eq!(r.heap.kind(iter).unwrap(), cursor);
        assert_eq!(r.heap.slot_count().unwrap(), slots);
        assert_eq!(r.budget.used(Resource::MemoryBytes), memory);
        assert!(r.integers.id_at(count + 1).is_none());
        for i in 1..=count {
            assert_eq!(
                r.integers.bits64(r.integers.id_at(i).unwrap()).unwrap(),
                bits(i)
            );
        }
    }
}
