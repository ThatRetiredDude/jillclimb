#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;

use jillclimb_call::{BuiltinStep, Call, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::Kind;
use jillclimb_value::{PropertyKey, Value};

struct Realm {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
}

impl Realm {
    fn new(policy: &Policy) -> Self {
        let mut budget = Budget::new(policy);
        let mut heap = Heap::new();
        let n = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 1;
        ready(heap.reserve(&Local, &mut budget, n, 0)).unwrap();
        heap.initialize_roots(&Local, &mut budget).unwrap();
        let proto = heap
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
        heap.install_intrinsic(Intrinsic::ArrayPrototype, proto)
            .unwrap();
        Self { heap, budget }
    }

    fn string(&mut self, text: &str) -> Value {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, text.len())).unwrap();
        Value::String(
            self.heap
                .intern_str(&Local, &mut self.budget, text)
                .unwrap(),
        )
    }

    fn call(
        &mut self,
        receiver: Value,
        args: &[Value],
    ) -> Result<BuiltinStep, Fault<TryReserveError>> {
        ready(jillclimb_string_split::call(
            &Local,
            &mut self.budget,
            &mut self.heap,
            Call {
                receiver,
                args,
                new_target: None,
            },
        ))
    }

    fn parts(&mut self, receiver: Value, args: &[Value]) -> Vec<Vec<u16>> {
        let BuiltinStep::Return(Value::Object(array)) = self.call(receiver, args).unwrap() else {
            panic!()
        };
        assert_eq!(
            self.heap.prototype(array).unwrap(),
            Some(self.heap.intrinsic(Intrinsic::ArrayPrototype).unwrap())
        );
        let ObjectKind::Array {
            length,
            writable: true,
        } = self.heap.kind(array).unwrap()
        else {
            panic!()
        };
        let mut parts = Vec::new();
        for i in 0..length {
            let key = self
                .heap
                .find_index(&Local, &mut self.budget, i)
                .unwrap()
                .unwrap();
            let element = self
                .heap
                .own(&Local, &mut self.budget, array, PropertyKey::String(key))
                .unwrap()
                .unwrap();
            assert!(element.configurable && element.enumerable);
            let Kind::Data {
                value: Value::String(id),
                writable: true,
            } = element.kind
            else {
                panic!()
            };
            parts.push(self.heap.string(id).unwrap().to_vec());
        }
        parts
    }
}

/// Splits preserve empty fields, process non-overlapping matches and truncate
/// before scanning the next element when the unsigned limit is reached.
#[test]
fn boundaries() {
    let mut r = Realm::new(&Policy::default());
    for (input, separator, limit, expected) in [
        (" aba  ", " ", -1.0, vec!["", "aba", "", ""]),
        ("aaa", "aa", 2.9, vec!["", "a"]),
        ("a,b,c", ",", 4_294_967_297.0, vec!["a"]),
        ("a,b,c", ",", f64::INFINITY, vec![]),
        ("", "", 3.0, vec![]),
        ("", "x", 3.0, vec![""]),
    ] {
        let input = r.string(input);
        let separator = r.string(separator);
        let actual = r.parts(input, &[separator, Value::Number(limit)]);
        let expected: Vec<Vec<_>> = expected
            .iter()
            .map(|s| s.encode_utf16().collect())
            .collect();
        assert_eq!(actual, expected);
    }
}

/// An empty separator splits even a surrogate pair into two UTF-16 strings.
#[test]
fn units() {
    let mut r = Realm::new(&Policy::default());
    let input = r.string("𐀀");
    let separator = r.string("");
    assert_eq!(r.parts(input, &[separator]), [vec![0xd800], vec![0xdc00]]);
    assert_eq!(
        r.parts(input, &[separator, Value::Number(1.0)]),
        [vec![0xd800]]
    );
}

/// Undefined separators preserve the source. Symbol coercion still throws for a zero limit.
#[test]
fn coercion() {
    let mut r = Realm::new(&Policy::default());
    let input = r.string("undefined");
    assert_eq!(
        r.parts(input, &[]),
        ["undefined".encode_utf16().collect::<Vec<_>>()]
    );
    assert_eq!(
        r.parts(Value::Number(101.0), &[Value::Number(0.0)]),
        [vec![49], vec![49]]
    );
    ready(r.heap.reserve(&Local, &mut r.budget, 1, 0)).unwrap();
    let symbol = Value::Symbol(r.heap.create_symbol(&Local, &mut r.budget, None).unwrap());
    for (input, sep, limit) in [
        (input, symbol, Value::Number(0.0)),
        (input, Value::Null, symbol),
        (Value::Null, Value::Undefined, Value::Undefined),
    ] {
        assert_eq!(
            r.call(input, &[sep, limit]).unwrap(),
            BuiltinStep::Error(ErrorKind::Type)
        );
    }
}

/// A terminal failure during the final element rolls back all unpublished
/// properties and strings, leaving no partially observable result array.
#[test]
fn rollback() {
    let mut p = Policy::permissive();
    let input = Value::Number(10_203.0);
    let args = [Value::Number(0.0)];
    let mut full = Realm::new(&p);
    let BuiltinStep::Return(Value::Object(id)) = full.call(input, &args).unwrap() else {
        panic!()
    };
    let fuel = full.budget.used(Resource::Fuel);
    p.set(Resource::Fuel, Limit::Finite(fuel - 1));
    let mut limited = Realm::new(&p);
    assert!(matches!(
        limited.call(input, &args),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    assert!(matches!(limited.heap.kind(id), Err(Fault::InvalidState)));
    p.set(Resource::Fuel, Limit::Finite(fuel));
    let mut exact = Realm::new(&p);
    assert_eq!(
        exact.call(input, &args).unwrap(),
        BuiltinStep::Return(Value::Object(id))
    );
}
