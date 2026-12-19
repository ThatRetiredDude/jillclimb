#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_access::{Get, Selection, Set, get, lookup, prepare_set, select, select_named};
use jillclimb_binary::ElementType;
use jillclimb_buffers::Buffers;
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, ObjectMethod};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_typed_array::Buffer;
use jillclimb_typed_index::Index;
use jillclimb_value::{ObjectId, PropertyKey, SymbolId, Value};

fn objects() -> (
    OwnedHeap<Local>,
    OwnedBudget,
    ObjectId,
    ObjectId,
    PropertyKey,
) {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 8, 1)).unwrap();
    let parent = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let child = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(parent))
        .unwrap();
    let key = PropertyKey::Symbol(heap.create_symbol(&Local, &mut budget, None).unwrap());
    (heap, budget, parent, child, key)
}

/// Inherited data is read on the parent. Writes create a child property and
/// later update just its value, even on a non-extensible child.
#[test]
fn inheritance() {
    let (mut heap, mut budget, parent, child, key) = objects();
    assert_eq!(
        lookup(&Local, &mut budget, &heap, child, key).unwrap(),
        None
    );
    assert_eq!(
        get(&Local, &mut budget, &heap, child, key).unwrap(),
        Get::Value(Value::Undefined)
    );
    let original = Descriptor::data(Value::Null);
    assert!(
        heap.define(&Local, &mut budget, parent, key, original.into())
            .unwrap()
    );
    for (initial, value) in [(true, Value::Undefined), (false, Value::Boolean(true))] {
        let Set::Define {
            object,
            descriptor,
            create,
        } = prepare_set(
            &Local,
            &mut budget,
            &heap,
            parent,
            key,
            value,
            Value::Object(child),
        )
        .unwrap()
        else {
            panic!()
        };
        assert_eq!(object, child);
        assert_eq!(create, initial);
        assert_eq!(descriptor.configurable, initial.then_some(true));
        assert!(
            heap.define(&Local, &mut budget, object, key, descriptor)
                .unwrap()
        );
        heap.prevent_extensions(&Local, &mut budget, child).unwrap();
        assert_eq!(
            lookup(&Local, &mut budget, &heap, child, key).unwrap(),
            Some(Get::Value(value))
        );
        assert_eq!(
            get(&Local, &mut budget, &heap, parent, key).unwrap(),
            Get::Value(Value::Null)
        );
    }
}

/// Setter selection uses the target's prototype chain and precedes receiver
/// restrictions. An accessor on the receiver alone never invokes its setter.
#[test]
fn accessors() {
    let (mut heap, mut budget, parent, child, key) = objects();
    let f = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Builtin(Builtin::Object(ObjectMethod::Constructor)),
            None,
        )
        .unwrap();
    let accessor = Descriptor {
        configurable: true,
        enumerable: true,
        kind: Kind::Accessor {
            get: None,
            set: Some(f),
        },
    };
    assert!(
        heap.define(&Local, &mut budget, child, key, accessor.into())
            .unwrap()
    );
    assert_eq!(
        lookup(&Local, &mut budget, &heap, child, key).unwrap(),
        Some(Get::Value(Value::Undefined))
    );
    let write = |heap: &Heap<Local>, budget: &mut Budget, target, receiver| {
        prepare_set(&Local, budget, heap, target, key, Value::Null, receiver).unwrap()
    };
    assert!(matches!(
        write(&heap, &mut budget, parent, Value::Object(child)),
        Set::Reject
    ));
    assert!(matches!(write(&heap,&mut budget,child,Value::Null),Set::Setter(id) if id==f));
    let getter = Descriptor {
        kind: Kind::Accessor {
            get: Some(f),
            set: None,
        },
        ..accessor
    };
    assert!(
        heap.define(&Local, &mut budget, parent, key, getter.into())
            .unwrap()
    );
    assert!(heap.delete(&Local, &mut budget, child, key).unwrap());
    assert_eq!(
        get(&Local, &mut budget, &heap, child, key).unwrap(),
        Get::Getter(f)
    );
    assert!(matches!(
        write(&heap, &mut budget, child, Value::Object(child)),
        Set::Reject
    ));
}

