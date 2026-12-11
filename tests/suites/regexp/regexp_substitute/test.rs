#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_heap::Heap;
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_policy::{Budget, Fault, Policy};
use jillclimb_regexp_substitute::{Capture, Replacement, Subject};
use jillclimb_value::{ObjectId, Value};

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
    let id = ready(subject.finish(&Local, &mut budget, &mut heap, &rows))
        .unwrap()
        .unwrap();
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
        replacement: Replacement::Template(Value::String(template)),
    };
    let z = Value::String(heap.intern_str(&Local, &mut budget, "z").unwrap());
    let a = Value::String(input);
    let rows = [
        matched,
        Value::Number(0.0),
        Value::Number(2.0),
        Value::Boolean(true),
        a,
        Value::Boolean(false),
        Value::Undefined,
        Value::Boolean(true),
        Value::Boolean(true),
        z,
        Value::Boolean(true),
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
    // An absent capture cannot carry a value. Check both an indexed
    // capture and the last sequential named read before publishing.
    for i in [3, 10] {
        let mut invalid = rows;
        invalid[i] = Value::Boolean(false);
        assert!(matches!(
            ready(subject.finish(&Local, &mut budget, &mut heap, &invalid)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(heap.slot_count().unwrap(), slots);
    }
    let id = ready(subject.finish(&Local, &mut budget, &mut heap, &rows))
        .unwrap()
        .unwrap();
    assert_eq!(heap.string(id).unwrap(), b"abcaza".map(u16::from));
}
/// An absent capture inserts nothing. An object converted to an
/// undefined primitive inserts the word "undefined".
#[test]
fn inline_numbered_values() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 3, 32)).unwrap();
    let input = heap.intern_str(&Local, &mut budget, "77").unwrap();
    let template = heap.intern_str(&Local, &mut budget, "$1-$2").unwrap();
    let subject = Subject {
        input,
        replacement: Replacement::Template(Value::String(template)),
    };
    let mut rows = [
        Value::Number(77.0),
        Value::Number(0.0),
        Value::Number(2.0),
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Boolean(false),
    ];
    Capture::Present(Value::Undefined)
        .write::<()>(&mut rows[3..], 0)
        .unwrap();
    Capture::Absent.write::<()>(&mut rows[3..], 1).unwrap();
    let slots = heap.slot_count().unwrap();
    let id = ready(subject.finish(&Local, &mut budget, &mut heap, &rows))
        .unwrap()
        .unwrap();
    assert_eq!(heap.string(id).unwrap(), b"undefined-".map(u16::from));
    assert_eq!(heap.slot_count().unwrap(), slots + 1);
}
/// Reusing a capture row preserves missing arguments, position and
/// arbitrary groups. An invalid capacity cannot publish spellings.
#[test]
fn argument_window() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 4, 32)).unwrap();
    let input = heap.intern_str(&Local, &mut budget, "abcdef").unwrap();
    let subject = Subject {
        input,
        replacement: Replacement::Function(ObjectId::new(0)),
    };
    let mut row = [
        Value::Boolean(true),
        Value::Number(1.0),
        Value::Number(3.0),
        Value::Undefined,
        Value::Undefined,
        Value::Undefined,
        Value::Undefined,
        Value::Undefined,
        Value::Undefined,
    ];
    for (i, value) in [
        Capture::Present(Value::Undefined),
        Capture::Absent,
        Capture::Present(Value::Number(-0.0)),
    ]
    .into_iter()
    .enumerate()
    {
        value.write::<()>(&mut row[3..], i).unwrap();
    }
    let slots = heap.slot_count().unwrap();
    assert!(matches!(
        ready(subject.arguments(&Local, &mut budget, &mut heap, &mut row[..8], Value::Null)),
        Err(Fault::Capacity)
    ));
    assert_eq!(heap.slot_count().unwrap(), slots);
    assert_eq!(
        ready(subject.arguments(&Local, &mut budget, &mut heap, &mut row, Value::Null)).unwrap(),
        7
    );
    let [
        matched,
        offset,
        word,
        missing_text,
        Value::Undefined,
        zero,
        pos,
        original,
        Value::Null,
    ] = row
    else {
        panic!()
    };
    assert_eq!(matched, word);
    assert_eq!(pos, offset);
    assert_eq!(original, Value::String(input));
    for (arg, expected) in [(word, "true"), (missing_text, "undefined"), (zero, "0")] {
        let Value::String(id) = arg else { panic!() };
        assert_eq!(
            heap.string(id).unwrap(),
            expected.encode_utf16().collect::<Vec<_>>()
        );
    }
}
