#![forbid(unsafe_code)]
#![cfg(test)]

use call::{BuiltinStep, Call, ErrorKind};
use heap::Heap;
use heap_test_host::{Local, ready};
use intrinsic::UriMethod;
use policy::{Budget, Fault, Limit, Policy, Resource};
use uri_builtin::call;
use value::Value;

fn frame(args: &[Value]) -> Call<'_> {
    Call {
        receiver: Value::Null,
        new_target: None,
        args,
    }
}

fn string(heap: &mut Heap<Local>, budget: &mut Budget, text: &[u16]) -> Value {
    ready(heap.reserve(&Local, budget, 1, text.len())).unwrap();
    Value::String(heap.intern(&Local, budget, text).unwrap())
}

/// Ignore the receiver and extra arguments. The default is the primitive
/// undefined, and numeric spellings use ECMAScript decimal notation.
#[test]
fn argument_conversion() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    for (args, method, expected) in [
        (&[][..], UriMethod::DecodeUri, "undefined"),
        (
            &[Value::Number(1e21)],
            UriMethod::EncodeUriComponent,
            "1e%2B21",
        ),
        (
            &[Value::Null, Value::Boolean(true)],
            UriMethod::Unescape,
            "null",
        ),
    ] {
        let result = ready(call(&Local, &mut budget, &mut heap, method, frame(args))).unwrap();
        let BuiltinStep::Return(Value::String(id)) = result else {
            panic!("expected text, got {result:?}")
        };
        assert!(
            heap.string(id)
                .unwrap()
                .iter()
                .copied()
                .eq(expected.encode_utf16())
        );
    }
}

/// Malformed inputs and symbol conversion return different guest errors.
/// Neither error requires allocating a result buffer.
#[test]
fn guest_errors() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    let surrogate = string(&mut heap, &mut budget, &[65, 0xd800]);
    let malformed = string(&mut heap, &mut budget, &[65, 37]);
    ready(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
    let symbol = Value::Symbol(heap.create_symbol(&Local, &mut budget, None).unwrap());
    let bytes = budget.used(Resource::MemoryBytes);
    for (value, method, error) in [
        (surrogate, UriMethod::EncodeUri, ErrorKind::Uri),
        (malformed, UriMethod::DecodeUriComponent, ErrorKind::Uri),
        (symbol, UriMethod::Escape, ErrorKind::Type),
    ] {
        let result = ready(call(
            &Local,
            &mut budget,
            &mut heap,
            method,
            frame(&[value]),
        ))
        .unwrap();
        assert_eq!(result, BuiltinStep::Error(error));
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    }
}

/// Every fuel cutoff, including in the writer and interning steps,
/// must leave the transformed string unpublished.
#[test]
fn fuel_cutoffs() {
    let mut policy = Policy::permissive();
    let mut first = Budget::new(&policy);
    let mut heap = Heap::new();
    let input = string(&mut heap, &mut first, &[0xd800, 0xdc00]);
    let start = first.used(Resource::Fuel);
    let result = ready(call(
        &Local,
        &mut first,
        &mut heap,
        UriMethod::EncodeUri,
        frame(&[input]),
    ))
    .unwrap();
    let BuiltinStep::Return(Value::String(output)) = result else {
        panic!("expected URI")
    };
    let expected = heap.string(output).unwrap();
    assert!(expected.iter().copied().eq("%F0%90%80%80".encode_utf16()));
    let exact = first.used(Resource::Fuel);
    for fuel in start..=exact {
        policy.set(Resource::Fuel, Limit::Finite(fuel));
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let input = string(&mut heap, &mut budget, &[0xd800, 0xdc00]);
        let result = ready(call(
            &Local,
            &mut budget,
            &mut heap,
            UriMethod::EncodeUri,
            frame(&[input]),
        ));
        if fuel == exact {
            assert_eq!(result.unwrap(), BuiltinStep::Return(Value::String(output)));
        } else {
            assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
            assert!(matches!(heap.string(output), Err(Fault::InvalidState)));
        }
    }
}
