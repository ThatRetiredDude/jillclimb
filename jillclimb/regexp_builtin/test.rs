#![cfg(test)]
#![forbid(unsafe_code)]

use std::cell::Cell;
use std::fmt;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use call::{BuiltinStep, Call, ErrorKind};
use heap::{Heap, HeapHost, HeapSlot, ObjectKind};
use intrinsic::{Intrinsic, RegExpMethod, WellKnownSymbol};
use policy::{Budget, Fault, Host, Limit, Policy, Resource};
use value::{ObjectId, StringId, Value};

struct Realm {
    host: Provider,
    heap: Heap<Provider>,
    budget: Budget,
    prototype: ObjectId,
}

impl Realm {
    fn new(policy: &Policy) -> Self {
        let host = Provider::default();
        let mut heap = Heap::new();
        let mut budget = Budget::new(policy);
        let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 8;
        run(heap.reserve(&host, &mut budget, slots, 0)).unwrap();
        heap.initialize_roots(&host, &mut budget).unwrap();
        let prototype = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        heap.install_intrinsic(Intrinsic::RegExpPrototype, prototype)
            .unwrap();
        Self {
            host,
            heap,
            budget,
            prototype,
        }
    }

    fn string(&mut self, text: &str) -> StringId {
        run(self
            .heap
            .reserve(&self.host, &mut self.budget, 1, text.len()))
        .unwrap();
        self.heap
            .intern_str(&self.host, &mut self.budget, text)
            .unwrap()
    }

    fn object(&mut self, kind: ObjectKind) -> Value {
        run(self.heap.reserve(&self.host, &mut self.budget, 1, 0)).unwrap();
        Value::Object(
            self.heap
                .create_object(&self.host, &mut self.budget, kind, Some(self.prototype))
                .unwrap(),
        )
    }

    fn invoke(
        &mut self,
        method: RegExpMethod,
        receiver: Value,
        args: &[Value],
    ) -> Result<BuiltinStep, Fault<fmt::Error>> {
        let call = Call {
            receiver,
            args,
            new_target: None,
        };
        run(regexp_builtin::call(
            &self.host,
            &mut self.budget,
            &mut self.heap,
            method,
            call,
        ))
    }

    fn text(&self, result: BuiltinStep) -> String {
        let BuiltinStep::Return(Value::String(id)) = result else {
            panic!("{result:?}")
        };
        String::from_utf16(self.heap.string(id).unwrap()).unwrap()
    }
}

#[derive(Default)]
struct Provider {
    cancelled: Cell<bool>,
}

impl Host for Provider {
    type Error = fmt::Error;
    fn cancelled(&self) -> bool {
        self.cancelled.get()
    }
}

impl HeapHost for Provider {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Vec<u16>;
    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
        Ok(vec![HeapSlot::default(); count])
    }
    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        Ok(vec![0xffff; count])
    }
}

fn run<T>(future: impl Future<Output = T>) -> T {
    let Poll::Ready(value) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("unexpected suspension");
    };
    value
}

/// Escape requires a string primitive without invoking any conversion hook.
#[test]
fn escape_type_check() {
    let mut realm = Realm::new(&Policy::default());
    let input = realm.string("a-b");
    let boxed = realm.object(ObjectKind::String(input));
    for value in [boxed, Value::Undefined, Value::Null, Value::Number(1.0)] {
        assert_eq!(
            realm.invoke(RegExpMethod::Escape, Value::Null, &[value]),
            Ok(BuiltinStep::Error(ErrorKind::Type))
        );
    }
    let result = realm
        .invoke(RegExpMethod::Escape, boxed, &[Value::String(input)])
        .unwrap();
    assert_eq!(realm.text(result), r"\x61\x2db");
    assert_eq!(
        realm.invoke(RegExpMethod::Species, boxed, &[]),
        Ok(BuiltinStep::Return(boxed))
    );
}

/// Individual accessors require internal slots, except on the original prototype.
#[test]
fn getters_check_receiver() {
    let mut realm = Realm::new(&Policy::default());
    let proto = Value::Object(realm.prototype);
    let ordinary = realm.object(ObjectKind::Ordinary);
    let source = realm.string("a/b");
    let flags = realm.string("iygv");
    let regexp = realm.object(ObjectKind::RegExp { source, flags });
    for (method, expected) in [
        (RegExpMethod::HasIndices, false),
        (RegExpMethod::Global, true),
        (RegExpMethod::IgnoreCase, true),
        (RegExpMethod::Multiline, false),
        (RegExpMethod::DotAll, false),
        (RegExpMethod::Unicode, false),
        (RegExpMethod::UnicodeSets, true),
        (RegExpMethod::Sticky, true),
    ] {
        assert_eq!(
            realm.invoke(method, regexp, &[]),
            Ok(BuiltinStep::Return(Value::Boolean(expected)))
        );
        assert_eq!(
            realm.invoke(method, proto, &[]),
            Ok(BuiltinStep::Return(Value::Undefined))
        );
        assert_eq!(
            realm.invoke(method, ordinary, &[]),
            Ok(BuiltinStep::Error(ErrorKind::Type))
        );
    }
    let result = realm.invoke(RegExpMethod::Source, regexp, &[]).unwrap();
    assert_eq!(realm.text(result), r"a\/b");
    let result = realm.invoke(RegExpMethod::Source, proto, &[]).unwrap();
    assert_eq!(realm.text(result), "(?:)");
    assert_eq!(
        realm.invoke(RegExpMethod::Source, ordinary, &[]),
        Ok(BuiltinStep::Error(ErrorKind::Type))
    );
}

/// Exhaustion and cancellation are terminal faults even under otherwise unlimited policy.
#[test]
fn meter_text_generation() {
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(4096));
    let mut realm = Realm::new(&policy);
    let input = Value::String(realm.string(&"-".repeat(1024)));
    let used = realm.budget.used(Resource::MemoryBytes);
    assert_eq!(
        realm.invoke(RegExpMethod::Escape, Value::Null, &[input]),
        Err(Fault::Exhausted(Resource::Fuel))
    );
    assert_eq!(realm.budget.used(Resource::MemoryBytes), used);
    let mut realm = Realm::new(&Policy::permissive());
    let input = Value::String(realm.string("x"));
    realm.host.cancelled.set(true);
    assert_eq!(
        realm.invoke(RegExpMethod::Escape, Value::Null, &[input]),
        Err(Fault::Cancelled)
    );
}