/// Read-only inherited data forbids a shadowing ordinary write. A fuel
/// failure during prototype traversal is never turned into a missing property.
#[test]
fn blocked_writes_and_exhaustion() {
    let (mut heap, mut budget, parent, child, key) = objects();
    let readonly = Descriptor {
        kind: Kind::Data {
            value: Value::Null,
            writable: false,
        },
        ..Descriptor::data(Value::Null)
    };
    assert!(
        heap.define(&Local, &mut budget, parent, key, readonly.into())
            .unwrap()
    );
    assert!(matches!(
        prepare_set(
            &Local,
            &mut budget,
            &heap,
            child,
            key,
            Value::Null,
            Value::Object(child)
        )
        .unwrap(),
        Set::Reject
    ));
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(1));
    let mut limited = Budget::new(&policy);
    assert!(matches!(
        get(&Local, &mut limited, &heap, child, key),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    assert!(heap.own(&Local, &mut budget, child, key).unwrap().is_none());
}

/// An inherited string index or Array length exists before its name is
/// interned. Once present, an own descriptor shadows that virtual property.
#[test]
fn named_virtual_properties() {
    let (mut heap, mut budget, parent, child, _) = objects();
    ready(heap.reserve(&Local, &mut budget, 8, 32)).unwrap();
    let text = heap.intern(&Local, &mut budget, &[0xdc00; 20]).unwrap();
    let wrapper = heap
        .create_object(&Local, &mut budget, ObjectKind::String(text), None)
        .unwrap();
    let array = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Array {
                length: 3,
                writable: true,
            },
            Some(wrapper),
        )
        .unwrap();
    assert!(
        heap.set_prototype(&Local, &mut budget, parent, Some(array))
            .unwrap()
    );
    let length = b"length".map(u16::from);
    let key = b"10".map(u16::from);
    let Get::Value(Value::String(unit)) =
        jillclimb_access::named(&Local, &mut budget, &heap, child, &key).unwrap()
    else {
        panic!()
    };
    assert_eq!(heap.string(unit).unwrap(), [0xdc00]);
    assert_eq!(
        jillclimb_access::named(&Local, &mut budget, &heap, child, &length).unwrap(),
        Get::Value(Value::Number(3.0))
    );
    assert_eq!(
        jillclimb_access::named(&Local, &mut budget, &heap, wrapper, &length).unwrap(),
        Get::Value(Value::Number(20.0))
    );
    assert_eq!(
        jillclimb_access::lookup_named(&Local, &mut budget, &heap, child, &b"010".map(u16::from))
            .unwrap(),
        None
    );
    assert_eq!(heap.find(&Local, &mut budget, &length).unwrap(), None);
    assert_eq!(heap.find(&Local, &mut budget, &key).unwrap(), None);
    let name = PropertyKey::String(heap.intern(&Local, &mut budget, &key).unwrap());
    assert!(
        heap.define(
            &Local,
            &mut budget,
            child,
            name,
            Descriptor::data(Value::Undefined).into()
        )
        .unwrap()
    );
    assert_eq!(
        jillclimb_access::lookup_named(&Local, &mut budget, &heap, child, &key).unwrap(),
        Some(Get::Value(Value::Undefined))
    );
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(0));
    assert!(matches!(
        jillclimb_access::named(&Local, &mut Budget::new(&policy), &heap, child, &length),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
}

/// `GetV` and setter lookup never publish the temporary wrapper, regardless
/// of where fuel runs out or whether a getter or setter is found.
#[test]
fn temporary_primitives() {
    use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
    let mut inspection = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(
        &Local,
        &mut inspection,
        Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 8,
        32,
    ))
    .unwrap();
    heap.initialize_roots(&Local, &mut inspection).unwrap();
    let prototype = heap
        .create_object(&Local, &mut inspection, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::StringPrototype, prototype)
        .unwrap();
    let accessor = heap
        .create_object(
            &Local,
            &mut inspection,
            ObjectKind::Builtin(Builtin::Object(ObjectMethod::Constructor)),
            None,
        )
        .unwrap();
    let receiver = Value::String(heap.intern(&Local, &mut inspection, &[0xd800; 12]).unwrap());
    let key = PropertyKey::String(heap.intern_str(&Local, &mut inspection, "field").unwrap());
    let descriptor = Descriptor {
        kind: Kind::Accessor {
            get: Some(accessor),
            set: Some(accessor),
        },
        ..Descriptor::data(Value::Null)
    };
    assert!(
        heap.define(&Local, &mut inspection, prototype, key, descriptor.into())
            .unwrap()
    );
    let next = heap
        .batch()
        .create_object(&Local, &mut inspection, ObjectKind::Ordinary, None)
        .unwrap();
    for fuel in 0..30 {
        let mut policy = Policy::permissive();
        policy.set(Resource::Fuel, Limit::Finite(fuel));
        let mut budget = Budget::new(&policy);
        let mut copy = ready(heap.duplicate(&Local, budget.host_setup().budget())).unwrap();
        let get = ready(jillclimb_access::get_v(
            &Local,
            &mut budget,
            &mut copy,
            receiver,
            key,
        ));
        assert!(matches!(copy.kind(next), Err(Fault::InvalidState)));
        if let Ok(get) = get {
            assert_eq!(get, Some(Get::Getter(accessor)));
        } else {
            assert!(matches!(get, Err(Fault::Exhausted(Resource::Fuel))));
        }
        let mut budget = Budget::new(&policy);
        let mut copy = ready(heap.duplicate(&Local, budget.host_setup().budget())).unwrap();
        let set = ready(jillclimb_access::prepare_set_v(
            &Local,
            &mut budget,
            &mut copy,
            receiver,
            key,
            Value::Null,
        ));
        if let Ok(set) = set {
            assert!(matches!(set,Some(Set::Setter(id)) if id==accessor));
        } else {
            assert!(matches!(set, Err(Fault::Exhausted(Resource::Fuel))));
        }
        assert!(matches!(copy.kind(next), Err(Fault::InvalidState)));
    }
    let result = ready(jillclimb_access::named_v(
        &Local,
        &mut inspection,
        &mut heap,
        receiver,
        &b"10".map(u16::from),
    ))
    .unwrap();
    let Some(Get::Value(Value::String(id))) = result else {
        panic!()
    };
    assert_eq!(heap.string(id).unwrap(), [0xd800]);
    assert!(matches!(heap.kind(next), Err(Fault::InvalidState)));
    assert!(
        ready(jillclimb_access::get_v(
            &Local,
            &mut inspection,
            &mut heap,
            Value::Null,
            key
        ))
        .unwrap()
        .is_none()
    );
}

