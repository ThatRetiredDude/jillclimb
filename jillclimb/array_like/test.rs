#![forbid(unsafe_code)]
#![cfg(test)]

use array_like::{
    array_from_list, create_index, element, index_key, length_key, length_of, list_capacity,
};
use heap::{Heap, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::{Intrinsic, WellKnownSymbol};
use length::Length;
use policy::{Budget, Fault, Policy};
use property::Descriptor;
use value::{ObjectId, PropertyKey, Value};

fn realm() -> (Budget, Heap<Local>, ObjectId) {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(
        &Local,
        &mut budget,
        Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 1,
        0,
    ))
    .unwrap();
    heap.initialize_roots(&Local, &mut budget).unwrap();
    let parent = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::ArrayPrototype, parent)
        .unwrap();
    (budget, heap, parent)
}

/// Creating from a list preserves undefined as an own element, and a
/// subsequently deleted element becomes a hole or exposes an inherited value.
#[test]
fn list_and_holes() {
    let (mut budget, mut heap, parent) = realm();
    let (slots, units) = list_capacity(2).unwrap();
    ready(heap.reserve(&Local, &mut budget, slots, units)).unwrap();
    let mut batch = heap.batch();
    let array = array_from_list(
        &Local,
        &mut budget,
        &mut batch,
        &[Value::Null, Value::Undefined],
    )
    .unwrap();
    batch.commit();
    assert_eq!(
        ready(length_of(&Local, &mut budget, &mut heap, array)).unwrap(),
        Length::new(2)
    );
    assert_eq!(
        ready(element(&Local, &mut budget, &mut heap, array, 1)).unwrap(),
        Some(Value::Undefined)
    );
    let key = PropertyKey::String(ready(index_key(&Local, &mut budget, &mut heap, 1)).unwrap());
    assert!(heap.delete(&Local, &mut budget, array, key).unwrap());
    assert_eq!(
        ready(element(&Local, &mut budget, &mut heap, array, 1)).unwrap(),
        None
    );
    ready(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
    assert!(
        heap.define(
            &Local,
            &mut budget,
            parent,
            key,
            Descriptor::data(Value::Boolean(true)).into()
        )
        .unwrap()
    );
    assert_eq!(
        ready(element(&Local, &mut budget, &mut heap, array, 1)).unwrap(),
        Some(Value::Boolean(true))
    );
}

/// Real arrays have a 32-bit length. Generic indexed properties retain
/// their full safe-integer spelling and invalid length coercions fail.
#[test]
fn array_like_limits() {
    let (mut budget, mut heap, object) = realm();
    let length = PropertyKey::String(ready(length_key(&Local, &mut budget, &mut heap)).unwrap());
    let index = ready(index_key(
        &Local,
        &mut budget,
        &mut heap,
        Length::MAX.get() - 1,
    ))
    .unwrap();
    assert_eq!(
        String::from_utf16(heap.string(index).unwrap()).unwrap(),
        "9007199254740990"
    );
    ready(heap.reserve(&Local, &mut budget, 2, 0)).unwrap();
    let symbol = heap.create_symbol(&Local, &mut budget, None).unwrap();
    for (value, expected) in [
        (Value::Number(f64::INFINITY), Some(Length::MAX)),
        (Value::Symbol(symbol), None),
    ] {
        assert!(
            heap.define(
                &Local,
                &mut budget,
                object,
                length,
                Descriptor::data(value).into()
            )
            .unwrap()
        );
        assert_eq!(
            ready(length_of(&Local, &mut budget, &mut heap, object)).unwrap(),
            expected
        );
    }
    assert_eq!(list_capacity(1 << 32), None);
}

/// Failure while defining the second property releases the unpublished array.
#[test]
fn batch_rollback() {
    let (mut budget, mut heap, _) = realm();
    let (slots, units) = list_capacity(2).unwrap();
    ready(heap.reserve(&Local, &mut budget, slots, units)).unwrap();
    let expected = array_from_list(&Local, &mut budget, &mut heap.batch(), &[]).unwrap();
    let invalid = Value::Object(ObjectId::new(u32::MAX));
    {
        let mut batch = heap.batch();
        assert!(matches!(
            array_from_list(&Local, &mut budget, &mut batch, &[Value::Null, invalid]),
            Err(Fault::InvalidState)
        ));
    }
    assert!(matches!(heap.kind(expected), Err(Fault::InvalidState)));
    let mut batch = heap.batch();
    let id = array_from_list(&Local, &mut budget, &mut batch, &[Value::Null, Value::Null]).unwrap();
    batch.commit();
    assert_eq!(id, expected);
}

/// An interrupted indexed read of a missing property must not publish
/// a temporary name in the realm's string store.
#[test]
fn absent_property_cleanup() {
    for fuel in 0..40 {
        let (mut inspection, mut heap, object) = realm();
        ready(heap.reserve(&Local, &mut inspection, 1, 2)).unwrap();
        let mut policy = Policy::permissive();
        policy.set(policy::Resource::Fuel, policy::Limit::Finite(fuel));
        let mut budget = Budget::new(&policy);
        let result = ready(element(&Local, &mut budget, &mut heap, object, 23));
        if result.is_err() {
            assert!(
                heap.find_index(&Local, &mut inspection, 23)
                    .unwrap()
                    .is_none(),
                "temporary key retained after {result:?} at fuel={fuel}"
            );
        }
    }
}

/// The final array index remains legal. The next integer must never
/// silently become an ordinary non-index property.
#[test]
fn last_array_index() {
    let (mut budget, mut heap, _) = realm();
    let (slots, units) = list_capacity(1).unwrap();
    ready(heap.reserve(&Local, &mut budget, slots, units)).unwrap();
    let mut batch = heap.batch();
    let array = array_from_list(&Local, &mut budget, &mut batch, &[]).unwrap();
    create_index(
        &Local,
        &mut budget,
        &mut batch,
        array,
        u32::MAX - 1,
        Value::Null,
    )
    .unwrap();
    assert_eq!(
        batch.kind(array).unwrap(),
        ObjectKind::Array {
            length: u32::MAX,
            writable: true
        }
    );
    assert!(matches!(
        create_index(
            &Local,
            &mut budget,
            &mut batch,
            array,
            u32::MAX,
            Value::Null
        ),
        Err(Fault::Overflow)
    ));
    assert!(
        batch
            .find_index(&Local, &mut budget, u32::MAX)
            .unwrap()
            .is_none()
    );
}

/// The target chain can be deep. An ancestor's revocation changes
/// the outer result, without consulting any properties of the handler.
#[test]
fn nested_array_proxies() {
    use heap::{ProxyKind, ProxySlots};
    use policy::{Limit, Resource};
    let (mut budget, mut heap, handler) = realm();
    ready(heap.reserve(&Local, &mut budget, 2052, 0)).unwrap();
    let mut target = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Array {
                length: 0,
                writable: true,
            },
            None,
        )
        .unwrap();
    let mut first = None;
    for _ in 0..2048 {
        let kind = ObjectKind::Proxy {
            kind: ProxyKind::Object,
            slots: Some(ProxySlots { target, handler }),
        };
        target = heap.create_object(&Local, &mut budget, kind, None).unwrap();
        if first.is_none() {
            let kind = ObjectKind::ProxyRevoker(Some(target));
            first = Some(heap.create_object(&Local, &mut budget, kind, None).unwrap());
        }
    }
    let value = Value::Object(target);
    let test = |fuel| {
        let mut policy = Policy::permissive();
        policy.set(Resource::Fuel, Limit::Finite(fuel));
        array_like::is_array(&Local, &mut Budget::new(&policy), &heap, value)
    };
    assert!(matches!(test(0), Err(Fault::Exhausted(Resource::Fuel))));
    assert!(matches!(test(2048), Err(Fault::Exhausted(Resource::Fuel))));
    assert_eq!(test(2049).unwrap(), Some(true));
    let revoker = first.unwrap();
    heap.revoke_proxy(&Local, &mut budget, revoker).unwrap();
    assert_eq!(
        array_like::is_array(&Local, &mut budget, &heap, value).unwrap(),
        None
    );
    for other in [Value::Object(handler), Value::Object(revoker), Value::Null] {
        assert_eq!(
            array_like::is_array(&Local, &mut budget, &heap, other).unwrap(),
            Some(false)
        );
    }
}
