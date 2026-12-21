//! ECMAScript JSON built-ins using host-defined storage and heap prototypes.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::fmt;
use std::future::{Future, pending};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use jillclimb_bigint_store::BigInts;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, HeapSlot, ObjectKind, OwnedHeap};
use jillclimb_intrinsic::{Builtin, Intrinsic, JsonMethod, WellKnownSymbol};
use jillclimb_json_builtin::{Edit, JsonHost, JsonRecord, call};
use jillclimb_policy::{Budget, Fault, Host, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

#[derive(Default)]
struct TestHost {
    replace_text: Option<Arc<AtomicBool>>,
    reorder: bool,
    depth: Option<usize>,
    request: Mutex<Request>,
    skip: AtomicUsize,
    cancelled: Arc<AtomicBool>,
    cancel_drop: Arc<AtomicBool>,
    panic_drop: Arc<AtomicBool>,
}

impl Host for TestHost {
    type Error = Refusal;

    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl HeapHost for TestHost {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Units;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Refusal> {
        Ok(vec![HeapSlot::default(); count])
    }

    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Refusal> {
        Ok(Units {
            replace: self.replace_text.clone(),
            text: vec![0; count],
        })
    }
}

impl JsonHost for TestHost {
    type JsonBuffer = Scratch;

    fn max_json_depth(&self) -> usize {
        if let Some(replace) = &self.replace_text {
            replace.store(true, Relaxed);
        }
        self.depth.unwrap_or(usize::MAX)
    }

    async fn json_buffer(&self, count: usize) -> Result<Self::JsonBuffer, Refusal> {
        let mode = if self
            .skip
            .fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1))
            .is_ok()
        {
            Request::Exact
        } else {
            *self.request.lock().unwrap()
        };
        let count = match mode {
            Request::Exact => count,
            Request::Refuse => return Err(Refusal),
            Request::Short => count - 1,
            Request::Long => count + 1,
            Request::Suspend => pending().await,
            Request::Cancel => {
                self.cancelled.store(true, Relaxed);
                count
            }
        };
        Ok(Scratch {
            reorder: self.reorder,
            // Swap only after both scalar output rows have been filled.
            swap_at: if self.reorder && count == 4 { 4 } else { 0 },
            records: vec![JsonRecord::default(); count],
            cancelled: Arc::clone(&self.cancelled),
            cancel_drop: Arc::clone(&self.cancel_drop),
            panic_drop: Arc::clone(&self.panic_drop),
        })
    }
}

struct Units {
    replace: Option<Arc<AtomicBool>>,
    text: Vec<u16>,
}

impl AsRef<[u16]> for Units {
    fn as_ref(&self) -> &[u16] {
        // "[[[]]] " has the same length and node count as "[[],[]]".
        const DEEPER: &[u16] = &[91, 91, 91, 93, 93, 93, 32];
        if self
            .replace
            .as_ref()
            .is_some_and(|f| f.swap(false, Relaxed))
            && self.text.len() == DEEPER.len()
        {
            return DEEPER;
        }
        &self.text
    }
}

impl AsMut<[u16]> for Units {
    fn as_mut(&mut self) -> &mut [u16] {
        &mut self.text
    }
}

