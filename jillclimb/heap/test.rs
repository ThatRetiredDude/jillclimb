#![forbid(unsafe_code)]
#![cfg(test)]

use std::cell::Cell;
use std::future::pending;
use std::pin::pin;
use std::rc::Rc;
use std::str::ParseBoolError;
use std::task::{Context, Poll, Waker};

use heap::{Heap, HeapHost, HeapSlot, ObjectKind};
use intrinsic::{Intrinsic, WellKnownSymbol};
use policy::{Budget, Fault, Host, Limit, Policy, Resource};
use property::{Descriptor, Kind, Partial};
use value::{ObjectId, PropertyKey, StringId, Value};

#[derive(Default)]
struct Provider {
    slots: Cell<Request>,
    units: Cell<Request>,
    live: Rc<Cell<usize>>,
    cancelled: Cell<bool>,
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
        self.live.set(self.live.get() + 1);
        let buffer = Buffer {
            items: vec![initial; n],
            live: Rc::clone(&self.live),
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
        self.cancelled.get()
    }
}

impl HeapHost for Provider {
    type HeapSlots = Buffer<HeapSlot>;
    type StringUnits = Buffer<u16>;
    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
        self.supply(self.slots.get(), count, HeapSlot::default())
            .await
    }
    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        self.supply(self.units.get(), count, 0xffff).await
    }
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
    live: Rc<Cell<usize>>,
}

impl<T> AsRef<[T]> for Buffer<T> {
    fn as_ref(&self) -> &[T] {
        &self.items
    }
}

impl<T> AsMut<[T]> for Buffer<T> {
    fn as_mut(&mut self) -> &mut [T] {
        &mut self.items
    }
}

impl<T> Drop for Buffer<T> {
    fn drop(&mut self) {
        self.live.set(self.live.get() - 1);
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
                target.set(request);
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
                target.set(Request::Ready);
                assert_eq!(host.live.get(), 2);
                assert_eq!(budget.used(Resource::MemoryBytes), bytes);
                assert_eq!(budget.used(Resource::HostOperations), 0);
                assert_eq!(heap.string(text).unwrap(), [0xd800, 0x7f]);
            }
        }
        finish(heap.reserve(&host, &mut budget, 5, 2)).unwrap();
        assert_eq!(
            heap.intern(&host, &mut budget, &[0xd800, 0x7f]).unwrap(),
            text
        );
        drop(heap);
        assert_eq!(host.live.get(), 0);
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
                host.slots.set(Request::Delay);
            } else {
                host.units.set(Request::Delay);
            }
            {
                let mut task = pin!(heap.reserve(&host, &mut budget, 1, 1));
                let mut cx = Context::from_waker(Waker::noop());
                assert!(task.as_mut().poll(&mut cx).is_pending());
                host.cancelled.set(true);
                assert_eq!(task.poll(&mut cx), Poll::Ready(Err(Fault::Cancelled)));
            }
            assert_eq!(host.live.get(), 0);
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
            assert_eq!(budget.used(Resource::HostOperations), 0);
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
    assert_eq!(host.live.get(), 1);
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
                boundary.set(request);
                let value = pin!(heap.duplicate(&target, &mut budget))
                    .poll(&mut Context::from_waker(Waker::noop()));
                assert!(!matches!(value, Poll::Ready(Ok(_))));
                boundary.set(Request::Ready);
                assert_eq!(target.live.get(), 0);
                assert_eq!(budget.used(Resource::MemoryBytes), 0);
                assert_eq!(budget.used(Resource::HostOperations), 0);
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
    assert_eq!(host.live.get(), 2);
}

/// Property names use exact unsigned decimal spellings through the largest
/// representable index, including values above Number's integer precision.
#[test]
fn index_names() {
    for i in [0, 1, 999, 1000, usize::MAX] {
        let mut buffer = [0; 20];
        assert_eq!(
            String::from_utf16(heap::index_units(i, &mut buffer).unwrap()).unwrap(),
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
    assert_eq!(host.live.get(), 0);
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
    batch.commit().unwrap();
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
    host.cancelled.set(true);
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
