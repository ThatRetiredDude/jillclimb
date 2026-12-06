//! ECMAScript JSON built-ins using host-defined storage and heap prototypes.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::cell::Cell;
use std::fmt;
use std::future::{Future, pending};
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use call::{BuiltinStep, Call, ErrorKind};
use heap::{Heap, HeapHost, HeapSlot, ObjectKind};
use intrinsic::{Intrinsic, JsonMethod, WellKnownSymbol};
use json_builtin::{JsonHost, JsonRecord, call};
use policy::{Budget, Fault, Host, Policy, Resource};
use property::{Descriptor, Kind};
use value::{ObjectId, PropertyKey, StringId, Value};

#[derive(Default)]
struct TestHost {
    request: Cell<Request>,
    cancelled: Cell<bool>,
}

impl Host for TestHost {
    type Error = Refusal;

    fn cancelled(&self) -> bool {
        self.cancelled.get()
    }
}

impl HeapHost for TestHost {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Vec<u16>;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Refusal> {
        Ok(vec![HeapSlot::default(); count])
    }

    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Refusal> {
        Ok(vec![0; count])
    }
}

impl JsonHost for TestHost {
    type JsonBuffer = Vec<JsonRecord>;

    async fn json_buffer(&self, count: usize) -> Result<Self::JsonBuffer, Refusal> {
        let count = match self.request.get() {
            Request::Exact => count,
            Request::Refuse => return Err(Refusal),
            Request::Short => count - 1,
            Request::Long => count + 1,
            Request::Suspend => pending().await,
            Request::Cancel => {
                self.cancelled.set(true);
                count
            }
        };
        Ok(vec![JsonRecord::default(); count])
    }
}

#[derive(Clone, Copy, Default)]
enum Request {
    #[default]
    Exact,
    Refuse,
    Short,
    Long,
    Suspend,
    Cancel,
}

#[derive(Debug, Eq, PartialEq)]
struct Refusal;

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("test host refused JSON storage")
    }
}

impl std::error::Error for Refusal {}

struct Fixture {
    host: TestHost,
    budget: Budget,
    heap: Heap<TestHost>,
}

impl Fixture {
    fn new(policy: &Policy) -> Self {
        let host = TestHost::default();
        let mut budget = Budget::new(policy);
        let mut heap = Heap::new();
        let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 2;
        ready(heap.reserve(&host, &mut budget, slots, 0)).unwrap();
        heap.initialize_roots(&host, &mut budget).unwrap();
        let object = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        heap.install_intrinsic(Intrinsic::ObjectPrototype, object)
            .unwrap();
        let array = heap
            .create_object(
                &host,
                &mut budget,
                ObjectKind::Array {
                    length: 0,
                    writable: true,
                },
                Some(object),
            )
            .unwrap();
        heap.install_intrinsic(Intrinsic::ArrayPrototype, array)
            .unwrap();
        Self { host, budget, heap }
    }

    fn source(&mut self, text: &str) -> StringId {
        ready(
            self.heap
                .reserve(&self.host, &mut self.budget, 1, text.len()),
        )
        .unwrap();
        self.heap
            .intern_str(&self.host, &mut self.budget, text)
            .unwrap()
    }

    fn invoke(
        &mut self,
        method: JsonMethod,
        args: &[Value],
    ) -> Result<BuiltinStep, Fault<Refusal>> {
        ready(call(
            &self.host,
            &mut self.budget,
            &mut self.heap,
            method,
            arguments(args),
        ))
    }

    fn parse(&mut self, source: &str) -> Value {
        let text = self.source(source);
        let BuiltinStep::Return(value) = self
            .invoke(JsonMethod::Parse, &[Value::String(text)])
            .unwrap()
        else {
            panic!("expected JSON value")
        };
        value
    }

    fn property(&mut self, id: ObjectId, name: &str) -> Descriptor {
        let units: Vec<_> = name.encode_utf16().collect();
        let key = self
            .heap
            .find(&self.host, &mut self.budget, &units)
            .unwrap()
            .unwrap();
        self.heap
            .own(&self.host, &mut self.budget, id, PropertyKey::String(key))
            .unwrap()
            .unwrap()
    }

    fn data(&mut self, id: ObjectId, name: &str) -> Value {
        let descriptor = self.property(id, name);
        assert!(descriptor.enumerable && descriptor.configurable);
        let Kind::Data {
            value,
            writable: true,
        } = descriptor.kind
        else {
            panic!("expected writable data property")
        };
        value
    }
}

fn ready<F>(future: F) -> F::Output
where
    F: Future,
{
    let Poll::Ready(result) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("unexpected suspension");
    };
    result
}

fn arguments(args: &[Value]) -> Call<'_> {
    Call {
        receiver: Value::Undefined,
        args,
        new_target: None,
    }
}