/// An earlier own property shadows a proxy even when its value is
/// undefined. Otherwise traversal stops there, including after revocation.
#[test]
fn intercepted_chain() {
    let (mut heap, mut budget, target, handler, symbol) = objects();
    let (proxy, revoker) = heap
        .create_revocable_proxy(
            &Local,
            &mut budget,
            ProxyKind::Object,
            ProxySlots { target, handler },
            None,
        )
        .unwrap();
    let child = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(proxy))
        .unwrap();
    assert!(
        matches!(select(&Local, &mut budget, &heap, child, symbol), Ok(Selection::Proxy(id)) if id == proxy)
    );
    let descriptor = Descriptor::data(Value::Undefined);
    assert!(
        heap.define(&Local, &mut budget, child, symbol, descriptor.into())
            .unwrap()
    );
    let name = &b"unseen".map(u16::from);
    let slots = heap.slot_count().unwrap();
    for _ in 0..2 {
        let Selection::Own(found) = select(&Local, &mut budget, &heap, child, symbol).unwrap()
        else {
            panic!("proxy shadowed an own property")
        };
        assert_eq!(Get::from_descriptor(found), Get::Value(Value::Undefined));
        assert!(
            matches!(select_named(&Local, &mut budget, &heap, child, name), Ok(Selection::Proxy(id)) if id == proxy)
        );
        assert!(matches!(
            jillclimb_access::named(&Local, &mut budget, &heap, child, name),
            Err(Fault::Unsupported)
        ));
        heap.revoke_proxy(&Local, &mut budget, revoker).unwrap();
    }
    assert_eq!(heap.slot_count().unwrap(), slots);
    assert!(heap.find(&Local, &mut budget, name).unwrap().is_none());
    let invalid = PropertyKey::Symbol(SymbolId::new(proxy.index()));
    assert!(matches!(
        select(&Local, &mut budget, &heap, proxy, invalid),
        Err(Fault::InvalidState)
    ));
    let start = budget.used(Resource::Fuel);
    select_named(&Local, &mut budget, &heap, child, name).unwrap();
    let cost = budget.used(Resource::Fuel) - start;
    assert!(cost >= 2);
    for fuel in 0..=cost {
        let mut policy = Policy::permissive();
        policy.set(Resource::Fuel, Limit::Finite(fuel));
        let result = select_named(&Local, &mut Budget::new(&policy), &heap, child, name);
        if fuel == cost {
            assert!(matches!(result, Ok(Selection::Proxy(id)) if id == proxy));
        } else {
            assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
        }
    }
}