struct Scratch {
    reorder: bool,
    swap_at: usize,
    records: Vec<JsonRecord>,
    cancelled: Arc<AtomicBool>,
    cancel_drop: Arc<AtomicBool>,
    panic_drop: Arc<AtomicBool>,
}
impl AsRef<[JsonRecord]> for Scratch {
    fn as_ref(&self) -> &[JsonRecord] {
        &self.records
    }
}
impl AsMut<[JsonRecord]> for Scratch {
    fn as_mut(&mut self) -> &mut [JsonRecord] {
        if self.reorder
            && let [root, first, second] = self.records.as_mut_slice()
            && root.parsed().is_some()
        {
            std::mem::swap(first, second);
        }
        if self.swap_at > 0 {
            self.swap_at -= 1;
            if self.swap_at == 0 {
                self.records.swap(1, 2);
            }
        }
        &mut self.records
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        assert!(!self.panic_drop.swap(false, Relaxed), "scratch drop");
        if self.cancel_drop.swap(false, Relaxed) {
            self.cancelled.store(true, Relaxed);
        }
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
    budget: OwnedBudget,
    heap: OwnedHeap<TestHost>,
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

    fn callable(&mut self) -> ObjectId {
        ready(self.heap.reserve(&self.host, &mut self.budget, 1, 0)).unwrap();
        self.heap
            .create_object(
                &self.host,
                &mut self.budget,
                ObjectKind::Builtin(Builtin::Json(JsonMethod::Parse)),
                None,
            )
            .unwrap()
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

    fn define(&mut self, id: ObjectId, name: &str, descriptor: Descriptor) {
        let key = PropertyKey::String(self.source(name));
        ready(self.heap.reserve(&self.host, &mut self.budget, 1, 0)).unwrap();
        assert!(
            self.heap
                .define(&self.host, &mut self.budget, id, key, descriptor.into())
                .unwrap()
        );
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

/// Open containers count equally during parsing and serialization.
/// A zero bound still admits primitives and a rejected walk releases scratch.
#[test]
fn nesting_bound() {
    let mut test = Fixture::new(&Policy::permissive());
    let root = test.parse("[[{}]]");
    let source = Value::String(test.source("[[{}]]"));
    for depth in [0, 1, 2, 3, usize::MAX] {
        test.host.depth = Some(depth);
        for (method, value) in [(JsonMethod::Parse, source), (JsonMethod::Stringify, root)] {
            let before = test.budget.used(Resource::MemoryBytes);
            let step = test.invoke(method, &[value]).unwrap();
            if depth < 3 {
                assert_eq!(step, BuiltinStep::Error(ErrorKind::Range));
                assert_eq!(test.budget.used(Resource::MemoryBytes), before);
            } else {
                assert!(matches!(step, BuiltinStep::Return(_)));
            }
        }
        assert_eq!(test.parse("42"), Value::Number(42.0));
    }
}

/// String keys and values preserve line separators and escape lone surrogates.
#[test]
fn line_separators() {
    let mut test = Fixture::new(&Policy::default());
    let literal = "{\"\u{2028}\":\"\u{2029}\"}";
    let escaped = r#"{"\u2028":"\u2029"}"#;
    for input in [literal, escaped] {
        let value = test.parse(input);
        assert_eq!(
            stringify(&mut test, &[value]),
            literal.encode_utf16().collect::<Vec<_>>()
        );
    }
    let escaped = r#"{"\ud800":"\udfff"}"#;
    let value = test.parse(escaped);
    assert_eq!(
        stringify(&mut test, &[value]),
        escaped.encode_utf16().collect::<Vec<_>>()
    );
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
            *test.host.request.lock().unwrap() = mode;
            assert_eq!(test.invoke(JsonMethod::Parse, &args), Err(expected));
            assert_eq!(test.budget.used(Resource::MemoryBytes), memory);
        }
        *test.host.request.lock().unwrap() = Request::Suspend;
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
        assert!(test.budget.used(Resource::Fuel) > fuel);
        *test.host.request.lock().unwrap() = Request::Exact;
        assert_eq!(
            test.invoke(JsonMethod::Parse, &args),
            Ok(BuiltinStep::Return(Value::Number(42.0)))
        );
        *test.host.request.lock().unwrap() = Request::Cancel;
        assert_eq!(test.invoke(JsonMethod::Parse, &args), Err(Fault::Cancelled));
        assert_eq!(test.budget.used(Resource::MemoryBytes), memory);
    }
}

/// Materializing and inspecting nested arrays does not add a native stack
/// frame per JSON value or consume the guest function frame quota.
#[test]
fn deep_arrays_materialize_without_guest_frames() {
    let mut policy = Policy::default();
    policy.set(Resource::Frames, jillclimb_policy::Limit::Finite(0));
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

/// Numeric keys come first in ascending order; redefined properties keep
/// their positions. Nonenumerable and undefined members are omitted.
#[test]
fn ordinary_serialization() {
    let mut test = Fixture::new(&Policy::default());
    let value =
        test.parse(r#"{"z":1,"2":false,"1":true,"0x2":"x","1":false,"a":[{},[]],"z":"last"}"#);
    test.define(object(value), "skip", Descriptor::data(Value::Undefined));
    let mut hidden = Descriptor::data(Value::Boolean(false));
    hidden.enumerable = false;
    test.define(object(value), "hidden", hidden);
    assert_eq!(
        stringify(&mut test, &[value]),
        r#"{"1":false,"2":false,"z":"last","0x2":"x","a":[{},[]]}"#
            .encode_utf16()
            .collect::<Vec<_>>()
    );
}

/// Array holes use inherited values where present; missing or unrepresentable
/// entries serialize as null. String keys besides array indices are ignored.
#[test]
fn sparse_array_serialization() {
    let mut test = Fixture::new(&Policy::default());
    let value = test.parse("[]");
    let array = object(value);
    let prototype = test.heap.intrinsic(Intrinsic::ArrayPrototype).unwrap();
    test.define(prototype, "1", Descriptor::data(Value::Boolean(true)));
    test.define(array, "3", Descriptor::data(Value::Undefined));
    test.define(array, "ignored", Descriptor::data(value));
    assert_eq!(
        stringify(&mut test, &[value]),
        "[null,true,null,null]".encode_utf16().collect::<Vec<_>>()
    );
}

/// The replacer list deduplicates after coercing numbers, preserves supplied
/// order, and includes selected inherited and nonenumerable values.
#[test]
fn replacer_array_is_an_ordered_property_list() {
    let mut test = Fixture::new(&Policy::default());
    let value = test.parse(r#"{"b":{"x":1},"1":2,"x":3,"drop":"a"}"#);
    let list = test.parse(r#"["b","x",1,"1",true,null,"hidden","inherited"]"#);
    let mut hidden = Descriptor::data(Value::Boolean(true));
    hidden.enumerable = false;
    test.define(object(value), "hidden", hidden);
    let prototype = test.heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
    test.define(prototype, "inherited", Descriptor::data(Value::Number(4.0)));
    assert_eq!(
        stringify(&mut test, &[value, list]),
        r#"{"b":{"x":1,"inherited":4},"x":3,"1":2,"hidden":true,"inherited":4}"#
            .encode_utf16()
            .collect::<Vec<_>>()
    );
    let empty = test.parse("[]");
    assert_eq!(stringify(&mut test, &[value, empty]), [123, 125]);
}

/// Numeric indentation truncates; string indentation takes up to ten UTF-16
/// code units even if that splits a valid surrogate pair.
#[test]
fn pretty_printing() {
    let mut test = Fixture::new(&Policy::default());
    let value = test.parse(r#"{"s":[null,{}],"empty":[]}"#);
    assert_eq!(
        stringify(&mut test, &[value, Value::Undefined, Value::Number(2.9)]),
        "{\n  \"s\": [\n    null,\n    {}\n  ],\n  \"empty\": []\n}"
            .encode_utf16()
            .collect::<Vec<_>>()
    );
    let value = test.parse("[1]");
    let space = Value::String(test.source("123456789𝄞"));
    let mut expected: Vec<_> = "[\n123456789".encode_utf16().collect();
    expected.extend([0xd834, 49, 10, 93]);
    assert_eq!(
        stringify(&mut test, &[value, Value::Undefined, space]),
        expected
    );
    assert_eq!(
        stringify(
            &mut test,
            &[value, Value::Undefined, Value::Number(f64::INFINITY)]
        ),
        "[\n          1\n]".encode_utf16().collect::<Vec<_>>()
    );
}

/// A repeated reference outside the active ancestor chain is harmless.
#[test]
fn shared_references_and_cycles() {
    let mut test = Fixture::new(&Policy::default());
    let root = test.parse("[{}]");
    let child = test.data(object(root), "0");
    test.define(object(root), "1", Descriptor::data(child));
    assert_eq!(
        stringify(&mut test, &[root]),
        "[{},{}]".encode_utf16().collect::<Vec<_>>()
    );
    test.define(object(child), "parent", Descriptor::data(root));
    let memory = test.budget.used(Resource::MemoryBytes);
    assert_eq!(
        test.invoke(JsonMethod::Stringify, &[root]),
        Ok(BuiltinStep::Error(ErrorKind::Type))
    );
    assert_eq!(test.budget.used(Resource::MemoryBytes), memory);
    let omit = test.parse("[]");
    assert_eq!(
        stringify(&mut test, &[root, omit]),
        "[{},{}]".encode_utf16().collect::<Vec<_>>()
    );
}

/// Interrupting a growth request releases the old and prospective buffers
/// without changing the graph. A subsequent host-authorized retry succeeds.
#[test]
fn scratch_growth_is_fallible() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut test = Fixture::new(&policy);
        let args = [test.parse("[0,[1],2]")];
        let memory = test.budget.used(Resource::MemoryBytes);
        for (mode, error) in [
            (Request::Refuse, Fault::Host(Refusal)),
            (Request::Short, Fault::Capacity),
            (Request::Long, Fault::Capacity),
        ] {
            test.host.skip.store(2, Relaxed);
            *test.host.request.lock().unwrap() = mode;
            assert_eq!(test.invoke(JsonMethod::Stringify, &args), Err(error));
            assert_eq!(test.budget.used(Resource::MemoryBytes), memory);
        }
        test.host.skip.store(2, Relaxed);
        *test.host.request.lock().unwrap() = Request::Suspend;
        {
            let future = call(
                &test.host,
                &mut test.budget,
                &mut test.heap,
                JsonMethod::Stringify,
                arguments(&args),
            );
            assert!(
                pin!(future)
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
        }
        assert_eq!(test.budget.used(Resource::MemoryBytes), memory);
        *test.host.request.lock().unwrap() = Request::Exact;
        assert_eq!(
            stringify(&mut test, &args),
            "[0,[1],2]".encode_utf16().collect::<Vec<_>>()
        );
    }
}

/// The native stack stays independent of the number of nested arrays in
/// both directions, including materialization and serialization.
#[test]
fn deep_round_trip_on_small_native_stack() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut test = Fixture::new(&Policy::default());
            let mut text = "[".repeat(2048);
            text.push('1');
            text.push_str(&"]".repeat(2048));
            let root = test.parse(&text);
            assert_eq!(
                stringify(&mut test, &[root]),
                text.encode_utf16().collect::<Vec<_>>()
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Interrupted sparse reads must not leave temporary index names behind.
#[test]
fn interrupted_sparse_walk() {
    let mut test = Fixture::new(&Policy::default());
    let root = test.parse("[]");
    test.define(object(root), "20", Descriptor::data(Value::Null));
    assert!(
        test.heap
            .find_index(&test.host, &mut test.budget, 10)
            .unwrap()
            .is_none()
    );
    test.host.skip.store(5, Relaxed);
    *test.host.request.lock().unwrap() = Request::Refuse;
    assert_eq!(
        test.invoke(JsonMethod::Stringify, &[root]),
        Err(Fault::Host(Refusal))
    );
    assert!(
        test.heap
            .find_index(&test.host, &mut test.budget, 10)
            .unwrap()
            .is_none()
    );
}

/// A numeric property list must not publish a name before a refused
/// serialization request, even if no object could use that name.
#[test]
fn interrupted_numeric_replacer() {
    let mut test = Fixture::new(&Policy::permissive());
    let list = test.parse("[99]");
    assert!(
        test.heap
            .find_index(&test.host, &mut test.budget, 99)
            .unwrap()
            .is_none()
    );
    *test.host.request.lock().unwrap() = Request::Refuse;
    assert_eq!(
        test.invoke(JsonMethod::Stringify, &[Value::Null, list]),
        Err(Fault::Host(Refusal))
    );
    assert!(
        test.heap
            .find_index(&test.host, &mut test.budget, 99)
            .unwrap()
            .is_none()
    );
}

/// A numeric replacer reads inherited virtual string indices without
/// publishing their temporary names in the realm.
#[test]
fn inherited_virtual_index() {
    let mut test = Fixture::new(&Policy::default());
    let list = test.parse("[12,12]");
    let text = test.source("abcdefghijklM");
    ready(test.heap.reserve(&test.host, &mut test.budget, 2, 0)).unwrap();
    let parent = test
        .heap
        .create_object(&test.host, &mut test.budget, ObjectKind::String(text), None)
        .unwrap();
    let child = test
        .heap
        .create_object(
            &test.host,
            &mut test.budget,
            ObjectKind::Ordinary,
            Some(parent),
        )
        .unwrap();
    assert_eq!(
        stringify(&mut test, &[Value::Object(child), list]),
        r#"{"12":"M"}"#.encode_utf16().collect::<Vec<_>>()
    );
    assert!(
        test.heap
            .find_index(&test.host, &mut test.budget, 12)
            .unwrap()
            .is_none()
    );
}

/// A refused parse and invalid raw input must not intern temporary
/// primitive spellings, even with quotas disabled.
#[test]
fn input_spelling_is_temporary() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut test = Fixture::new(&policy);
        *test.host.request.lock().unwrap() = Request::Refuse;
        assert_eq!(
            test.invoke(JsonMethod::Parse, &[Value::Number(123.0)]),
            Err(Fault::Host(Refusal))
        );
        assert!(
            test.heap
                .find_index(&test.host, &mut test.budget, 123)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            test.invoke(JsonMethod::RawJson, &[Value::Undefined]),
            Ok(BuiltinStep::Error(ErrorKind::Syntax))
        );
        assert!(
            test.heap
                .find(&test.host, &mut test.budget, &b"undefined".map(u16::from))
                .unwrap()
                .is_none()
        );
        *test.host.request.lock().unwrap() = Request::Exact;
        let BuiltinStep::Return(raw) = test
            .invoke(JsonMethod::RawJson, &[Value::Number(123.0)])
            .unwrap()
        else {
            panic!("expected a raw JSON object")
        };
        assert_eq!(stringify(&mut test, &[raw]), [49, 50, 51]);
    }
}

/// Interruptions between integer formatting and the first callback must
/// discard both the decimal digits and the tentative root holder.
#[test]
fn integer_input_publication() {
    let digits: Vec<_> = i128::MIN.to_string().encode_utf16().collect();
    for policy in [Policy::default(), Policy::permissive()] {
        let mut test = Fixture::new(&policy);
        let mut integers = BigInts::new();
        let id = ready(integers.intern_i128(
            &jillclimb_heap_test_host::Local,
            &mut test.budget,
            i128::MIN,
        ))
        .unwrap();
        let args = [Value::BigInt(id), Value::Object(test.callable())];
        ready(test.heap.reserve(&test.host, &mut test.budget, 32, 256)).unwrap();
        let mut scope = jillclimb_json_builtin::WorkScope::new(&mut test.budget);
        let (budget, work) = scope.split();
        let memory = budget.used(Resource::MemoryBytes);
        for skip in [0, 1] {
            for request in [
                Request::Refuse,
                Request::Short,
                Request::Long,
                Request::Suspend,
            ] {
                test.host.skip.store(skip, Relaxed);
                *test.host.request.lock().unwrap() = request;
                {
                    let future = jillclimb_json_builtin::begin(
                        jillclimb_json_builtin::Context::new(&test.host, budget, &mut integers)
                            .unwrap(),
                        budget,
                        &mut test.heap,
                        work,
                        JsonMethod::Parse,
                        arguments(&args),
                    );
                    let result = pin!(future).poll(&mut Context::from_waker(Waker::noop()));
                    match request {
                        Request::Refuse => {
                            assert!(matches!(result, Poll::Ready(Err(Fault::Host(Refusal)))))
                        }
                        Request::Suspend => assert!(result.is_pending()),
                        _ => assert!(matches!(result, Poll::Ready(Err(Fault::Capacity)))),
                    }
                }
                assert_eq!(work.end(), 0);
                assert_eq!(budget.used(Resource::MemoryBytes), memory);
                assert!(
                    test.heap
                        .find(&test.host, budget, &digits)
                        .unwrap()
                        .is_none()
                );
            }
        }
        *test.host.request.lock().unwrap() = Request::Exact;
        let result = ready(jillclimb_json_builtin::begin(
            jillclimb_json_builtin::Context::new(&test.host, budget, &mut integers).unwrap(),
            budget,
            &mut test.heap,
            work,
            JsonMethod::Parse,
            arguments(&args[..1]),
        ))
        .unwrap();
        assert!(matches!(
            result,
            CallStep::Complete(BuiltinStep::Return(Value::Number(_)))
        ));
        assert!(
            test.heap
                .find(&test.host, budget, &digits)
                .unwrap()
                .is_none()
        );
        let result = ready(jillclimb_json_builtin::begin(
            jillclimb_json_builtin::Context::new(&test.host, budget, &mut integers).unwrap(),
            budget,
            &mut test.heap,
            work,
            JsonMethod::RawJson,
            arguments(&args),
        ))
        .unwrap();
        assert!(matches!(
            result,
            CallStep::Complete(BuiltinStep::Return(Value::Object(_)))
        ));
        assert!(
            test.heap
                .find(&test.host, budget, &digits)
                .unwrap()
                .is_some()
        );
    }
}

/// Object conversion requests the string hint and forwards the original
/// exception or consumes the returned primitive as JSON text.
#[test]
fn conversion_precedes_json_syntax() {
    let mut test = Fixture::new(&Policy::default());
    let (input, function) = coercible_input(&mut test);
    let params = [input];
    for (method, response) in [
        (JsonMethod::Parse, Err(input)),
        (JsonMethod::Parse, Ok(Value::Boolean(false))),
        (JsonMethod::RawJson, Ok(Value::Number(27.0))),
    ] {
        let mut scope = jillclimb_json_builtin::WorkScope::new(&mut test.budget);
        let (budget, work) = scope.split();
        let step = ready(jillclimb_json_builtin::begin(
            &test.host,
            budget,
            &mut test.heap,
            work,
            method,
            arguments(&params),
        ))
        .unwrap();
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        } = step
        else {
            panic!("{step:?}")
        };
        assert_eq!(callee, function);
        assert_eq!(receiver, input);
        let [Value::String(hint)] = args.as_ref() else {
            panic!("missing hint")
        };
        assert_eq!(test.heap.string(*hint).unwrap(), b"string".map(u16::from));
        let step = ready(jillclimb_json_builtin::resume(
            &test.host,
            budget,
            &mut test.heap,
            work,
            resume,
            response,
        ))
        .unwrap();
        let CallStep::Complete(outcome) = step else {
            panic!("{step:?}")
        };
        drop(scope);
        match response {
            Err(thrown) => assert_eq!(outcome, BuiltinStep::Throw(thrown)),
            Ok(value) if method == JsonMethod::Parse => {
                assert_eq!(outcome, BuiltinStep::Return(value))
            }
            Ok(_) => {
                let BuiltinStep::Return(raw) = outcome else {
                    panic!("{outcome:?}")
                };
                assert_eq!(stringify(&mut test, &[raw]), [50, 55]);
            }
        }
    }
}

/// Nested calls reuse capacity without consuming an enclosing frame's
/// records. Dropping an interrupted evaluation refunds the whole buffer.
#[test]
fn scoped_work() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut test = Fixture::new(&policy);
        let value = test.parse(r#"{"x":[1,2]}"#);
        let list = test.parse(r#"["x"]"#);
        let params = [value, list];
        ready(test.heap.reserve(&test.host, &mut test.budget, 2, 32)).unwrap();
        let memory = test.budget.used(Resource::MemoryBytes);
        {
            let mut scope = jillclimb_json_builtin::WorkScope::new(&mut test.budget);
            let (budget, work) = scope.split();
            for _ in 0..2 {
                ready(work.push(&test.host, budget, Edit::Empty)).unwrap();
            }
            let outer = 0..work.end();
            *test.host.request.lock().unwrap() = Request::Suspend;
            {
                let future = jillclimb_json_builtin::begin(
                    &test.host,
                    budget,
                    &mut test.heap,
                    work,
                    JsonMethod::Stringify,
                    arguments(&params),
                );
                assert!(
                    pin!(future)
                        .poll(&mut Context::from_waker(Waker::noop()))
                        .is_pending()
                );
            }
            assert_eq!(work.end(), outer.end);
            *test.host.request.lock().unwrap() = Request::Exact;
            let step = ready(jillclimb_json_builtin::begin(
                &test.host,
                budget,
                &mut test.heap,
                work,
                JsonMethod::Stringify,
                arguments(&params),
            ))
            .unwrap();
            let CallStep::Complete(BuiltinStep::Return(Value::String(result))) = step else {
                panic!("{step:?}")
            };
            assert_eq!(
                test.heap.string(result).unwrap(),
                r#"{"x":[1,2]}"#.encode_utf16().collect::<Vec<_>>()
            );
            assert_eq!(work.end(), outer.end);
            assert_eq!(work.records(outer).unwrap().len(), 2);
            assert!(budget.used(Resource::MemoryBytes) > memory);
        }
        assert_eq!(test.budget.used(Resource::MemoryBytes), memory);
    }
}

/// Refusing or dropping a scratch request after materialization and
/// before the first reviver must not publish the parsed graph or its keys.
#[test]
fn first_reviver_stays_transactional() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut test = Fixture::new(&policy);
        let params = [
            Value::String(test.source(r#"{"unpublished":[0]}"#)),
            Value::Object(test.callable()),
        ];
        ready(test.heap.reserve(&test.host, &mut test.budget, 32, 64)).unwrap();
        let mut scope = jillclimb_json_builtin::WorkScope::new(&mut test.budget);
        let (budget, work) = scope.split();
        let memory = budget.used(Resource::MemoryBytes);
        for skip in [1, 2] {
            for request in [
                Request::Refuse,
                Request::Short,
                Request::Long,
                Request::Suspend,
            ] {
                test.host.skip.store(skip, Relaxed);
                *test.host.request.lock().unwrap() = request;
                {
                    let future = jillclimb_json_builtin::begin(
                        &test.host,
                        budget,
                        &mut test.heap,
                        work,
                        JsonMethod::Parse,
                        arguments(&params),
                    );
                    let result = pin!(future).poll(&mut Context::from_waker(Waker::noop()));
                    match request {
                        Request::Refuse => {
                            assert!(matches!(result, Poll::Ready(Err(Fault::Host(Refusal)))))
                        }
                        Request::Suspend => assert!(result.is_pending()),
                        _ => assert!(matches!(result, Poll::Ready(Err(Fault::Capacity)))),
                    }
                }
                assert_eq!(work.end(), 0);
                assert_eq!(budget.used(Resource::MemoryBytes), memory);
                assert!(
                    test.heap
                        .find(&test.host, budget, &b"unpublished".map(u16::from))
                        .unwrap()
                        .is_none()
                );
            }
        }
        *test.host.request.lock().unwrap() = Request::Exact;
        let step = ready(jillclimb_json_builtin::begin(
            &test.host,
            budget,
            &mut test.heap,
            work,
            JsonMethod::Parse,
            arguments(&params),
        ))
        .unwrap();
        assert!(matches!(step, CallStep::Call { .. }));
        drop(scope);
        assert_eq!(test.budget.used(Resource::MemoryBytes), memory);
    }
}

/// Drop the future halfway through sizing, parsing and decoding the value.
/// No phase can overspend, publish the object or retain the scratch array.
#[test]
fn json_dropped_while_waiting() {
    let text = format!(r#"{{"k":"{}"}}"#, "\\u0061".repeat(1024));
    let prepare = |policy: &Policy| {
        let mut test = Fixture::new(policy);
        let input = Value::String(test.source(&text));
        ready(
            test.heap
                .reserve(&test.host, &mut test.budget, 8, text.len()),
        )
        .unwrap();
        test.budget.start_execution();
        (test, input)
    };
    for policy in [Policy::default(), Policy::permissive()] {
        let start = prepare(&policy).0.budget.used(Resource::Fuel);
        for pass in 0..3 {
            let mut capped = policy.clone();
            let limit = start + (pass * text.len()) + text.len() / 2;
            capped.set(Resource::Fuel, jillclimb_policy::Limit::Finite(limit));
            let (mut test, input) = prepare(&capped);
            let slots = test.heap.slot_count().unwrap();
            let memory = test.budget.used(Resource::MemoryBytes);
            {
                let args = [input];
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
            let used = test.budget.used(Resource::Fuel);
            assert!(
                start < used && used <= limit,
                "used: {used}, limit: {limit}"
            );
            assert_eq!(test.budget.used(Resource::MemoryBytes), memory);
            assert_eq!(test.heap.slot_count().unwrap(), slots);
        }
    }
}

/// Exhaustion during scanning, decoding or property creation is terminal.
/// No shorter fuel allowance can publish part of either kind of object.
#[test]
fn object_publication_requires_the_full_fuel_charge() {
    for policy in [Policy::default(), Policy::permissive()] {
        for (method, text) in [
            (JsonMethod::Parse, r#"{"x":"\ud800"}"#),
            (JsonMethod::RawJson, "1e400"),
        ] {
            let prepare = |policy: &Policy| {
                let mut test = Fixture::new(policy);
                let argument = Value::String(test.source(text));
                ready(test.heap.reserve(&test.host, &mut test.budget, 8, 16)).unwrap();
                (test, argument)
            };
            let (mut test, input) = prepare(&policy);
            let start = test.budget.used(Resource::Fuel);
            let BuiltinStep::Return(value) = test.invoke(method, &[input]).unwrap() else {
                panic!("expected a complete object")
            };
            let finish = test.budget.used(Resource::Fuel);
            assert!(finish > start);
            assert_eq!(
                stringify(&mut test, &[value]),
                text.encode_utf16().collect::<Vec<_>>()
            );
            for limit in start..=finish {
                let mut ceiling = policy.clone();
                ceiling.set(Resource::Fuel, jillclimb_policy::Limit::Finite(limit));
                let (mut test, input) = prepare(&ceiling);
                let slots = test.heap.slot_count().unwrap();
                let memory = test.budget.used(Resource::MemoryBytes);
                let result = test.invoke(method, &[input]);
                assert_eq!(test.budget.used(Resource::MemoryBytes), memory);
                if limit == finish {
                    assert!(matches!(result, Ok(BuiltinStep::Return(Value::Object(_)))));
                    assert_eq!(test.budget.used(Resource::Fuel), limit);
                    assert!(test.heap.slot_count().unwrap() > slots);
                } else {
                    assert_eq!(result, Err(Fault::Exhausted(Resource::Fuel)));
                    assert_eq!(test.heap.slot_count().unwrap(), slots);
                    assert_eq!(
                        test.budget.status::<Refusal>(),
                        Err(Fault::Exhausted(Resource::Fuel))
                    );
                }
            }
        }
    }
}

/// Every reviver on a deep chain runs in postorder without growing
/// the native stack, including callbacks on the ancestor containers.
#[test]
fn deep_postorder_callbacks() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut test = Fixture::new(&Policy::default());
            let depth = 4096;
            let input = format!("{}0{}", "[".repeat(depth), "]".repeat(depth));
            let params = [
                Value::String(test.source(&input)),
                Value::Object(test.callable()),
            ];
            let mut scope = jillclimb_json_builtin::WorkScope::new(&mut test.budget);
            let (budget, work) = scope.split();
            let mut step = ready(jillclimb_json_builtin::begin(
                &test.host,
                budget,
                &mut test.heap,
                work,
                JsonMethod::Parse,
                arguments(&params),
            ))
            .unwrap();
            for position in 0..=depth {
                let CallStep::Call {
                    args: jillclimb_call::Arguments::Three([_, value, _]),
                    resume,
                    ..
                } = step
                else {
                    panic!("missing callback {position}")
                };
                if position == 0 {
                    assert_eq!(value, Value::Number(0.0));
                } else {
                    assert!(matches!(value, Value::Object(_)));
                }
                step = ready(jillclimb_json_builtin::resume(
                    &test.host,
                    budget,
                    &mut test.heap,
                    work,
                    resume,
                    Ok(value),
                ))
                .unwrap();
            }
            assert!(matches!(
                step,
                CallStep::Complete(BuiltinStep::Return(Value::Object(_)))
            ));
            assert_eq!(work.end(), 0);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Cancellation while releasing the root scratch buffer must override
/// both a guest return and a guest throw under either policy preset.
#[test]
fn cancellation_during_final_reviver_cleanup() {
    let mut missed = Vec::new();
    for policy in [Policy::default(), Policy::permissive()] {
        for reply in [Ok(Value::Boolean(true)), Err(Value::Null)] {
            let mut t = Fixture::new(&policy);
            let params = [Value::String(t.source("true")), Value::Object(t.callable())];
            ready(t.heap.reserve(&t.host, &mut t.budget, 32, 64)).unwrap();
            let mut scope = jillclimb_json_builtin::WorkScope::new(&mut t.budget);
            let (budget, work) = scope.split();
            let before = budget.used(Resource::MemoryBytes);
            let step = ready(jillclimb_json_builtin::begin(
                &t.host,
                budget,
                &mut t.heap,
                work,
                JsonMethod::Parse,
                arguments(&params),
            ))
            .unwrap();
            let CallStep::Call { resume, .. } = step else {
                panic!()
            };
            t.host.cancel_drop.store(true, Relaxed);
            let result = ready(jillclimb_json_builtin::resume(
                &t.host,
                budget,
                &mut t.heap,
                work,
                resume,
                reply,
            ));
            assert_eq!(work.end(), 0);
            assert_eq!(budget.used(Resource::MemoryBytes), before);
            assert!(t.host.cancelled.swap(false, Relaxed));
            if !matches!(result, Err(Fault::Cancelled))
                || !matches!(budget.status::<Refusal>(), Err(Fault::Cancelled))
            {
                missed.push(result);
            }
        }
    }
    assert!(missed.is_empty(), "{missed:?}");
}

/// Destruction of parse or render storage can cancel the request.
/// No new name or output string becomes visible in that case.
#[test]
fn cleanup_precedes_publication() {
    for policy in [Policy::default(), Policy::permissive()] {
        for method in [JsonMethod::Parse, JsonMethod::Stringify] {
            let mut test = Fixture::new(&policy);
            let (value, private) = if method == JsonMethod::Parse {
                (Value::String(test.source(r#"{"fresh":1}"#)), "fresh")
            } else {
                (Value::Number(987_654.0), "987654")
            };
            ready(test.heap.reserve(&test.host, &mut test.budget, 32, 64)).unwrap();
            let before = test.budget.used(Resource::MemoryBytes);
            test.host.cancel_drop.store(true, Relaxed);
            assert_eq!(test.invoke(method, &[value]), Err(Fault::Cancelled));
            assert_eq!(test.budget.used(Resource::MemoryBytes), before);
            assert!(test.host.cancelled.swap(false, Relaxed));
            assert!(matches!(
                test.budget.status::<Refusal>(),
                Err(Fault::Cancelled)
            ));
            let key: Vec<_> = private.encode_utf16().collect();
            let mut inspection = Budget::new(&policy);
            assert!(
                test.heap
                    .find(&test.host, &mut inspection, &key)
                    .unwrap()
                    .is_none()
            );
        }
    }
}

/// The root holder is staged only after continuation storage succeeds.
/// Cancellation at completion cannot publish the final serialized text.
#[test]
fn callable_replacer_storage_and_cleanup() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut t = Fixture::new(&policy);
        let args = [Value::Number(3.0), Value::Object(t.callable())];
        ready(t.heap.reserve(&t.host, &mut t.budget, 16, 32)).unwrap();
        let expected = t
            .heap
            .batch()
            .create_object(&t.host, &mut t.budget, ObjectKind::Ordinary, None)
            .unwrap();
        let mut scope = jillclimb_json_builtin::WorkScope::new(&mut t.budget);
        let (budget, work) = scope.split();
        let before = budget.used(Resource::MemoryBytes);
        for request in [
            Request::Refuse,
            Request::Short,
            Request::Long,
            Request::Suspend,
        ] {
            *t.host.request.lock().unwrap() = request;
            {
                let future = jillclimb_json_builtin::begin(
                    &t.host,
                    budget,
                    &mut t.heap,
                    work,
                    JsonMethod::Stringify,
                    arguments(&args),
                );
                let result = pin!(future).poll(&mut Context::from_waker(Waker::noop()));
                match request {
                    Request::Refuse => {
                        assert!(matches!(result, Poll::Ready(Err(Fault::Host(Refusal)))))
                    }
                    Request::Suspend => assert!(result.is_pending()),
                    _ => assert!(matches!(result, Poll::Ready(Err(Fault::Capacity)))),
                }
            }
            assert!(matches!(t.heap.kind(expected), Err(Fault::InvalidState)));
            assert_eq!(work.end(), 0);
            assert_eq!(budget.used(Resource::MemoryBytes), before);
        }
        *t.host.request.lock().unwrap() = Request::Exact;
        let step = ready(jillclimb_json_builtin::begin(
            &t.host,
            budget,
            &mut t.heap,
            work,
            JsonMethod::Stringify,
            arguments(&args),
        ))
        .unwrap();
        let CallStep::Call {
            receiver, resume, ..
        } = step
        else {
            panic!("{step:?}")
        };
        assert_eq!(receiver, Value::Object(expected));
        t.host.cancel_drop.store(true, Relaxed);
        let step = ready(jillclimb_json_builtin::resume(
            &t.host,
            budget,
            &mut t.heap,
            work,
            resume,
            Ok(Value::Number(234_567.0)),
        ));
        assert!(matches!(step, Err(Fault::Cancelled)));
        assert_eq!(work.end(), 0);
        assert_eq!(budget.used(Resource::MemoryBytes), before);
        assert!(t.host.cancelled.swap(false, Relaxed));
        let mut inspection = Budget::new(&policy);
        assert!(
            t.heap
                .find_index(&t.host, &mut inspection, 234_567)
                .unwrap()
                .is_none()
        );
    }
}

/// Original rows and suspended revivers must fit their scratch and VM slot budgets.
#[test]
fn compact_json_records() {
    const MAX_RECORD_BYTES: usize = 96;
    assert!(size_of::<jillclimb_json_builtin::Resume>() <= 160);
    assert!(size_of::<jillclimb_json_builtin::JsonRecord>() <= MAX_RECORD_BYTES);
}

/// A changed mutable host view cannot replace measured parse tokens.
#[test]
fn materialize_measured_records() {
    let mut test = Fixture::new(&Policy::default());
    test.host.reorder = true;
    let root = object(test.parse(r#"{"x":false,"x":true}"#));
    assert_eq!(test.data(root, "x"), Value::Boolean(true));
}

/// Admission must parse the same text whose depth satisfied the host bound.
#[test]
fn parse_measured_depth() {
    let mut test = Fixture::new(&Policy::default());
    test.host.replace_text = Some(Arc::new(AtomicBool::new(false)));
    test.host.depth = Some(2);
    let root = object(test.parse("[[],[]]"));
    let ObjectKind::Array { length, .. } = test.heap.kind(root).unwrap() else {
        panic!("expected an array")
    };
    assert_eq!(length, 2);
}

/// An equal live charge in another account cannot pay for or refund this scratch.
#[test]
fn scratch_belongs_to_the_budget_borrowed_by_its_scope() {
    use jillclimb_json_builtin::WorkScope;

    let host = TestHost::default();
    let policy = Policy::default();
    let mut left = Budget::new(&policy);
    let mut right = Budget::new(&policy);
    {
        let mut a = WorkScope::new(&mut left);
        let mut b = WorkScope::new(&mut right);
        let (owner, work) = a.split();
        let (other, separate) = b.split();
        ready(work.push(&host, owner, Edit::Empty)).unwrap();
        ready(separate.push(&host, other, Edit::Empty)).unwrap();
        let live = owner.used(Resource::MemoryBytes);
        assert_ne!(live, 0);
        assert_eq!(other.used(Resource::MemoryBytes), live);
        let fuel = other.used(Resource::Fuel);

        let refund = work.truncate::<Refusal>(other, 0);
        assert_eq!(other.used(Resource::MemoryBytes), live);
        assert!(matches!(refund, Err(Fault::InvalidState)));
        assert!(matches!(
            ready(work.push(&host, other, Edit::Empty)),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            work.set(&host, other, 0, Edit::Empty),
            Err(Fault::InvalidState)
        ));
        let mut heap = Heap::new();
        assert!(matches!(
            ready(jillclimb_json_builtin::begin(
                &host,
                other,
                &mut heap,
                work,
                JsonMethod::IsRawJson,
                arguments(&[]),
            )),
            Err(Fault::InvalidState)
        ));
        assert_eq!(other.used(Resource::Fuel), fuel);
        assert_eq!(work.end(), 1);
        assert_eq!(owner.used(Resource::MemoryBytes), live);
        ready(work.push(&host, owner, Edit::Empty)).unwrap();
    }
    assert_eq!(left.used(Resource::MemoryBytes), 0);
    assert_eq!(right.used(Resource::MemoryBytes), 0);
    left.check(&host).unwrap();
    right.check(&host).unwrap();
}

// A peer table can hold a different decimal input at the same guest ID.
#[test]
fn integer_input_requires_its_payer() {
    let mut owner = Fixture::new(&Policy::default());
    let mut peer = Fixture::new(&Policy::default());
    let host = jillclimb_heap_test_host::Local;
    let mut source = BigInts::new();
    let mut another = BigInts::new();
    let id = ready(source.intern_i128(&host, &mut owner.budget, 12)).unwrap();
    let peer_id = ready(another.intern_i128(&host, &mut peer.budget, 37)).unwrap();
    assert_eq!(id.index(), peer_id.index());
    assert_ne!(id, peer_id);
    let args = [Value::BigInt(id), Value::Object(owner.callable())];
    // Matching the peer meter and records still cannot claim this heap.
    {
        let mut records = jillclimb_json_builtin::WorkScope::new(&mut peer.budget);
        let (budget, work) = records.split();
        assert!(matches!(
            work.begin(
                budget,
                &mut owner.heap,
                &jillclimb_json_builtin::Context::from(&owner.host)
            ),
            Err(Fault::InvalidState)
        ));
    }
    let mut scope = jillclimb_json_builtin::WorkScope::new(&mut owner.budget);
    let (budget, work) = scope.split();
    let usage = |budget: &Budget, end| {
        (
            budget.used(Resource::Fuel),
            budget.used(Resource::MemoryBytes),
            end,
        )
    };
    let before = usage(budget, work.end());
    assert!(matches!(
        jillclimb_json_builtin::Context::new(&owner.host, budget, &mut another),
        Err(Fault::InvalidState)
    ));
    let wrong =
        jillclimb_json_builtin::Context::new(&owner.host, &mut peer.budget, &mut another).unwrap();
    let got = ready(jillclimb_json_builtin::begin(
        wrong,
        budget,
        &mut owner.heap,
        work,
        JsonMethod::Parse,
        arguments(&args),
    ));
    assert!(matches!(got, Err(Fault::InvalidState)));
    assert_eq!(usage(budget, work.end()), before);
    assert_eq!(work.end(), 0);
    let right = jillclimb_json_builtin::Context::new(&owner.host, budget, &mut source).unwrap();
    let CallStep::Call {
        args: callback,
        resume,
        ..
    } = ready(jillclimb_json_builtin::begin(
        right,
        budget,
        &mut owner.heap,
        work,
        JsonMethod::Parse,
        arguments(&args),
    ))
    .unwrap()
    else {
        panic!("missing reviver")
    };
    assert_eq!(callback.as_ref().get(1), Some(&Value::Number(12.0)));

    // A peer context cannot claim the callback records before a valid retry.
    let wrong =
        jillclimb_json_builtin::Context::new(&owner.host, &mut peer.budget, &mut another).unwrap();
    let before = usage(budget, work.end());
    assert!(matches!(
        ready(jillclimb_json_builtin::resume(
            wrong,
            budget,
            &mut owner.heap,
            work,
            resume,
            Ok(Value::Number(37.0)),
        )),
        Err(Fault::InvalidState)
    ));
    assert_eq!(usage(budget, work.end()), before);
    let right = jillclimb_json_builtin::Context::new(&owner.host, budget, &mut source).unwrap();
    assert!(matches!(
        ready(jillclimb_json_builtin::resume(
            right,
            budget,
            &mut owner.heap,
            work,
            resume,
            Ok(Value::Number(12.0)),
        )),
        Ok(CallStep::Complete(BuiltinStep::Return(Value::Number(12.0))))
    ));
    assert_eq!(work.end(), 0);
}

/// Relocating serialized elements must not change the returned JSON.
#[test]
fn moved_parts() {
    let mut test = Fixture::new(&Policy::default());
    let value = test.parse("[5,6,7]");
    let memory = test.budget.used(Resource::MemoryBytes);
    test.host.reorder = true;
    assert!(matches!(
        test.invoke(JsonMethod::Stringify, &[value]),
        Err(Fault::InvalidState)
    ));
    assert_eq!(test.budget.used(Resource::MemoryBytes), memory);
    test.host.reorder = false;
    assert_eq!(
        stringify(&mut test, &[value]),
        "[5,6,7]".encode_utf16().collect::<Vec<_>>()
    );
}

fn coercible_input(test: &mut Fixture) -> (Value, ObjectId) {
    let input = test.parse("{}");
    let function = test.callable();
    ready(test.heap.reserve(
        &test.host,
        &mut test.budget,
        3,
        WellKnownSymbol::ToPrimitive.description().len(),
    ))
    .unwrap();
    let hook = test
        .heap
        .create_well_known(&test.host, &mut test.budget, WellKnownSymbol::ToPrimitive)
        .unwrap();
    assert!(
        test.heap
            .define(
                &test.host,
                &mut test.budget,
                object(input),
                PropertyKey::Symbol(hook),
                Descriptor::data(Value::Object(function)).into()
            )
            .unwrap()
    );
    (input, function)
}

/// Switching tables at reentry would parse 37 instead of the 12 that
/// belongs to the conversion's result ID, even with a shared budget.
#[test]
fn primitive_reply_keeps_integer_table() {
    let mut test = Fixture::new(&Policy::default());
    let (input, _) = coercible_input(&mut test);
    let host = jillclimb_heap_test_host::Local;
    let mut source = BigInts::new();
    let mut sibling = BigInts::new();
    let id = ready(source.intern_i128(&host, &mut test.budget, 12)).unwrap();
    let peer_id = ready(sibling.intern_i128(&host, &mut test.budget, 37)).unwrap();
    assert_eq!(id.index(), peer_id.index());
    assert_ne!(id, peer_id);
    let mut scope = jillclimb_json_builtin::WorkScope::new(&mut test.budget);
    let (budget, work) = scope.split();
    let context = jillclimb_json_builtin::Context::new(&test.host, budget, &mut source).unwrap();
    let CallStep::Call { resume, .. } = ready(jillclimb_json_builtin::begin(
        context,
        budget,
        &mut test.heap,
        work,
        JsonMethod::Parse,
        arguments(&[input]),
    ))
    .unwrap() else {
        panic!("expected primitive conversion")
    };
    let answer = Ok(Value::BigInt(id));
    let context = jillclimb_json_builtin::Context::new(&test.host, budget, &mut sibling).unwrap();
    let before = (
        budget.used(Resource::Fuel),
        budget.used(Resource::MemoryBytes),
        work.end(),
    );
    // Reentry into the same active scratch stack has the same owner.
    assert!(matches!(
        work.begin(budget, &mut test.heap, &context),
        Err(Fault::InvalidState)
    ));
    let wrong = ready(jillclimb_json_builtin::resume(
        context,
        budget,
        &mut test.heap,
        work,
        resume,
        answer,
    ));
    assert!(matches!(wrong, Err(Fault::InvalidState)), "{wrong:?}");
    assert_eq!(
        before,
        (
            budget.used(Resource::Fuel),
            budget.used(Resource::MemoryBytes),
            work.end()
        )
    );
    let missing = ready(jillclimb_json_builtin::resume(
        &test.host,
        budget,
        &mut test.heap,
        work,
        resume,
        answer,
    ));
    assert!(matches!(missing, Err(Fault::InvalidState)));
    assert_eq!(
        before,
        (
            budget.used(Resource::Fuel),
            budget.used(Resource::MemoryBytes),
            work.end()
        )
    );
    let context = jillclimb_json_builtin::Context::new(&test.host, budget, &mut source).unwrap();
    let right = ready(jillclimb_json_builtin::resume(
        context,
        budget,
        &mut test.heap,
        work,
        resume,
        answer,
    ))
    .unwrap();
    assert!(matches!(
        right,
        CallStep::Complete(BuiltinStep::Return(Value::Number(12.0)))
    ));
}

/// Retiring scratch refunds exactly once even if the host destructor unwinds.
#[test]
fn retiring_scratch_can_unwind() {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let host = TestHost::default();
    let mut budget = Budget::new(&Policy::default());
    {
        let mut scope = jillclimb_json_builtin::WorkScope::new(&mut budget);
        let (owner, work) = scope.split();
        ready(work.push(&host, owner, Edit::Empty)).unwrap();
        let live = owner.used(Resource::MemoryBytes);
        let fuel = owner.used(Resource::Fuel);
        host.panic_drop.store(true, Relaxed);
        let result = catch_unwind(AssertUnwindSafe(|| work.truncate::<Refusal>(owner, 0)));
        let panic = result.unwrap_err();
        assert_eq!(panic.downcast_ref::<&str>(), Some(&"scratch drop"));
        assert_eq!(work.end(), 0);
        assert_eq!(owner.used(Resource::MemoryBytes), 0);
        assert_eq!(owner.used(Resource::Fuel), fuel);
        assert_eq!(ready(work.push(&host, owner, Edit::Empty)).unwrap(), 0);
        assert_eq!(owner.used(Resource::MemoryBytes), live);
    }
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
}