fn object(value: Value) -> ObjectId {
    let Value::Object(id) = value else {
        panic!("expected object")
    };
    id
}

/// JSON containers get the original realm prototypes. Duplicate escaped
/// names replace existing own properties without invoking prototype setters.
#[test]
fn nested_values_and_own_properties() {
    let mut test = Fixture::new(&Policy::default());
    let text = r#"{"a":true,"\u0061":[null,-0,"\uDBFF",1e400],"__proto__":{"ok":false}}"#;
    let root = object(test.parse(text));
    assert_eq!(
        test.heap.prototype(root).unwrap(),
        Some(test.heap.intrinsic(Intrinsic::ObjectPrototype).unwrap())
    );
    let array = object(test.data(root, "a"));
    assert_eq!(
        test.heap.prototype(array).unwrap(),
        Some(test.heap.intrinsic(Intrinsic::ArrayPrototype).unwrap())
    );
    assert!(matches!(
        test.heap.kind(array).unwrap(),
        ObjectKind::Array {
            length: 4,
            writable: true
        }
    ));
    assert_eq!(test.data(array, "0"), Value::Null);
    let Value::Number(zero) = test.data(array, "1") else {
        panic!("expected number")
    };
    assert_eq!(zero.to_bits(), (-0.0_f64).to_bits());
    let Value::String(string) = test.data(array, "2") else {
        panic!("expected string")
    };
    assert_eq!(test.heap.string(string).unwrap(), [0xdbff]);
    assert_eq!(test.data(array, "3"), Value::Number(f64::INFINITY));
    let nested = object(test.data(root, "__proto__"));
    assert_eq!(test.data(nested, "ok"), Value::Boolean(false));
}

