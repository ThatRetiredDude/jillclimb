#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intl_record::{Data, PartField, Parts, Size, Source, record};
use jillclimb_policy::{Budget, Fault, Policy};
use jillclimb_property::Kind;
use jillclimb_value::{ObjectId, PropertyKey, Value};

fn get(heap: &Heap<Local>, budget: &mut Budget, object: ObjectId, name: &str) -> Option<Value> {
    let name = heap
        .find(&Local, budget, &name.encode_utf16().collect::<Vec<_>>())
        .unwrap()?;
    let field = heap
        .own(&Local, budget, object, PropertyKey::String(name))
        .unwrap()?;
    assert!(field.enumerable && field.configurable);
    let Kind::Data {
        value,
        writable: true,
    } = field.kind
    else {
        panic!("expected writable data");
    };
    Some(value)
}

fn units(heap: &Heap<Local>, value: Value) -> &[u16] {
    let Value::String(id) = value else {
        panic!("expected a string");
    };
    heap.string(id).unwrap()
}

/// Optional range sources are omitted, and each part is a fresh mutable
/// object with the original UTF-16 text in array insertion order.
#[test]
fn parts() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let parts = [
        ("literal", Data::String("🦆"), None),
        ("year", Data::Units(&[0xd800]), Some(Source::End)),
    ];
    let mut size = Size::array();
    for (kind, text, source) in parts {
        size.part::<()>(kind, text, source).unwrap();
    }
    ready(heap.reserve(&Local, &mut budget, size.slots, size.units)).unwrap();
    let mut batch = heap.batch();
    let list = Parts::new(&Local, &mut budget, &mut batch).unwrap();
    for (kind, text, source) in parts {
        list.push(&Local, &mut budget, &mut batch, kind, text, source)
            .unwrap();
    }
    batch.commit();
    let Value::Object(list) = list.value() else {
        panic!("expected array");
    };
    assert_eq!(
        heap.kind(list).unwrap(),
        ObjectKind::Array {
            length: 2,
            writable: true
        }
    );
    let Some(Value::Object(first)) = get(&heap, &mut budget, list, "0") else {
        panic!("missing part");
    };
    let Some(Value::Object(last)) = get(&heap, &mut budget, list, "1") else {
        panic!("missing part");
    };
    assert_ne!(first, last);
    assert_eq!(get(&heap, &mut budget, first, "source"), None);
    assert_eq!(
        units(&heap, get(&heap, &mut budget, first, "value").unwrap()),
        [0xd83e, 0xdd86]
    );
    assert_eq!(
        units(&heap, get(&heap, &mut budget, last, "value").unwrap()),
        [0xd800]
    );
    assert_eq!(
        units(&heap, get(&heap, &mut budget, last, "source").unwrap()),
        b"endRange".map(u16::from)
    );
}

/// Numeric parts preserve their singular unit. The separator omits
/// both unit and source and retains its own mutable record.
#[test]
fn unit_parts() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let fields = [
        ("integer", Data::String("𝟏"), PartField::Unit(Some("hour"))),
        ("literal", Data::String(":"), PartField::Unit(None)),
    ];
    let mut size = Size::array();
    for (kind, value, field) in fields {
        size.part::<()>(kind, value, field).unwrap();
    }
    ready(heap.reserve(&Local, &mut budget, size.slots, size.units)).unwrap();
    let mut batch = heap.batch();
    let list = Parts::new(&Local, &mut budget, &mut batch).unwrap();
    for (kind, value, field) in fields {
        list.push(&Local, &mut budget, &mut batch, kind, value, field)
            .unwrap();
    }
    batch.commit();
    let Value::Object(id) = list.value() else {
        panic!()
    };
    let Some(Value::Object(part)) = get(&heap, &mut budget, id, "0") else {
        panic!()
    };
    let Some(Value::Object(sep)) = get(&heap, &mut budget, id, "1") else {
        panic!()
    };
    assert_ne!(part, sep);
    let unit = get(&heap, &mut budget, part, "unit").unwrap();
    assert_eq!(units(&heap, unit), b"hour".map(u16::from));
    assert_eq!(get(&heap, &mut budget, sep, "unit"), None);
    for field in [part, sep] {
        assert_eq!(get(&heap, &mut budget, field, "source"), None);
    }
}

/// Overflow preserves the measurement and a bad foreign reference aborts
/// record creation without leaking staged keys into the realm.
#[test]
fn failed_record() {
    let fields = [("unused-key-123", Value::Object(ObjectId::new(u32::MAX)))];
    let mut size = Size {
        slots: 0,
        units: usize::MAX,
    };
    let old = size;
    assert!(matches!(size.record::<(), _>(fields), Err(Fault::Overflow)));
    assert_eq!(size, old);
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let mut size = Size::default();
    size.record::<(), _>(fields).unwrap();
    ready(heap.reserve(&Local, &mut budget, size.slots, size.units)).unwrap();
    record(&Local, &mut budget, &mut heap.batch(), fields).unwrap_err();
    assert!(
        heap.find(&Local, &mut budget, &b"unused-key-123".map(u16::from))
            .unwrap()
            .is_none()
    );
}

/// String inventories preserve order, duplicates and UTF-16 spelling.
/// Each call creates a separate mutable array, including empty lists.
#[test]
fn string_lists() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let mut previous = None;
    for values in [&["latn", "🦆", "latn"][..], &[], &["latn", "🦆", "latn"]] {
        let size = Size::strings(&Local, &mut budget, values.iter().copied()).unwrap();
        ready(heap.reserve(&Local, &mut budget, size.slots, size.units)).unwrap();
        let mut batch = heap.batch();
        let Value::Object(id) =
            jillclimb_intl_record::strings(&Local, &mut budget, &mut batch, values.iter().copied())
                .unwrap()
        else {
            panic!("missing array")
        };
        budget.check(&Local).unwrap();
        batch.commit();
        assert_ne!(Some(id), previous);
        previous = Some(id);
        assert_eq!(
            heap.kind(id).unwrap(),
            ObjectKind::Array {
                length: u32::try_from(values.len()).unwrap(),
                writable: true
            }
        );
        for (i, expected) in values.iter().enumerate() {
            let value = get(&heap, &mut budget, id, &i.to_string()).unwrap();
            assert!(
                units(&heap, value)
                    .iter()
                    .copied()
                    .eq(expected.encode_utf16())
            );
        }
    }
}
