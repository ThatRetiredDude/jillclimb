#![forbid(unsafe_code)]
#![cfg(test)]

use access::{Get, Set, get, lookup, prepare_set};
use heap::{Heap, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::{Builtin, ObjectMethod};
use policy::{Budget, Fault, Limit, Policy, Resource};
use property::{Descriptor, Kind};
use value::{ObjectId, PropertyKey, Value};

fn objects() -> (Heap<Local>, Budget, ObjectId, ObjectId, PropertyKey) {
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
        access::named(&Local, &mut budget, &heap, child, &key).unwrap()
    else {
        panic!()
    };
    assert_eq!(heap.string(unit).unwrap(), [0xdc00]);
    assert_eq!(
        access::named(&Local, &mut budget, &heap, child, &length).unwrap(),
        Get::Value(Value::Number(3.0))
    );
    assert_eq!(
        access::named(&Local, &mut budget, &heap, wrapper, &length).unwrap(),
        Get::Value(Value::Number(20.0))
    );
    assert_eq!(
        access::lookup_named(&Local, &mut budget, &heap, child, &b"010".map(u16::from)).unwrap(),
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
        access::lookup_named(&Local, &mut budget, &heap, child, &key).unwrap(),
        Some(Get::Value(Value::Undefined))
    );
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(0));
    assert!(matches!(
        access::named(&Local, &mut Budget::new(&policy), &heap, child, &length),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
}

/// `GetV` and setter lookup never publish the temporary wrapper, regardless
/// of where fuel runs out or whether a getter or setter is found.
#[test]
fn temporary_primitives() {
    use intrinsic::{Intrinsic, WellKnownSymbol};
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
        let get = ready(access::get_v(
            &Local,
            &mut Budget::new(&policy),
            &mut heap,
            receiver,
            key,
        ));
        if let Ok(get) = get {
            assert_eq!(get, Some(Get::Getter(accessor)));
        } else {
            assert!(matches!(get, Err(Fault::Exhausted(Resource::Fuel))));
        }
        let set = ready(access::prepare_set_v(
            &Local,
            &mut Budget::new(&policy),
            &mut heap,
            receiver,
            key,
            Value::Null,
        ));
        if let Ok(set) = set {
            assert!(matches!(set,Some(Set::Setter(id)) if id==accessor));
        } else {
            assert!(matches!(set, Err(Fault::Exhausted(Resource::Fuel))));
        }
        assert!(matches!(heap.kind(next), Err(Fault::InvalidState)));
    }
    let result = ready(access::named_v(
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
        ready(access::get_v(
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