/// Parsing failures are guest syntax errors and cannot publish a partial
/// result or retain the scratch reservation.
#[test]
fn invalid_syntax_releases_records() {
    let mut test = Fixture::new(&Policy::default());
    let source = test.source(r#"{"fresh":[1,2],}"#);
    let memory = test.budget.used(Resource::MemoryBytes);
    let result = test.invoke(JsonMethod::Parse, &[Value::String(source)]);
    assert_eq!(result, Ok(BuiltinStep::Error(ErrorKind::Syntax)));
    assert_eq!(test.budget.used(Resource::MemoryBytes), memory);
    assert_eq!(
        test.parse("9007199254740993"),
        Value::Number(9_007_199_254_740_992.0)
    );
}

/// Only raw JSON objects carry the marker. Their text survives verbatim as
/// the single frozen own property of a non-extensible null-prototype object.
#[test]
fn raw_objects_are_branded_and_frozen() {
    let mut test = Fixture::new(&Policy::default());
    let text = Value::String(test.source("9007199254740993"));
    let BuiltinStep::Return(raw) = test.invoke(JsonMethod::RawJson, &[text]).unwrap() else {
        panic!("expected raw JSON")
    };
    let id = object(raw);
    assert_eq!(test.heap.prototype(id).unwrap(), None);
    assert!(!test.heap.extensible(id).unwrap());
    let descriptor = test.property(id, "rawJSON");
    assert!(descriptor.enumerable && !descriptor.configurable);
    let Kind::Data {
        value,
        writable: false,
    } = descriptor.kind
    else {
        panic!("expected frozen data property")
    };
    assert_eq!(value, text);
    let ordinary = test.parse(r#"{"rawJSON":"9007199254740993"}"#);
    for (value, expected) in [(raw, true), (ordinary, false), (text, false)] {
        assert_eq!(
            test.invoke(JsonMethod::IsRawJson, &[value]),
            Ok(BuiltinStep::Return(Value::Boolean(expected)))
        );
    }
}

/// Failed and dropped requests refund live resources and retain work.
#[test]
fn reservations_survive_suspension_and_release_on_failure() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut test = Fixture::new(&policy);
        let args = [Value::String(test.source("42"))];
        let memory = test.budget.used(Resource::MemoryBytes);
        let fuel = test.budget.used(Resource::Fuel);
        for (mode, expected) in [
            (Request::Refuse, Fault::Host(Refusal)),
            (Request::Short, Fault::Capacity),
            (Request::Long, Fault::Capacity),
        ] {
            test.host.request.set(mode);
            assert_eq!(test.invoke(JsonMethod::Parse, &args), Err(expected));
            assert_eq!(test.budget.used(Resource::MemoryBytes), memory);
            assert_eq!(test.budget.used(Resource::HostOperations), 0);
        }
        test.host.request.set(Request::Suspend);
        {
            let future = call(
                &test.host,
                &mut test.budget,
                &mut test.heap,
                JsonMethod::Parse,
                arguments(&args),
            );
            assert!(
                pin!(future)
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
        }
        assert_eq!(test.budget.used(Resource::MemoryBytes), memory);
        assert_eq!(test.budget.used(Resource::HostOperations), 0);
        assert!(test.budget.used(Resource::Fuel) > fuel);
        test.host.request.set(Request::Exact);
        assert_eq!(
            test.invoke(JsonMethod::Parse, &args),
            Ok(BuiltinStep::Return(Value::Number(42.0)))
        );
        test.host.request.set(Request::Cancel);
        assert_eq!(test.invoke(JsonMethod::Parse, &args), Err(Fault::Cancelled));
        assert_eq!(test.budget.used(Resource::MemoryBytes), memory);
        assert_eq!(test.budget.used(Resource::HostOperations), 0);
    }
}

/// Materializing and inspecting nested arrays does not add a native stack
/// frame per JSON value or consume the guest function frame quota.
#[test]
fn deep_arrays_materialize_without_guest_frames() {
    let mut policy = Policy::default();
    policy.set(Resource::Frames, policy::Limit::Finite(0));
    let mut test = Fixture::new(&policy);
    let depth = 2048;
    let mut source = "[".repeat(depth);
    source.push('1');
    source.push_str(&"]".repeat(depth));
    let mut value = test.parse(&source);
    for _ in 0..depth {
        value = test.data(object(value), "0");
    }
    assert_eq!(value, Value::Number(1.0));
}

fn stringify(test: &mut Fixture, args: &[Value]) -> Vec<u16> {
    let BuiltinStep::Return(Value::String(id)) = test.invoke(JsonMethod::Stringify, args).unwrap()
    else {
        panic!("expected JSON text")
    };
    test.heap.string(id).unwrap().to_vec()
}

/// Nonfinite numbers serialize as null, signed zeros serialize as zero, and
/// symbols and undefined have no top-level serialization.
#[test]
fn primitive_serialization() {
    let mut test = Fixture::new(&Policy::default());
    for (value, expected) in [
        (Value::Null, "null"),
        (Value::Boolean(false), "false"),
        (Value::Number(f64::INFINITY), "null"),
        (Value::Number(f64::NEG_INFINITY), "null"),
        (Value::Number(f64::NAN), "null"),
        (Value::Number(-0.0), "0"),
        (Value::Number(1.0e21), "1e+21"),
        (Value::Number(0.000_001), "0.000001"),
    ] {
        assert_eq!(
            stringify(&mut test, &[value]),
            expected.encode_utf16().collect::<Vec<_>>()
        );
    }
    ready(test.heap.reserve(&test.host, &mut test.budget, 1, 0)).unwrap();
    let symbol = test
        .heap
        .create_symbol(&test.host, &mut test.budget, None)
        .unwrap();
    for value in [Value::Symbol(symbol), Value::Undefined] {
        assert_eq!(
            test.invoke(JsonMethod::Stringify, &[value]),
            Ok(BuiltinStep::Return(Value::Undefined))
        );
    }
}

/// Serialization preserves raw spelling and quotes lone surrogates.
#[test]
fn raw_and_string_serialization() {
    let mut test = Fixture::new(&Policy::default());
    let source = Value::String(test.source("9007199254740993"));
    let BuiltinStep::Return(raw) = test.invoke(JsonMethod::RawJson, &[source]).unwrap() else {
        panic!("expected raw JSON")
    };
    assert_eq!(
        test.invoke(JsonMethod::Stringify, &[raw]),
        Ok(BuiltinStep::Return(source))
    );
    let string = test.parse(r#""\udEaD\u000a""#);
    assert_eq!(
        stringify(&mut test, &[string]),
        r#""\udead\n""#.encode_utf16().collect::<Vec<_>>()
    );
}

/// Parsing applies `ToString` first. Symbols cause `TypeError` while omitted input
/// becomes the invalid JSON spelling undefined. Numeric -0 loses its sign.
#[test]
fn primitive_input_coercion() {
    let mut test = Fixture::new(&Policy::default());
    for value in [Value::Null, Value::Boolean(true), Value::Number(42.0)] {
        assert_eq!(
            test.invoke(JsonMethod::Parse, &[value]),
            Ok(BuiltinStep::Return(value))
        );
    }
    let Ok(BuiltinStep::Return(Value::Number(zero))) =
        test.invoke(JsonMethod::Parse, &[Value::Number(-0.0)])
    else {
        panic!("expected number")
    };
    assert_eq!(zero.to_bits(), 0);
    ready(test.heap.reserve(&test.host, &mut test.budget, 1, 0)).unwrap();
    let symbol = test
        .heap
        .create_symbol(&test.host, &mut test.budget, None)
        .unwrap();
    for method in [JsonMethod::Parse, JsonMethod::RawJson] {
        assert_eq!(
            test.invoke(method, &[]),
            Ok(BuiltinStep::Error(ErrorKind::Syntax))
        );
        assert_eq!(
            test.invoke(method, &[Value::Symbol(symbol)]),
            Ok(BuiltinStep::Error(ErrorKind::Type))
        );
    }
}
