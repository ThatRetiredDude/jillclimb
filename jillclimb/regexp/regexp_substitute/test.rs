#![forbid(unsafe_code)]
#![cfg(test)]

use heap::Heap;
use heap_test_host::{Local, ready};
use policy::{Budget, Fault, Policy};
use regexp_substitute::{Replacement, Subject};
use value::{ObjectId, Value};

/// Backwards matches consume their own results without changing the
/// output. A match may extend beyond the end of the original subject.
#[test]
fn functional_records() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 12, 64)).unwrap();
    let input = heap.intern_str(&Local, &mut budget, "abcdefgh").unwrap();
    let matched = Value::String(heap.intern_str(&Local, &mut budget, "123").unwrap());
    let subject = Subject {
        input,
        replacement: Replacement::Function(ObjectId::new(0)),
    };
    let rows = [
        matched,
        Value::Number(1.0),
        Value::Number(7.0),
        matched,
        Value::Number(0.0),
        Value::Null,
        matched,
        Value::Number(7.0),
        Value::Undefined,
    ];
    let id = ready(subject.finish(&Local, &mut budget, &mut heap, &rows)).unwrap();
    assert_eq!(heap.string(id).unwrap(), b"a7efgundefined".map(u16::from));
}

/// Named reads can differ for each occurrence of the same placeholder.
/// An out-of-bounds suffix is empty and an unmatched capture is empty.
#[test]
fn template_records() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 12, 64)).unwrap();
    let input = heap.intern_str(&Local, &mut budget, "a").unwrap();
    let matched = Value::String(heap.intern_str(&Local, &mut budget, "abc").unwrap());
    let template = heap
        .intern_str(&Local, &mut budget, "$&$2$1$'$<x>$<x>")
        .unwrap();
    let subject = Subject {
        input,
        replacement: Replacement::Template(template),
    };
    let z = Value::String(heap.intern_str(&Local, &mut budget, "z").unwrap());
    let a = Value::String(input);
    let rows = [
        matched,
        Value::Number(0.0),
        Value::Number(2.0),
        a,
        Value::Undefined,
        Value::Boolean(true),
        z,
        a,
    ];
    let slots = heap.slot_count().unwrap();
    for end in 1..rows.len() {
        assert!(matches!(
            ready(subject.finish(&Local, &mut budget, &mut heap, &rows[..end])),
            Err(Fault::InvalidState)
        ));
        assert_eq!(heap.slot_count().unwrap(), slots);
    }
    let id = ready(subject.finish(&Local, &mut budget, &mut heap, &rows)).unwrap();
    assert_eq!(heap.string(id).unwrap(), b"abcaza".map(u16::from));
}