/// Any canonical numeric name stops at the first typed array. Invalid
/// indices cannot expose a property or proxy from later prototypes.
#[test]
fn indexed_prototype() {
    let (mut heap, mut budget, target, handler, symbol) = objects();
    let proxy = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Proxy {
                kind: ProxyKind::Object,
                slots: Some(ProxySlots { target, handler }),
            },
            None,
        )
        .unwrap();
    let shape = Buffer::new(1, None).unwrap();
    let mut buffers = Buffers::new();
    let prepared = ready(buffers.prepare(&Local, &mut budget, shape)).unwrap();
    let buffer = ready(heap.publish_buffer(prepared.ready(), None, None)).unwrap();
    let array = ready(heap.create_buffer_alias(
        &Local,
        &mut budget,
        &buffers,
        buffer,
        jillclimb_heap::BufferAlias::Elements {
            element: ElementType::Uint8,
            byte_offset: 0,
            length: None,
        },
        Some(proxy),
    ))
    .unwrap()
    .unwrap();
    let child = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(array))
        .unwrap();
    for (name, index) in [
        ("0", Index::At(0)),
        ("13", Index::At(13)),
        ("-0", Index::Invalid),
        ("NaN", Index::Invalid),
    ] {
        let units: Vec<_> = name.encode_utf16().collect();
        assert!(
            matches!(select_named(&Local, &mut budget, &heap, child, &units), Ok(Selection::Indexed(object, found)) if object == array && found == index)
        );
        assert!(matches!(
            jillclimb_access::named(&Local, &mut budget, &heap, child, &units),
            Err(Fault::Unsupported)
        ));
    }
    assert!(
        matches!(select_named(&Local, &mut budget, &heap, child, &b"01".map(u16::from)), Ok(Selection::Proxy(id)) if id == proxy)
    );
    assert!(
        matches!(select(&Local, &mut budget, &heap, child, symbol), Ok(Selection::Proxy(id)) if id == proxy)
    );
    let mut limits = Policy::permissive();
    limits.set(Resource::Fuel, Limit::Finite(0));
    assert!(matches!(
        select(&Local, &mut Budget::new(&limits), &heap, array, symbol),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
}
