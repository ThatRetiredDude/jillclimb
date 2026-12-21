//! Guest-visible JSON continuations driven by explicit test responses.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use jillclimb_bigint_store::BigInts;
use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, OwnQuery, Request, Source};
use jillclimb_heap::{HeapHost, ObjectKind, OwnedHeap, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local as Storage, ready};
use jillclimb_intrinsic::{Intrinsic, JsonMethod, WellKnownSymbol};
use jillclimb_json_builtin::{Edit, JsonHost, JsonRecord, Resume, WorkScope, begin, resume};
use jillclimb_json_stringify::stringify;
use jillclimb_json_work::Context;
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

// Lose rows in the backing store rather than through a mutable core API.
enum Damage {
    Stale(usize, JsonRecord),
    Reorder(usize, usize),
    Short,
    Missing(usize),
}

#[derive(Default)]
struct Local {
    panic_on_drop: Arc<AtomicBool>,
    next: Arc<Mutex<Option<Damage>>>,
}

impl Local {
    fn inject(&self, damage: Damage) {
        assert!(self.next.lock().unwrap().replace(damage).is_none());
    }
}

impl Host for Local {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }
}

impl HeapHost for Local {
    type HeapSlots = <Storage as HeapHost>::HeapSlots;
    type StringUnits = <Storage as HeapHost>::StringUnits;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, TryReserveError> {
        Storage.heap_slots(count).await
    }

    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, TryReserveError> {
        Storage.string_units(count).await
    }
}

impl JsonHost for Local {
    type JsonBuffer = Scratch;

    async fn json_buffer(&self, count: usize) -> Result<Scratch, TryReserveError> {
        Ok(Scratch(
            Storage.json_buffer(count).await?,
            Arc::clone(&self.next),
            Arc::clone(&self.panic_on_drop),
        ))
    }
}

struct Scratch(Vec<JsonRecord>, Arc<Mutex<Option<Damage>>>, Arc<AtomicBool>);

impl Drop for Scratch {
    fn drop(&mut self) {
        assert!(!self.2.swap(false, Relaxed), "retiring JSON scratch");
    }
}

impl AsRef<[JsonRecord]> for Scratch {
    fn as_ref(&self) -> &[JsonRecord] {
        &self.0
    }
}

impl AsMut<[JsonRecord]> for Scratch {
    fn as_mut(&mut self) -> &mut [JsonRecord] {
        match self.1.lock().unwrap().take() {
            Some(Damage::Short) => return &mut [],
            Some(Damage::Stale(index, record)) => self.0[index] = record,
            Some(Damage::Reorder(a, b)) => self.0.swap(a, b),
            Some(Damage::Missing(index)) => self.0[index] = JsonRecord::default(),
            None => {}
        }
        &mut self.0
    }
}

struct Driver<'a> {
    host: Local,
    scope: WorkScope<'a, Local>,
    heap: OwnedHeap<Local>,
    callback: ObjectId,
}

impl<'a> Driver<'a> {
    fn new(budget: &'a mut Budget) -> Self {
        let host = Local::default();
        let heap = ready(jillclimb_bootstrap::initialize(&host, budget)).unwrap();
        let callback = heap.intrinsic(Intrinsic::FunctionPrototype).unwrap();
        Self {
            host,
            scope: WorkScope::new(budget),
            heap,
            callback,
        }
    }

    fn start(&mut self, method: JsonMethod, args: [Value; 3]) -> Active {
        let (budget, work) = self.scope.split();
        let step = ready(begin(
            &self.host,
            budget,
            &mut self.heap,
            work,
            method,
            arguments(&args),
        ))
        .unwrap();
        Active { step }
    }

    fn try_reply(
        &mut self,
        active: Active,
        result: Result<Value, Value>,
    ) -> Result<Active, Fault<TryReserveError>> {
        let next = active.resume();
        let (budget, work) = self.scope.split();
        let step = ready(resume(
            &self.host,
            budget,
            &mut self.heap,
            work,
            next,
            result,
        ))?;
        Ok(Active { step })
    }

    fn reply(&mut self, active: Active, value: Value) -> Active {
        self.try_reply(active, Ok(value)).unwrap()
    }

    fn abandon(&mut self, active: Active) {
        let next = active.resume();
        let (budget, work) = self.scope.split();
        drop(resume(
            &self.host,
            budget,
            &mut self.heap,
            work,
            next,
            Ok(Value::Undefined),
        ));
    }

    fn key(&mut self, name: &str) -> StringId {
        let (budget, _) = self.scope.split();
        ready(self.heap.reserve(&self.host, budget, 1, name.len())).unwrap();
        self.heap.intern_str(&self.host, budget, name).unwrap()
    }

    fn text(&self, id: StringId) -> String {
        String::from_utf16(self.heap.string(id).unwrap()).unwrap()
    }

    fn parse(&mut self, text: &str, revive: bool) -> Active {
        let source = Value::String(self.key(text));
        let callback = if revive {
            Value::Object(self.callback)
        } else {
            Value::Undefined
        };
        self.start(JsonMethod::Parse, [source, callback, Value::Undefined])
    }

    fn own(&mut self, object: ObjectId, name: &str) -> Option<Descriptor> {
        let key = PropertyKey::String(self.key(name));
        let (budget, _) = self.scope.split();
        self.heap.own(&self.host, budget, object, key).unwrap()
    }

    fn set(&mut self, object: ObjectId, name: &str, d: Descriptor) {
        let key = PropertyKey::String(self.key(name));
        let (budget, _) = self.scope.split();
        ready(self.heap.reserve(&self.host, budget, 1, 0)).unwrap();
        assert!(
            self.heap
                .define(&self.host, budget, object, key, d.into())
                .unwrap()
        );
    }

    fn boxed(&mut self, kind: ObjectKind) -> Value {
        let (budget, _) = self.scope.split();
        ready(self.heap.reserve(&self.host, budget, 2, 0)).unwrap();
        let wrapper = self
            .heap
            .create_object(&self.host, budget, kind, None)
            .unwrap();
        let symbol = self.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap();
        assert!(
            self.heap
                .define(
                    &self.host,
                    budget,
                    wrapper,
                    PropertyKey::Symbol(symbol),
                    Descriptor::data(Value::Object(self.callback)).into()
                )
                .unwrap()
        );
        Value::Object(wrapper)
    }

    fn getter(&mut self, object: ObjectId, name: &str) {
        let d = Descriptor {
            configurable: true,
            enumerable: true,
            kind: Kind::Accessor {
                get: Some(self.callback),
                set: None,
            },
        };
        self.set(object, name, d);
    }

    fn proxy(&mut self, target: ObjectId) -> ObjectId {
        let handler = self.heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
        let kind = ObjectKind::Proxy {
            kind: ProxyKind::Object,
            slots: Some(ProxySlots { target, handler }),
        };
        let (budget, _) = self.scope.split();
        ready(self.heap.reserve(&self.host, budget, 1, 0)).unwrap();
        self.heap
            .create_object(&self.host, budget, kind, None)
            .unwrap()
    }

    fn intercepted(&self, active: Active, target: ObjectId, name: &str, this: Value) {
        let CallStep::Call {
            callee,
            args: Arguments::Three([object, Value::String(key), receiver]),
            ..
        } = active.step
        else {
            panic!("{active:?}")
        };
        assert_eq!(callee, self.heap.intrinsic(Intrinsic::ReflectGet).unwrap());
        assert_eq!(object, Value::Object(target));
        assert_eq!(self.text(key), name);
        assert_eq!(receiver, this);
    }

    fn request(&self, active: Active, method: Intrinsic) -> Arguments {
        let CallStep::Call { callee, args, .. } = active.step else {
            panic!("{active:?}")
        };
        assert_eq!(callee, self.heap.intrinsic(method).unwrap());
        args
    }

    fn descriptor(&mut self, active: Active, id: ObjectId, key: &str, desc: Value) -> Active {
        let CallStep::Forward {
            callee,
            receiver: Value::Undefined,
            new_target: None,
            args: Source::Own(OwnQuery::Attributes, target, name),
            ..
        } = active.step
        else {
            panic!("{active:?}")
        };
        assert_eq!(
            callee,
            self.heap
                .intrinsic(Intrinsic::ReflectGetOwnPropertyDescriptor)
                .unwrap()
        );
        assert_eq!(target, id);
        assert_eq!(name, PropertyKey::String(self.key(key)));
        self.reply(active, desc)
    }

    fn conversion(&self, active: Active, wrapper: Value, hint: &str) {
        let CallStep::Call {
            callee,
            receiver,
            args: Arguments::One(Value::String(id)),
            ..
        } = active.step
        else {
            panic!("{active:?}")
        };
        assert_eq!(callee, self.callback);
        assert_eq!(receiver, wrapper);
        assert_eq!(self.text(id), hint);
    }

    fn replaced(&self, active: Active, name: &str, expected: Value) -> ObjectId {
        let CallStep::Call {
            callee,
            receiver: Value::Object(holder),
            args: Arguments::Two([Value::String(key), value]),
            ..
        } = active.step
        else {
            panic!("{active:?}")
        };
        assert_eq!(callee, self.callback);
        assert_eq!(self.text(key), name);
        assert!(value.same_value(expected));
        holder
    }

    fn output(&self, active: Active) -> String {
        let Value::String(id) = active.returned() else {
            panic!("{active:?}")
        };
        self.text(id)
    }

    fn visit(
        &mut self,
        active: Active,
        name: &str,
        token: Option<&str>,
    ) -> (ObjectId, Value, ObjectId) {
        let CallStep::Call {
            callee,
            receiver: Value::Object(holder),
            args: Arguments::Three([Value::String(key), value, Value::Object(context)]),
            ..
        } = active.step
        else {
            panic!("{active:?}")
        };
        assert_eq!(callee, self.callback);
        assert_eq!(self.text(key), name);
        assert_eq!(
            self.heap.prototype(context).unwrap(),
            Some(self.heap.intrinsic(Intrinsic::ObjectPrototype).unwrap())
        );
        if let Some(token) = token {
            let d = self.own(context, "source").unwrap();
            let Kind::Data {
                value: Value::String(id),
                writable: true,
            } = d.kind
            else {
                panic!("bad descriptor")
            };
            assert!(d.configurable && d.enumerable);
            assert_eq!(self.text(id), token);
        } else {
            assert!(self.own(context, "source").is_none());
        }
        (holder, value, context)
    }
}

#[derive(Clone, Copy, Debug)]
struct Active {
    step: CallStep<Resume>,
}

impl Active {
    fn resume(self) -> Resume {
        match self.step {
            CallStep::Call { resume, .. }
            | CallStep::Forward {
                args: Source::Own(OwnQuery::Attributes, ..),
                new_target: None,
                resume,
                ..
            } => resume,
            _ => panic!("{self:?}"),
        }
    }

    fn complete(self) -> BuiltinStep {
        let CallStep::Complete(complete) = self.step else {
            panic!("{self:?}")
        };
        complete
    }

    fn returned(self) -> Value {
        let BuiltinStep::Return(value) = self.complete() else {
            panic!("{self:?}")
        };
        value
    }
}

fn arguments(args: &[Value]) -> Call<'_> {
    Call {
        receiver: Value::Undefined,
        new_target: None,
        args,
    }
}

// Request a fresh host write view without replacing a live record.
fn probe_end(
    host: &Local,
    work: &mut jillclimb_json_work::Work<Local>,
    budget: &mut Budget,
    end: usize,
) {
    assert_eq!(work.end(), end);
    assert!(matches!(
        work.set(host, budget, end, Edit::Empty),
        Err(Fault::InvalidState)
    ));
}

/// Array indices precede named entries, duplicate names use the last
/// spelling, and each postorder callback gets a fresh context.
#[test]
fn reviver_source_and_order() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let mut a = d.parse(
        r#"{"b":false,"10":5,"2":"v","b":[ -0, 12e+060, "\ud800"]}"#,
        true,
    );
    let mut contexts = vec![];
    for (name, token) in [
        ("2", Some(r#""v""#)),
        ("10", Some("5")),
        ("0", Some("-0")),
        ("1", Some("12e+060")),
        ("2", Some(r#""\ud800""#)),
        ("b", None),
        ("", None),
    ] {
        let (holder, value, context) = d.visit(a, name, token);
        assert!(!contexts.contains(&context));
        contexts.push(context);
        if name == "0" {
            assert!(value.same_value(Value::Number(-0.0)));
        }
        if name == "b" {
            let Value::Object(array) = value else {
                panic!()
            };
            assert!(d.own(array, "1").is_none());
        }
        if name.is_empty() {
            assert!(d.own(holder, "").is_some());
        }
        let reply = match name {
            "1" => Value::Undefined,
            "" => Value::Number(42.0),
            _ => value,
        };
        a = d.reply(a, reply);
    }
    assert_eq!(a.returned(), Value::Number(42.0));
    assert_eq!(d.scope.split().1.end(), 0);
}

/// Reads stay live across earlier callbacks, while the own-name list is
/// captured. Changed ancestors and signed zeros suppress the source token.
#[test]
fn reviver_mutation_and_getter() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let a = d.parse(
        r#"{"x":0,"late":-0,"old":{"c":3},"end":4,"blocked":true}"#,
        true,
    );
    let (root, value, _) = d.visit(a, "x", Some("0"));
    let different = d.parse(r#"{"c":3}"#, false).returned();
    d.set(root, "old", Descriptor::data(different));
    d.set(root, "late", Descriptor::data(Value::Number(0.0)));
    d.set(root, "extra", Descriptor::data(Value::Null));
    d.set(
        root,
        "end",
        Descriptor {
            enumerable: false,
            configurable: true,
            kind: Kind::Accessor {
                get: Some(d.callback),
                set: None,
            },
        },
    );
    d.set(
        root,
        "blocked",
        Descriptor {
            enumerable: true,
            configurable: false,
            kind: Kind::Data {
                value: Value::Boolean(true),
                writable: false,
            },
        },
    );
    let mut a = d.reply(a, value);
    for name in ["late", "c", "old"] {
        let (_, value, _) = d.visit(a, name, None);
        a = d.reply(a, value);
    }
    let CallStep::Call {
        receiver,
        callee,
        args: Arguments::None,
        ..
    } = a.step
    else {
        panic!("{a:?}")
    };
    assert_eq!(callee, d.callback);
    assert_eq!(receiver, Value::Object(root));
    let a = d.reply(a, Value::Number(4.0));
    let (_, value, _) = d.visit(a, "end", Some("4"));
    let a = d.reply(a, value);
    d.visit(a, "blocked", Some("true"));
    let a = d.reply(a, Value::Undefined);
    let (_, value, _) = d.visit(a, "", None);
    assert_eq!(value, Value::Object(root));
    assert!(d.own(root, "blocked").is_some());
    assert!(d.own(root, "end").unwrap().enumerable);
    assert_eq!(d.reply(a, value).returned(), value);
}

/// A nested throw cleans up only its own frames. The outer callback is
/// still resumable and sees its original source rather than the nested text.
#[test]
fn nested_revivers() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let outer = d.parse("[1,2]", true);
    d.visit(outer, "0", Some("1"));
    let retained = d.scope.split().1.end();
    let inner = d.parse("[false]", true);
    d.visit(inner, "0", Some("false"));
    assert!(matches!(
        d.try_reply(outer, Ok(Value::Null)),
        Err(Fault::InvalidState)
    ));
    let thrown = Value::Object(d.callback);
    let step = d.try_reply(inner, Err(thrown)).unwrap();
    assert_eq!(step.complete(), BuiltinStep::Throw(thrown));
    assert_eq!(d.scope.split().1.end(), retained);
    let a = d.reply(outer, Value::Null);
    d.visit(a, "1", Some("2"));
    let a = d.reply(a, Value::Boolean(true));
    d.visit(a, "", None);
    assert_eq!(d.reply(a, Value::Undefined).returned(), Value::Undefined);
    assert_eq!(d.scope.split().1.end(), 0);
}

/// Guest mutation can introduce a cycle. The iterative traversal stops
/// outside guest exception handling and frees all of its scratch.
#[test]
fn cyclic_reviver_input_spends_fuel() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let a = d.parse("[1,null]", true);
    let (holder, _, _) = d.visit(a, "0", Some("1"));
    let Value::Object(cycle) = d.parse("[null]", false).returned() else {
        panic!()
    };
    d.set(cycle, "0", Descriptor::data(Value::Object(cycle)));
    d.set(holder, "1", Descriptor::data(Value::Object(cycle)));
    let (budget, _) = d.scope.split();
    let Limit::Finite(fuel) = budget.policy().limit(Resource::Fuel) else {
        panic!()
    };
    let charge = fuel - budget.used(Resource::Fuel) - 1000;
    budget.charge(&d.host, Resource::Fuel, charge).unwrap();
    assert!(matches!(
        d.try_reply(a, Ok(Value::Null)),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    assert_eq!(d.scope.split().1.end(), 0);
}

/// Replacer getters run before boxed indentation. New names introduced
/// by a getter still deduplicate against an earlier numeric spelling.
#[test]
fn replacer_items_and_space_are_observable() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let Value::Object(object) = d.parse(r#"{"false":9,"extra":7}"#, false).returned() else {
        panic!()
    };
    let Value::Object(list) = d.parse("[9876,null,null]", false).returned() else {
        panic!()
    };
    let item = d.boxed(ObjectKind::Number(123.0));
    let space = d.boxed(ObjectKind::Number(5.0));
    d.getter(list, "1");
    d.set(list, "2", Descriptor::data(item));
    let a = d.start(
        JsonMethod::Stringify,
        [Value::Object(object), Value::Object(list), space],
    );
    let CallStep::Call {
        callee,
        receiver,
        args: Arguments::None,
        ..
    } = a.step
    else {
        panic!("{a:?}")
    };
    assert_eq!(callee, d.callback);
    assert_eq!(receiver, Value::Object(list));
    d.set(object, "9876", Descriptor::data(Value::Number(11.0)));
    let extra = Value::String(d.key("extra"));
    d.set(list, "3", Descriptor::data(extra));
    let duplicate = Value::String(d.key("9876"));
    let a = d.reply(a, duplicate);
    d.conversion(a, item, "string");
    let a = d.reply(a, Value::Boolean(false));
    d.conversion(a, space, "number");
    let amount = Value::String(d.key("2.8"));
    let Value::String(id) = d.reply(a, amount).returned() else {
        panic!()
    };
    assert_eq!(d.text(id), "{\n  \"9876\": 11,\n  \"false\": 9\n}");
    assert_eq!(d.scope.split().1.end(), 0);
}

/// A throwing getter and a Symbol returned by a conversion are distinct
/// abrupt completions. Neither runs later hooks or retains scratch.
#[test]
fn option_conversion_exceptions() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let empty = d.key("");
    let space = d.boxed(ObjectKind::String(empty));
    let Value::Object(list) = d.parse("[1,2]", false).returned() else {
        panic!()
    };
    d.getter(list, "1");
    let a = d.start(
        JsonMethod::Stringify,
        [Value::Null, Value::Object(list), space],
    );
    let thrown = Value::Object(list);
    assert_eq!(
        d.try_reply(a, Err(thrown)).unwrap().complete(),
        BuiltinStep::Throw(thrown)
    );
    assert_eq!(d.scope.split().1.end(), 0);
    let a = d.start(
        JsonMethod::Stringify,
        [Value::Null, Value::Undefined, space],
    );
    d.conversion(a, space, "string");
    let symbol = Value::Symbol(d.heap.well_known(WellKnownSymbol::Iterator).unwrap());
    assert_eq!(
        d.reply(a, symbol).complete(),
        BuiltinStep::Error(jillclimb_call::ErrorKind::Type)
    );
    assert_eq!(d.scope.split().1.end(), 0);
}

/// A root `toJSON` getter and method precede the replacer. Its receiver
/// retains the original input. Wrapper conversion is last and occurs once.
#[test]
fn root_hook_replacer_and_coercion() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let Value::Object(object) = d.parse("{}", false).returned() else {
        panic!()
    };
    let original = Value::Object(object);
    let function = Value::Object(d.callback);
    d.getter(object, "toJSON");
    let wrapper = d.boxed(ObjectKind::Number(8.0));
    let Value::Object(boxed) = wrapper else {
        panic!()
    };
    d.getter(boxed, "toJSON");
    let step = d.start(
        JsonMethod::Stringify,
        [original, function, Value::Undefined],
    );
    let CallStep::Call {
        callee,
        receiver,
        args: Arguments::None,
        ..
    } = step.step
    else {
        panic!("{step:?}")
    };
    assert_eq!(receiver, original);
    assert_eq!(callee, d.callback);
    let step = d.reply(step, function);
    d.conversion(step, original, "");
    let step = d.reply(step, Value::Number(17.0));
    let holder = d.replaced(step, "", Value::Number(17.0));
    assert_ne!(holder, object);
    let descriptor = d.own(holder, "").unwrap();
    assert!(descriptor.configurable && descriptor.enumerable);
    assert!(matches!(descriptor.kind,Kind::Data{value,writable:true} if value==original));
    let step = d.reply(step, wrapper);
    d.conversion(step, wrapper, "number");
    let decimal = Value::String(d.key("12.5"));
    let step = d.reply(step, decimal);
    assert_eq!(d.output(step), "12.5");
    assert_eq!(d.scope.split().1.end(), 0);
}

/// Names and array lengths are captured once. A later member can become
/// hidden or missing and still reach the replacer through a live read.
#[test]
fn replacer_mutation_keeps_original_keys() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let Value::Object(object) = d.parse(r#"{"a":1,"z":2,"k":3}"#, false).returned() else {
        panic!()
    };
    let input = Value::Object(object);
    d.getter(object, "a");
    let step = d.start(
        JsonMethod::Stringify,
        [input, Value::Object(d.callback), Value::Undefined],
    );
    d.replaced(step, "", input);
    let step = d.reply(step, input);
    let CallStep::Call {
        receiver,
        args: Arguments::None,
        ..
    } = step.step
    else {
        panic!("{step:?}")
    };
    assert_eq!(receiver, input);
    let mut hidden = Descriptor::data(Value::Boolean(false));
    hidden.enumerable = false;
    d.set(object, "z", hidden);
    let key = PropertyKey::String(d.key("k"));
    assert!(
        d.heap
            .delete(&d.host, d.scope.split().0, object, key)
            .unwrap()
    );
    d.set(object, "added", Descriptor::data(Value::Number(4.0)));
    let step = d.reply(step, Value::Number(9.0));
    assert_eq!(d.replaced(step, "a", Value::Number(9.0)), object);
    let step = d.reply(step, Value::Undefined);
    assert_eq!(d.replaced(step, "z", Value::Boolean(false)), object);
    let step = d.reply(step, Value::Boolean(true));
    assert_eq!(d.replaced(step, "k", Value::Undefined), object);
    let Value::Object(array) = d.parse("[1,2]", false).returned() else {
        panic!()
    };
    let step = d.reply(step, Value::Object(array));
    assert_eq!(d.replaced(step, "0", Value::Number(1.0)), array);
    let key = PropertyKey::String(d.key("1"));
    assert!(
        d.heap
            .delete(&d.host, d.scope.split().0, array, key)
            .unwrap()
    );
    d.set(array, "2", Descriptor::data(Value::Number(3.0)));
    let step = d.reply(step, Value::Undefined);
    assert_eq!(d.replaced(step, "1", Value::Undefined), array);
    let step = d.reply(step, Value::Null);
    assert_eq!(d.output(step), r#"{"z":true,"k":[null,null]}"#);
}

/// Replacers can remove cycles before the ancestor check. Nested
/// stringification has independent ancestry and propagates its own throw.
#[test]
fn cycles_after_hooks_and_nested_stringify() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let Value::Object(object) = d.parse("{}", false).returned() else {
        panic!()
    };
    let input = Value::Object(object);
    d.set(object, "cycle", Descriptor::data(input));
    let args = [input, Value::Object(d.callback), Value::Undefined];
    let outer = d.start(JsonMethod::Stringify, args);
    let outer = d.reply(outer, input);
    d.replaced(outer, "cycle", input);
    let inner = d.start(JsonMethod::Stringify, args);
    let inner = d.reply(inner, input);
    d.replaced(inner, "cycle", input);
    let BuiltinStep::Throw(Value::Object(reason)) = d.reply(inner, input).complete() else {
        panic!("expected cycle diagnostic");
    };
    assert_eq!(
        d.heap.prototype(reason).unwrap(),
        Some(d.heap.intrinsic(Intrinsic::TypeErrorPrototype).unwrap())
    );
    let inner = d.start(JsonMethod::Stringify, args);
    assert_eq!(
        d.try_reply(inner, Err(Value::Null)).unwrap().complete(),
        BuiltinStep::Throw(Value::Null)
    );
    let outer = d.reply(outer, Value::Undefined);
    assert_eq!(d.output(outer), "{}");
    assert_eq!(d.scope.split().1.end(), 0);
}

/// If storage loses a container or the suspended frame across a callback,
/// the nested call must reject it and leave the enclosing reviver resumable.
#[test]
fn missing_scratch_records_do_not_consume_outer_callbacks() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut d = Driver::new(&mut budget);
        let callback = Value::Object(d.callback);
        let array = d.parse("[1,2]", false).returned();
        let outer = d.parse("false", true);
        d.visit(outer, "", Some("false"));
        let (budget, work) = d.scope.split();
        let base = work.end();
        assert!(matches!(
            work.truncate::<TryReserveError>(budget, base + 1),
            Err(Fault::InvalidState)
        ));
        assert_eq!(work.end(), base);

        for method in [JsonMethod::Parse, JsonMethod::Stringify] {
            for container in [true, false] {
                let step = if method == JsonMethod::Parse {
                    let step = d.parse("[1,2]", true);
                    assert_eq!(d.visit(step, "0", Some("1")).1, Value::Number(1.0));
                    step
                } else {
                    let step = d.start(method, [array, callback, Value::Undefined]);
                    d.replaced(step, "", array);
                    let step = d.reply(step, array);
                    d.replaced(step, "0", Value::Number(1.0));
                    step
                };
                let (budget, work) = d.scope.split();
                let end = work.end();
                let records = work.records(base..end).unwrap();
                assert!(records.len() >= 2);
                let position = if container { base } else { end - 1 };
                assert_eq!(
                    records[position - base].original().is_some(),
                    container && method == JsonMethod::Parse
                );
                work.read(position).unwrap();
                assert!(matches!(
                    work.set(&d.host, budget, base, Edit::Empty),
                    Err(Fault::InvalidState)
                ));
                assert!(matches!(
                    work.set(&d.host, budget, position, Edit::Empty),
                    Err(Fault::InvalidState)
                ));
                assert!(matches!(
                    work.truncate::<TryReserveError>(budget, base),
                    Err(Fault::InvalidState)
                ));
                d.host.inject(Damage::Missing(position));
                probe_end(&d.host, work, budget, end);
                assert!(d.host.next.lock().unwrap().is_none());
                assert!(matches!(
                    d.try_reply(step, Ok(Value::Number(1.0))),
                    Err(Fault::InvalidState)
                ));
                let (budget, work) = d.scope.split();
                assert_eq!(work.end(), base);
                assert!(matches!(work.records(base..end), Err(Fault::InvalidState)));
                assert!(matches!(
                    work.set(&d.host, budget, base, Edit::Empty),
                    Err(Fault::InvalidState)
                ));
                assert!(!d.heap.has_work());
            }
        }
        let retried = d.start(
            JsonMethod::Stringify,
            [array, Value::Undefined, Value::Undefined],
        );
        assert_eq!(d.output(retried), "[1,2]");
        assert_eq!(d.reply(outer, array).returned(), array);
        assert_eq!(d.scope.split().1.end(), 0);
    }
}

/// A primitive bigint's getter and method receive the primitive itself.
/// The returned raw JSON spelling is emitted exactly, without quoting.
#[test]
fn bigint_hook_returns_raw_json() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let value = Value::BigInt(jillclimb_value::BigIntId::ZERO);
    let input = [value, Value::Undefined, Value::Undefined];
    assert_eq!(
        d.start(JsonMethod::Stringify, input).complete(),
        BuiltinStep::Error(jillclimb_call::ErrorKind::Type)
    );
    let proto = d.heap.intrinsic(Intrinsic::BigIntPrototype).unwrap();
    d.getter(proto, "toJSON");
    let step = d.start(JsonMethod::Stringify, input);
    let CallStep::Call {
        receiver,
        args: Arguments::None,
        ..
    } = step.step
    else {
        panic!("{step:?}")
    };
    assert_eq!(receiver, value);
    let step = d.reply(step, Value::Object(d.callback));
    d.conversion(step, value, "");
    let lexeme = Value::String(d.key("9007199254740993123"));
    let raw = d
        .start(
            JsonMethod::RawJson,
            [lexeme, Value::Undefined, Value::Undefined],
        )
        .returned();
    let step = d.reply(step, raw);
    assert_eq!(d.output(step), "9007199254740993123");
}

/// Intercepted toJSON and missing array elements must preserve the
/// original receiver, including an unboxed primitive.
#[test]
fn inherited_proxy_reads() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut d = Driver::new(&mut budget);
        let Value::Object(root) = d.parse("[0]", false).returned() else {
            panic!()
        };
        let proto = d.heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
        let proxy = d.proxy(proto);
        let zero = d.key("0");
        let (budget, _) = d.scope.split();
        assert!(
            d.heap
                .delete(&d.host, budget, root, PropertyKey::String(zero))
                .unwrap()
        );
        assert!(
            d.heap
                .set_prototype(&d.host, budget, root, Some(proxy))
                .unwrap()
        );
        let root = Value::Object(root);
        let step = d.start(
            JsonMethod::Stringify,
            [root, Value::Undefined, Value::Undefined],
        );
        d.intercepted(step, proxy, "toJSON", root);
        let step = d.reply(step, Value::Undefined);
        d.intercepted(step, proxy, "0", root);
        let step = d.reply(step, Value::Number(12.0));
        assert_eq!(d.output(step), "[12]");
        let proto = d.heap.intrinsic(Intrinsic::BigIntPrototype).unwrap();
        assert!(
            d.heap
                .set_prototype(&d.host, d.scope.split().0, proto, Some(proxy))
                .unwrap()
        );
        let primitive = Value::BigInt(jillclimb_value::BigIntId::ZERO);
        let step = d.start(
            JsonMethod::Stringify,
            [primitive, Value::Undefined, Value::Undefined],
        );
        d.intercepted(step, proxy, "toJSON", primitive);
        assert_eq!(
            d.try_reply(step, Err(root)).unwrap().complete(),
            BuiltinStep::Throw(root)
        );
        assert_eq!(d.scope.split().1.end(), 0);
    }
}

/// Capture every enumerable key before the first value read, preserving
/// trap order even for numeric strings. Throws release the pending key list.
#[test]
fn proxy_key_order_and_cleanup() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut d = Driver::new(&mut budget);
        let Value::Object(ordinary) = d.parse("{}", false).returned() else {
            panic!()
        };
        let proxy = d.proxy(ordinary);
        let target = Value::Object(proxy);
        let keys = d.parse(r#"["2","gone","1"]"#, false).returned();
        let desc = d
            .parse(
                r#"{"value":null,"enumerable":true,"writable":true,"configurable":true}"#,
                false,
            )
            .returned();
        for fail in [true, false] {
            let step = d.start(
                JsonMethod::Stringify,
                [target, Value::Undefined, Value::Undefined],
            );
            d.intercepted(step, proxy, "toJSON", target);
            let step = d.reply(step, Value::Undefined);
            assert_eq!(
                d.request(step, Intrinsic::ReflectOwnKeys).as_ref(),
                &[target]
            );
            let step = d.reply(step, keys);
            let step = d.descriptor(step, proxy, "2", desc);
            assert!(d.heap.has_work());
            if fail {
                let thrown = d.try_reply(step, Err(target)).unwrap();
                assert_eq!(thrown.complete(), BuiltinStep::Throw(target));
            } else {
                let step = d.descriptor(step, proxy, "gone", Value::Undefined);
                let step = d.descriptor(step, proxy, "1", desc);
                assert!(!d.heap.has_work());
                d.intercepted(step, proxy, "2", target);
                let step = d.reply(step, Value::Number(20.0));
                d.intercepted(step, proxy, "1", target);
                let step = d.reply(step, Value::Number(10.0));
                assert_eq!(d.output(step), r#"{"2":20,"1":10}"#);
            }
            assert!(!d.heap.has_work());
            assert_eq!(d.scope.split().1.end(), 0);
        }
    }
}

/// A substituted proxy has no original parse records. Its own writes
/// go through the internal methods and false results are ignored.
#[test]
fn reviver_writes_to_injected_proxy() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut d = Driver::new(&mut budget);
        let keys = d.parse(r#"["d","w"]"#, false).returned();
        let desc = d
            .parse(
                r#"{"value":null,"enumerable":true,"writable":true,"configurable":true}"#,
                false,
            )
            .returned();
        let step = d.parse(r#"{"a":0,"b":{"d":1,"w":2}}"#, true);
        let (root, v, _) = d.visit(step, "a", Some("0"));
        let Kind::Data {
            value: Value::Object(b),
            ..
        } = d.own(root, "b").unwrap().kind
        else {
            panic!()
        };
        let proxy = d.proxy(b);
        let target = Value::Object(proxy);
        d.set(root, "b", Descriptor::data(target));
        let step = d.reply(step, v);
        assert_eq!(
            d.request(step, Intrinsic::ReflectOwnKeys).as_ref(),
            &[target]
        );
        let step = d.reply(step, keys);
        let step = d.descriptor(step, proxy, "d", desc);
        let step = d.descriptor(step, proxy, "w", desc);
        d.intercepted(step, proxy, "d", target);
        let step = d.reply(step, Value::Number(1.0));
        assert_eq!(d.visit(step, "d", None).0, proxy);
        let step = d.reply(step, Value::Undefined);
        assert_eq!(
            d.request(step, Intrinsic::ReflectDeleteProperty).as_ref(),
            &[target, Value::String(d.key("d"))],
        );
        let step = d.reply(step, Value::Boolean(false));
        d.intercepted(step, proxy, "w", target);
        let step = d.reply(step, Value::Number(2.0));
        assert_eq!(d.visit(step, "w", None).0, proxy);
        let step = d.reply(step, Value::Null);
        let Arguments::Three([owner, key, Value::Object(attributes)]) =
            d.request(step, Intrinsic::ReflectDefineProperty)
        else {
            panic!()
        };
        assert_eq!(owner, target);
        assert_eq!(key, Value::String(d.key("w")));
        assert_eq!(d.heap.prototype(attributes).unwrap(), None);
        for name in ["value", "enumerable", "configurable", "writable"] {
            let Kind::Data { value, .. } = d.own(attributes, name).unwrap().kind else {
                panic!("{name}")
            };
            let expected = if name == "value" {
                Value::Null
            } else {
                Value::Boolean(true)
            };
            assert_eq!(value, expected);
        }
        let step = d.reply(step, Value::Boolean(false));
        assert_eq!(d.visit(step, "b", None).1, target);
        let step = d.reply(step, target);
        assert_eq!(d.visit(step, "", None).1, Value::Object(root));
        assert_eq!(d.reply(step, target).returned(), target);
        assert!(!d.heap.has_work());
        assert_eq!(d.scope.split().1.end(), 0);
    }
}

/// Proxy arrays read and coerce length once, including in the replacer
/// position. Revocation during spacing cannot invalidate a captured list.
#[test]
fn proxy_length_and_replacer_revocation() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut d = Driver::new(&mut budget);
        let Value::Object(array) = d.parse("[]", false).returned() else {
            panic!()
        };
        let handler = d.heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
        let (budget, _) = d.scope.split();
        ready(d.heap.reserve(&d.host, budget, 2, 0)).unwrap();
        let (proxy, revoker) = d
            .heap
            .create_revocable_proxy(
                &d.host,
                budget,
                ProxyKind::Object,
                ProxySlots {
                    target: array,
                    handler,
                },
                None,
            )
            .unwrap();
        let value = Value::Object(proxy);
        let length = d.boxed(ObjectKind::Number(0.0));
        let step = d.start(
            JsonMethod::Stringify,
            [value, Value::Undefined, Value::Undefined],
        );
        d.intercepted(step, proxy, "toJSON", value);
        let step = d.reply(step, Value::Undefined);
        d.intercepted(step, proxy, "length", value);
        let step = d.reply(step, length);
        d.conversion(step, length, "number");
        let step = d.reply(step, Value::Number(2.9));
        d.intercepted(step, proxy, "0", value);
        let step = d.reply(step, Value::Undefined);
        d.intercepted(step, proxy, "1", value);
        let step = d.reply(step, Value::Number(1.0));
        assert_eq!(d.output(step), "[null,1]");

        let root = d.parse(r#"{"y":2,"x":1}"#, false).returned();
        let args = [root, value, length];
        let step = d.start(JsonMethod::Stringify, args);
        d.intercepted(step, proxy, "length", value);
        let step = d.reply(step, Value::Number(1.0));
        d.intercepted(step, proxy, "0", value);
        let x = d.key("x");
        let step = d.reply(step, Value::String(x));
        d.conversion(step, length, "number");
        d.heap
            .revoke_proxy(&d.host, d.scope.split().0, revoker)
            .unwrap();
        let step = d.reply(step, Value::Number(0.0));
        assert_eq!(d.output(step), r#"{"x":1}"#);
        assert_eq!(
            d.start(JsonMethod::Stringify, args).complete(),
            BuiltinStep::Error(jillclimb_call::ErrorKind::Type)
        );
        assert_eq!(d.scope.split().1.end(), 0);
    }
}

/// An unpolled continuation and a terminal fault during a descriptor
/// read must release both the property list and the JSON scratch buffer.
#[test]
fn abandoned_proxy_enumeration() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut d = Driver::new(&mut budget);
        let object = d.heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
        let target = Value::Object(d.proxy(object));
        let keys = d.parse(r#"["a"]"#, false).returned();
        let args = [target, Value::Undefined, Value::Undefined];
        for cancel in [true, false] {
            let step = d.start(JsonMethod::Stringify, args);
            let step = d.reply(step, Value::Undefined);
            let step = d.reply(step, keys);
            assert!(d.heap.has_work());
            let (budget, _) = d.scope.split();
            if cancel {
                d.abandon(step);
            } else if let Limit::Finite(cap) = budget.policy().limit(Resource::Fuel) {
                let left = cap - budget.used(Resource::Fuel);
                budget.charge(&d.host, Resource::Fuel, left).unwrap();
                assert!(matches!(
                    d.try_reply(step, Ok(Value::Undefined)),
                    Err(Fault::Exhausted(Resource::Fuel))
                ));
            } else {
                let result = d.reply(step, Value::Undefined);
                assert_eq!(d.output(result), "{}");
            }
            assert!(!d.heap.has_work());
            assert_eq!(d.scope.split().1.end(), 0);
        }
    }
}

/// Dropping an unpolled nested reviver releases only its own records and
/// descriptor list. Resuming the outer reviver out of order cannot consume either.
#[test]
fn abandoned_nested_reviver() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut d = Driver::new(&mut budget);
        let object = d.heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
        let proxy = Value::Object(d.proxy(object));
        let keys = d.parse(r#"["x"]"#, false).returned();
        let outer = d.start(
            JsonMethod::Parse,
            [Value::Null, Value::Object(d.callback), Value::Undefined],
        );
        d.visit(outer, "", Some("null"));
        let end = d.scope.split().1.end();

        let inner = d.parse("[0,1]", true);
        let (array, zero, _) = d.visit(inner, "0", Some("0"));
        d.set(array, "1", Descriptor::data(proxy));
        let inner = d.reply(inner, zero);
        assert_eq!(
            d.request(inner, Intrinsic::ReflectOwnKeys).as_ref(),
            &[proxy]
        );
        let inner = d.reply(inner, keys);
        assert!(d.heap.has_work());
        assert!(matches!(
            d.try_reply(outer, Ok(Value::Null)),
            Err(Fault::InvalidState)
        ));
        assert!(d.heap.has_work());
        d.abandon(inner);
        assert!(!d.heap.has_work());
        assert_eq!(d.scope.split().1.end(), end);
        assert_eq!(d.reply(outer, proxy).returned(), proxy);
        assert_eq!(d.scope.split().1.end(), 0);
    }
}

/// A direct call has no guest frame. It must refuse requests for coercion,
/// proxy reads and callbacks while refunding temporary storage.
#[test]
fn direct_calls_refuse_callbacks() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut d = Driver::new(&mut budget);
        let wrapper = d.boxed(ObjectKind::Number(3.0));
        let callback = Value::Object(d.callback);
        let Value::Object(array) = d.parse("[]", false).returned() else {
            panic!("expected array")
        };
        let proxy = Value::Object(d.proxy(array));
        for (method, args) in [
            (JsonMethod::Parse, [wrapper, Value::Null, Value::Null]),
            (JsonMethod::Parse, [Value::Null, callback, Value::Null]),
            (JsonMethod::Stringify, [proxy, Value::Null, Value::Null]),
            (JsonMethod::Stringify, [Value::Null, proxy, Value::Null]),
            (JsonMethod::Stringify, [Value::Null, callback, Value::Null]),
            (JsonMethod::Stringify, [Value::Null, Value::Null, wrapper]),
        ] {
            let (budget, _) = d.scope.split();
            let bytes = budget.used(Resource::MemoryBytes);
            let result = ready(jillclimb_json_builtin::call(
                &d.host,
                budget,
                &mut d.heap,
                method,
                arguments(&args),
            ));
            assert!(matches!(result, Err(Fault::Unsupported)), "{result:?}");
            assert_eq!(budget.used(Resource::MemoryBytes), bytes);
            assert!(!d.heap.has_work());
        }
        let step = d.start(JsonMethod::Parse, [wrapper, Value::Null, Value::Null]);
        d.conversion(step, wrapper, "string");
        d.abandon(step);
        assert_eq!(d.parse("3", false).returned(), Value::Number(3.0));
    }
}

/// A reordered `SameValue` token cannot supply a different `context.source`,
/// even if the two records refer to the same property on the same parent.
#[test]
fn a_reviver_rejects_a_token_from_another_position() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let outer = d.parse("false", true);
    let base = d.scope.split().1.end();
    for (source, first, a, b) in [
        ("[[0,1],[0,1e0]]", "0", 3, 6),
        (r#"{"stop":0,"k":1,"k":1e0}"#, "stop", 2, 3),
    ] {
        let step = d.parse(source, true);
        d.visit(step, first, Some("0"));
        let (budget, work) = d.scope.split();
        let end = work.end();
        d.host.inject(Damage::Reorder(base + a, base + b));
        probe_end(&d.host, work, budget, end);
        assert!(d.host.next.lock().unwrap().is_none());
        assert!(matches!(
            d.try_reply(step, Ok(Value::Number(0.0))),
            Err(Fault::InvalidState)
        ));
        assert_eq!(d.scope.split().1.end(), base);
    }
    assert_eq!(d.reply(outer, Value::Null).returned(), Value::Null);
}

/// A stale reviver cannot take or abandon an equal-depth successor.
#[test]
fn stale_reviver() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut d = Driver::new(&mut budget);
        let old = d.parse("true", true);
        let end = d.scope.split().1.end();
        d.reply(old, Value::Boolean(true));
        let live = d.parse("false", true);
        assert_eq!(d.scope.split().1.end(), end);
        d.abandon(old);
        assert_eq!(d.scope.split().1.end(), end);
        assert!(matches!(
            d.try_reply(old, Ok(Value::Null)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(
            d.reply(live, Value::Boolean(false)).returned(),
            Value::Boolean(false)
        );
    }
}

/// Empty input-conversion frames must resume in stack order even with no scratch.
#[test]
fn nested_conversions() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let wrapper = d.boxed(ObjectKind::Ordinary);
    let args = [wrapper, Value::Undefined, Value::Undefined];
    let outer = d.start(JsonMethod::Parse, args);
    let inner = d.start(JsonMethod::Parse, args);
    assert_eq!(d.scope.split().1.end(), 0);
    assert!(matches!(
        d.try_reply(outer, Ok(Value::Null)),
        Err(Fault::InvalidState)
    ));
    d.abandon(inner);
    assert!(matches!(
        d.try_reply(inner, Ok(Value::Null)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(
        d.reply(outer, Value::Boolean(true)).returned(),
        Value::Boolean(true)
    );
}

/// Matching local slot numbers and lengths cannot redirect a reviver to another heap.
#[test]
fn foreign_reviver() {
    let mut a = Budget::new(&Policy::default());
    let mut b = Budget::new(&Policy::default());
    let mut left = Driver::new(&mut a);
    let mut right = Driver::new(&mut b);
    let first = left.parse("true", true);
    let second = right.parse("true", true);
    let fuel = right.scope.split().0.used(Resource::Fuel);
    assert!(matches!(
        right.try_reply(first, Ok(Value::Null)),
        Err(Fault::InvalidState)
    ));
    core::mem::swap(&mut left.heap, &mut right.heap);
    let (budget, work) = right.scope.split();
    assert!(matches!(
        ready(begin(
            &right.host,
            budget,
            &mut right.heap,
            work,
            JsonMethod::IsRawJson,
            arguments(&[])
        )),
        Err(Fault::InvalidState)
    ));
    right.abandon(second);
    assert!(matches!(
        right.try_reply(second, Ok(Value::Null)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(right.scope.split().0.used(Resource::Fuel), fuel);
    core::mem::swap(&mut left.heap, &mut right.heap);
    assert_eq!(left.reply(first, Value::Null).returned(), Value::Null);
    assert_eq!(right.reply(second, Value::Null).returned(), Value::Null);
}

/// A refused writable view cannot re-expose discarded rows or disturb
/// the scratch depth required to resume the enclosing call.
#[test]
fn refused_append() {
    let mut budget = Budget::new(&Policy::permissive());
    let mut d = Driver::new(&mut budget);
    let live = d.parse("true", true);
    let (budget, work) = d.scope.split();
    let end = work.end();
    let jillclimb_json_work::Entry::Visit(copied) = work.read(end - 1).unwrap() else {
        panic!("missing active visit")
    };
    ready(work.push(&d.host, budget, Edit::Visit(copied))).unwrap();
    work.truncate::<TryReserveError>(budget, end).unwrap();
    let memory = budget.used(Resource::MemoryBytes);
    d.host.inject(Damage::Short);
    assert!(matches!(
        ready(work.push(&d.host, budget, Edit::Empty)),
        Err(Fault::Capacity)
    ));
    assert_eq!(work.end(), end);
    assert!(matches!(work.read(end), Err(Fault::InvalidState)));
    assert_eq!(budget.used(Resource::MemoryBytes), memory);
    assert_eq!(d.reply(live, Value::Null).returned(), Value::Null);
}

/// Partially materialized source links stay invisible on refusal or drop.
#[test]
fn partial_document() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let outer = d.parse("true", true);
    let (budget, work) = d.scope.split();
    let end = work.end();
    let source: Vec<_> = "[0]".encode_utf16().collect();
    for refuse in [false, true] {
        let charge = || Ok::<_, ()>(());
        let input = ready(jillclimb_json_work::Measured::admit(
            &d.host, &source, charge,
        ))
        .unwrap()
        .unwrap();
        let prepared = ready(work.prepare(&d.host, budget, input)).unwrap();
        let mut document = ready(prepared.parse(charge)).unwrap();
        let token = document.pending::<TryReserveError>().unwrap().unwrap();
        token
            .root::<TryReserveError>(Value::Object(d.callback))
            .unwrap();
        if refuse {
            assert!(matches!(
                document.finish::<TryReserveError>(),
                Err(Fault::InvalidState)
            ));
        }
        assert_eq!(work.end(), end);
        assert!(matches!(work.read(end), Err(Fault::InvalidState)));
    }
    assert_eq!(d.reply(outer, Value::Null).returned(), Value::Null);
}

/// An old token with the same position, parent, key and number must
/// not shorten the spelling supplied in a later reviver's context.
#[test]
fn reused_source_token() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let outer = d.parse("false", true);
    let base = d.scope.split().1.end();
    let first = d.parse("[0,1]", true);
    let previous = d.scope.split().1.records(base..base + 3).unwrap()[2];
    d.abandon(first);
    let next = d.parse("[0,1e0]", true);
    d.visit(next, "0", Some("0"));
    let (budget, work) = d.scope.split();
    d.host.inject(Damage::Stale(base + 2, previous));
    let end = work.end();
    probe_end(&d.host, work, budget, end);
    let result = d.try_reply(next, Ok(Value::Number(0.0)));
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert_eq!(d.scope.split().1.end(), base);
    let retry = d.parse("[0,1e0]", true);
    let second = d.reply(retry, Value::Number(0.0));
    d.visit(second, "1", Some("1e0"));
    d.abandon(second);
    assert_eq!(d.reply(outer, Value::Null).returned(), Value::Null);
}

/// Substituting a stale visit must not write the new reply into the old holder.
#[test]
fn reused_visit() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let first = d.parse("[1]", true);
    let old = d.visit(first, "0", Some("1")).0;
    let (_, work) = d.scope.split();
    let end = work.end();
    let previous = work.records(0..end).unwrap()[end - 1];
    d.abandon(first);
    let next = d.parse("[2]", true);
    let current = d.visit(next, "0", Some("2")).0;
    assert_ne!(old, current);
    let (budget, work) = d.scope.split();
    assert_eq!(work.end(), end);
    d.host.inject(Damage::Stale(end - 1, previous));
    probe_end(&d.host, work, budget, end);
    let result = d.try_reply(next, Ok(Value::Number(3.0)));
    for (object, expected) in [(old, 1.0), (current, 2.0)] {
        let Kind::Data { value, .. } = d.own(object, "0").unwrap().kind else {
            panic!("missing value")
        };
        assert_eq!(value, Value::Number(expected));
    }
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert_eq!(d.scope.split().1.end(), 0);
}

/// A getter result belongs to the property originally read, even when
/// the host replays the earlier sibling at the same traversal depth.
#[test]
fn stale_getter() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let a = d.parse(r#"{"a":1,"b":1}"#, true);
    let holder = d.visit(a, "a", Some("1")).0;
    let (_, work) = d.scope.split();
    let end = work.end();
    let previous = work.records(0..end).unwrap()[end - 1];
    d.getter(holder, "b");
    let getter = d.reply(a, Value::Number(1.0));
    assert!(matches!(
        getter.step,
        CallStep::Call {
            args: Arguments::None,
            ..
        }
    ));
    let (budget, work) = d.scope.split();
    assert_eq!(work.end(), end);
    d.host.inject(Damage::Stale(end - 1, previous));
    probe_end(&d.host, work, budget, end);
    let result = d.try_reply(getter, Ok(Value::Number(1.0)));
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert_eq!(d.scope.split().1.end(), 0);
}

/// Proxy length dispatch cannot associate a child's enumeration with an
/// earlier sibling replayed at the same scratch offset.
#[test]
fn stale_proxy_enumeration() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let Value::Object(array) = d.parse("[]", false).returned() else {
        panic!("missing array")
    };
    let proxy = d.proxy(array);
    let mut earlier = None;
    for stale in [true, true, false] {
        let a = d.parse(r#"{"a":1,"b":2}"#, true);
        let holder = d.visit(a, "a", Some("1")).0;
        let (_, work) = d.scope.split();
        let end = work.end();
        let previous = work.records(0..end).unwrap()[end - 1];
        d.set(holder, "b", Descriptor::data(Value::Object(proxy)));
        let length = d.reply(a, Value::Number(1.0));
        d.intercepted(length, proxy, "length", Value::Object(proxy));
        if !stale {
            let child = d.reply(length, Value::Number(0.0));
            assert_eq!(d.visit(child, "b", None).1, Value::Object(proxy));
            let root = d.reply(child, Value::Number(5.0));
            assert_eq!(d.visit(root, "", None).1, Value::Object(holder));
            d.abandon(root);
            continue;
        }
        let (budget, work) = d.scope.split();
        // Replay first an ordinary sibling, then a different enumeration
        // of the same proxy at the same frame and property name.
        let pending = work.records(0..end).unwrap()[end - 1];
        d.host.inject(Damage::Stale(
            end - 1,
            earlier.replace(pending).unwrap_or(previous),
        ));
        probe_end(&d.host, work, budget, end);
        let result = d.try_reply(length, Ok(Value::Number(0.0)));
        assert!(matches!(result, Err(Fault::InvalidState)), "{result:?}");
        assert_eq!(d.scope.split().1.end(), 0);
    }
}

/// A stale serializer at the same depth must not relabel an emitted member.
#[test]
fn stale_walk() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let value = d.parse(r#"{"a":1,"b":2}"#, false).returned();
    let step = d.start(
        JsonMethod::Stringify,
        [value, Value::Object(d.callback), Value::Undefined],
    );
    let a = d.reply(step, value);
    d.replaced(a, "a", Value::Number(1.0));
    let (_, work) = d.scope.split();
    let end = work.end();
    let previous = work.records(0..end).unwrap()[end - 1];
    let b = d.reply(a, Value::Number(1.0));
    d.replaced(b, "b", Value::Number(2.0));
    let (budget, work) = d.scope.split();
    let end = work.end();
    d.host.inject(Damage::Stale(end - 1, previous));
    probe_end(&d.host, work, budget, end);
    let result = d.try_reply(b, Ok(Value::Number(2.0)));
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert_eq!(d.scope.split().1.end(), 0);
    let retry = d.start(
        JsonMethod::Stringify,
        [value, Value::Undefined, Value::Undefined],
    );
    assert_eq!(d.output(retry), r#"{"a":1,"b":2}"#);
}

/// A completed child resumes its own container, even when host storage
/// replays the open branch of an earlier sibling.
#[test]
fn stale_parent() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let first = d.parse(r#"{"a":[1],"b":[2]}"#, true);
    let a = d.visit(first, "0", Some("1")).0;
    let (_, work) = d.scope.split();
    let end = work.end();
    let previous = work.records(0..end).unwrap()[end - 2];
    let next = d.reply(first, Value::Number(1.0));
    assert_eq!(d.visit(next, "a", None).1, Value::Object(a));
    let second = d.reply(next, Value::Object(a));
    let b = d.visit(second, "0", Some("2")).0;
    assert_ne!(a, b);
    let (budget, work) = d.scope.split();
    assert_eq!(work.end(), end);
    d.host.inject(Damage::Stale(end - 2, previous));
    probe_end(&d.host, work, budget, end);
    let result = d.try_reply(second, Ok(Value::Number(2.0)));
    assert!(matches!(result, Err(Fault::InvalidState)), "{result:?}");
    assert_eq!(d.scope.split().1.end(), 0);
}

/// Recovery must not restore an earlier cursor for the same array.
#[test]
fn rewound_cursor() {
    reject_rewound_cursor("[5,6,7]", Value::Number(7.0));
}

/// An earlier property cursor cannot repeat callbacks even for omitted keys.
#[test]
fn rewound_property_cursor() {
    for value in [Value::Number(7.0), Value::Undefined] {
        reject_rewound_cursor(r#"{"x":5,"y":6,"z":7}"#, value);
    }
}

fn reject_rewound_cursor(source: &str, result: Value) {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let outer = d.parse("false", true);
    let base = d.scope.split().1.end();
    // Retain enough capacity to keep the frame in one allocation.
    d.parse("[1,2,3,4,5,6,7,8,9,10,11,12]", false).returned();
    let container = d.parse(source, false).returned();
    let mut step = d.start(
        JsonMethod::Stringify,
        [container, Value::Object(d.callback), Value::Undefined],
    );
    step = d.reply(step, container);
    // The open frame immediately precedes the saved walk. Object keys
    // may occupy a prefix before that frame.
    let frame = d.scope.split().1.end() - 2;
    assert!(frame >= base);
    let old = d.scope.split().1.records(frame..frame + 1).unwrap()[0];
    step = d.reply(step, Value::Number(5.0));
    step = d.reply(step, Value::Number(6.0));
    let (budget, work) = d.scope.split();
    let end = work.end();
    d.host.inject(Damage::Stale(frame, old));
    probe_end(&d.host, work, budget, end);
    assert!(matches!(
        d.try_reply(step, Ok(result)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(d.scope.split().1.end(), base);
    assert_eq!(d.reply(outer, Value::Null).returned(), Value::Null);
    let next = d.start(JsonMethod::Stringify, [container, Value::Null, Value::Null]);
    assert_eq!(d.output(next), source);
}

/// A host cannot reorder completed JSON output while a later replacer runs.
#[test]
fn moved_output_parts() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let outer = d.parse("false", true);
    let base = d.scope.split().1.end();
    let array = d.parse("[5,6,7]", false).returned();
    let args = [array, Value::Object(d.callback), Value::Undefined];
    let mut step = d.start(JsonMethod::Stringify, args);
    for value in [array, Value::Number(5.0), Value::Number(6.0)] {
        step = d.reply(step, value);
    }
    d.replaced(step, "2", Value::Number(7.0));
    let (budget, work) = d.scope.split();
    let end = work.end();
    d.host.inject(Damage::Reorder(base + 1, base + 2));
    probe_end(&d.host, work, budget, end);
    assert!(matches!(
        d.try_reply(step, Ok(Value::Number(7.0))),
        Err(Fault::InvalidState)
    ));
    assert_eq!(d.scope.split().1.end(), base);
    assert_eq!(d.reply(outer, Value::Null).returned(), Value::Null);
}

/// A scalar from abandoned scratch has the right offset but belongs to
/// a different allocation from the one used for a later serialization.
#[test]
fn reused_output_part() {
    reject_reused_output(false);
}

/// An abandoned nested call cannot supply output to another at the same
/// depth even when both use the same allocation and index.
#[test]
fn reused_inner_output_part() {
    reject_reused_output(true);
}

fn reject_reused_output(nested: bool) {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let outer = nested.then(|| d.parse("false", true));
    let base = d.scope.split().1.end();
    let array = d.parse("[5,6,7]", false).returned();
    let args = [array, Value::Object(d.callback), Value::Undefined];
    let mut step = d.start(JsonMethod::Stringify, args);
    for value in [array, Value::Number(99.0), Value::Number(6.0)] {
        step = d.reply(step, value);
    }
    let old = d.scope.split().1.records(base + 1..base + 2).unwrap()[0];
    d.abandon(step);
    let mut step = d.start(JsonMethod::Stringify, args);
    for value in [array, Value::Number(5.0), Value::Number(6.0)] {
        step = d.reply(step, value);
    }
    let (budget, work) = d.scope.split();
    let end = work.end();
    d.host.inject(Damage::Stale(base + 1, old));
    probe_end(&d.host, work, budget, end);
    let result = d.try_reply(step, Ok(Value::Number(7.0)));
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert_eq!(d.scope.split().1.end(), base);
    if let Some(outer) = outer {
        assert_eq!(d.reply(outer, Value::Null).returned(), Value::Null);
    }
    let next = d.start(JsonMethod::Stringify, [array, Value::Null, Value::Null]);
    let Value::String(text) = next.returned() else {
        panic!("expected JSON text")
    };
    assert_eq!(d.text(text), "[5,6,7]");
}

/// Even an unwinding host destructor must return the retiring charge.
#[test]
fn unwinding_scratch_retirement() {
    let host = Local::default();
    let mut budget = Budget::new(&Policy::default());
    let mut scope = WorkScope::new(&mut budget);
    let (budget, work) = scope.split();
    ready(work.push(&host, budget, Edit::Empty)).unwrap();
    host.panic_on_drop.store(true, Relaxed);
    catch_unwind(AssertUnwindSafe(|| {
        work.truncate::<TryReserveError>(budget, 0)
    }))
    .unwrap_err();
    assert_eq!(work.end(), 0);
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
    ready(work.push(&host, budget, Edit::Empty)).unwrap();
    work.truncate::<TryReserveError>(budget, 0).unwrap();
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
}

/// An unwind during growth preserves the new allocation and the live prefix.
#[test]
fn unwinding_scratch_growth() {
    let host = Local::default();
    let mut budget = Budget::new(&Policy::default());
    let mut scope = WorkScope::new(&mut budget);
    let (budget, work) = scope.split();
    ready(work.push(&host, budget, Edit::Empty)).unwrap();
    let bytes = budget.used(Resource::MemoryBytes);
    host.panic_on_drop.store(true, Relaxed);
    catch_unwind(AssertUnwindSafe(|| {
        ready(work.push(&host, budget, Edit::Empty))
    }))
    .unwrap_err();
    assert_eq!(work.end(), 1);
    assert!(budget.used(Resource::MemoryBytes) > bytes);
    work.read(0).unwrap();
    assert_eq!(ready(work.push(&host, budget, Edit::Empty)).unwrap(), 1);
    work.truncate::<TryReserveError>(budget, 0).unwrap();
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
}

/// Capturing names for a first child does not emit an earlier member.
#[test]
fn nested_object_separators() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    for text in [r#"[{"x":1},{"y":2}]"#, r#"{"a":{"x":1},"b":{"y":2}}"#] {
        let container = d.parse(text, false).returned();
        let result = d.start(JsonMethod::Stringify, [container, Value::Null, Value::Null]);
        assert_eq!(d.output(result), text);
    }
}

/// A detached scratch edit cannot issue output in the suspended call.
#[test]
fn detached_scratch_cannot_publish_into_a_later_member() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let outer = d.parse("false", true);
    let base = d.scope.split().1.end();
    d.parse("[1,2,3,4,5,6,7,8,9,10,11,12]", false).returned();
    let array = d.parse("[5,6,7,8]", false).returned();
    let mut step = d.start(
        JsonMethod::Stringify,
        [array, Value::Object(d.callback), Value::Undefined],
    );
    step = d.reply(step, array);
    step = d.reply(step, Value::Number(5.0));
    let (budget, work) = d.scope.split();
    let end = work.end();
    let jillclimb_json_work::Entry::Part(first) = work.read(base + 1).unwrap() else {
        panic!("missing first member")
    };
    let slot = ready(work.push(&d.host, budget, Edit::Part(first))).unwrap();
    assert_eq!(end, slot);
    let old = work.records(slot..slot + 1).unwrap()[0];
    work.truncate::<TryReserveError>(budget, end).unwrap();
    step = d.reply(step, Value::Number(6.0));
    step = d.reply(step, Value::Number(7.0));
    let (budget, work) = d.scope.split();
    let end = work.end();
    d.host.inject(Damage::Stale(slot, old));
    probe_end(&d.host, work, budget, end);
    let result = d.try_reply(step, Ok(Value::Number(8.0)));
    if let Ok(returned) = result {
        panic!("unexpected output {}", d.output(returned))
    }
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert_eq!(d.scope.split().1.end(), base);
    assert_eq!(d.reply(outer, Value::Null).returned(), Value::Null);
}

/// A nested invocation can start only after the current guard yields.
#[test]
fn active_guard_keeps_its_invocation() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let (budget, work) = d.scope.split();
    let context = (&d.host).into();
    let outer = work.begin(budget, &mut d.heap, &context).unwrap();
    let callback = outer.suspend().map_err(|(_, reason)| reason).unwrap();
    let mut inner = work.begin(budget, &mut d.heap, &context).unwrap();
    {
        let (budget, heap, work) = inner.split();
        assert!(matches!(
            work.begin(budget, heap, &context),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            work.resume(budget, heap, callback, &context),
            Err(Fault::InvalidState)
        ));
    }
    inner.complete(&d.host).unwrap();
    work.resume(budget, &mut d.heap, callback, &context)
        .unwrap()
        .complete(&d.host)
        .unwrap();
}

/// Completing a nested replacement must not repeat a parent callback.
#[test]
fn rewound_ancestor() {
    for source in ["[5,6]", r#"{"x":5,"y":6}"#] {
        reject_rewound_ancestor(source);
    }
}

fn reject_rewound_ancestor(source: &str) {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let outer = d.parse("false", true);
    let base = d.scope.split().1.end();
    d.parse("[1,2,3,4,5,6,7,8,9,10,11,12]", false).returned();
    let container = d.parse(source, false).returned();
    let child = d.parse("[7]", false).returned();
    let step = d.start(
        JsonMethod::Stringify,
        [container, Value::Object(d.callback), Value::Undefined],
    );
    let step = d.reply(step, container);
    let frame = d.scope.split().1.end() - 2;
    let old = d.scope.split().1.records(frame..frame + 1).unwrap()[0];
    let step = d.reply(step, Value::Number(5.0));
    let step = d.reply(step, child);
    d.replaced(step, "0", Value::Number(7.0));
    let (budget, work) = d.scope.split();
    let end = work.end();
    d.host.inject(Damage::Stale(frame, old));
    probe_end(&d.host, work, budget, end);
    let result = d.try_reply(step, Ok(Value::Number(7.0)));
    assert!(matches!(result, Err(Fault::InvalidState)), "{result:?}");
    assert_eq!(d.scope.split().1.end(), base);
    assert_eq!(d.reply(outer, Value::Null).returned(), Value::Null);
}

/// A rewound parent may neither repeat a reviver nor edit its escaped holder.
#[test]
fn rewound_reviver_parent() {
    for replacement in [Value::Undefined, Value::Number(3.0)] {
        let mut budget = Budget::new(&Policy::default());
        let mut d = Driver::new(&mut budget);
        let outer = d.parse("false", true);
        let base = d.scope.split().1.end();
        let first = d.parse("[1,2]", true);
        let holder = d.visit(first, "0", Some("1")).0;
        let (_, work) = d.scope.split();
        let end = work.end();
        let old = work.records(0..end).unwrap()[end - 2];
        let second = d.reply(first, Value::Number(1.0));
        let (budget, work) = d.scope.split();
        d.host.inject(Damage::Stale(end - 2, old));
        probe_end(&d.host, work, budget, end);
        let reply = d.try_reply(second, Ok(replacement));
        let Kind::Data { value, .. } = d.own(holder, "1").unwrap().kind else {
            panic!("missing second value");
        };
        assert_eq!(value, Value::Number(2.0));
        assert!(matches!(reply, Err(Fault::InvalidState)));
        assert_eq!(d.scope.split().1.end(), base);
        d.reply(outer, Value::Boolean(false)).returned();
    }
}

/// A shared child has the same holder and ordinal under both siblings.
#[test]
fn aliased_reviver_selection() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let first = d.parse(r#"{"a":[1],"b":[2]}"#, true);
    let shared = d.visit(first, "0", Some("1")).0;
    let (_, work) = d.scope.split();
    let end = work.end();
    let old = work.records(0..end).unwrap()[end - 2];
    let a = d.reply(first, Value::Number(1.0));
    let root = d.visit(a, "a", None).0;
    d.set(root, "b", Descriptor::data(Value::Object(shared)));
    let second = d.reply(a, Value::Object(shared));
    assert_eq!(d.visit(second, "0", None).0, shared);
    let (budget, work) = d.scope.split();
    assert_eq!(work.end(), end);
    d.host.inject(Damage::Stale(end - 2, old));
    probe_end(&d.host, work, budget, end);
    let reply = d.try_reply(second, Ok(Value::Undefined));
    assert!(d.own(shared, "0").is_some());
    assert!(matches!(reply, Err(Fault::InvalidState)));
    assert_eq!(d.scope.split().1.end(), 0);
}

/// Equal invocation and descent counts cannot select another scope's parent.
#[test]
fn independent_parents() {
    use jillclimb_json_work::Entry;
    let mut a = Budget::new(&Policy::default());
    let mut b = Budget::new(&Policy::default());
    let mut a = Driver::new(&mut a);
    let mut b = Driver::new(&mut b);
    let left = a.parse("[1,2]", true);
    let right = b.parse("[3,4]", true);
    let (_, work) = a.scope.split();
    let Entry::Visit(child) = work.read(work.end() - 1).unwrap() else {
        panic!("missing child")
    };
    let parent = child.parent().unwrap();
    let (_, work) = b.scope.split();
    assert!(matches!(
        parent.read(work, child.holder()),
        Err(Fault::InvalidState)
    ));
    parent.read(a.scope.split().1, child.holder()).unwrap();
    a.abandon(left);
    b.abandon(right);
}

/// Neither a foreign nor a same-payer integer table can consume a walk.
#[test]
fn walk_table() {
    for same in [true, false] {
        let mut budget = Budget::new(&Policy::default());
        let mut peer = Budget::new(&Policy::default());
        let mut source = BigInts::new();
        let mut sibling = BigInts::new();
        let id = ready(source.intern_i128(&Storage, &mut budget, 12)).unwrap();
        let payer = if same { &mut budget } else { &mut peer };
        let peer_id = ready(sibling.intern_i128(&Storage, payer, 37)).unwrap();
        assert_eq!(id.index(), peer_id.index());
        assert_ne!(id, peer_id);
        let mut d = Driver::new(&mut budget);
        let empty = d.key("");
        let args = [d.boxed(ObjectKind::String(empty))];
        let (budget, work) = d.scope.split();
        let own = Context::new(&d.host, budget, &mut source).unwrap();
        let payer = if same { &mut *budget } else { &mut peer };
        let other = Context::new(&d.host, payer, &mut sibling).unwrap();
        let mut guard = work.begin(budget, &mut d.heap, &own).unwrap();
        let call = Request::Begin(arguments(&args));
        let CallStep::Call { resume, .. } = ready(stringify(&own, &mut guard, call)).unwrap()
        else {
            panic!("missing conversion");
        };
        let end = guard.split().2.end();
        let fuel = guard.split().0.used(Resource::Fuel);
        let reply = Request::Resume(resume, Ok(Value::BigInt(id)));
        let got = ready(stringify(&other, &mut guard, reply));
        assert!(matches!(got, Err(Fault::InvalidState)), "{got:?}");
        assert_eq!(guard.split().2.end(), end);
        assert_eq!(guard.split().0.used(Resource::Fuel), fuel);
        let reply = Request::Resume(resume, Ok(Value::BigInt(id)));
        let CallStep::Complete(BuiltinStep::Return(Value::String(text))) =
            ready(stringify(&own, &mut guard, reply)).unwrap()
        else {
            panic!("missing result");
        };
        guard.complete(&d.host).unwrap();
        assert_eq!(d.text(text), r#""12""#);
    }
}

/// Even when one budget funds both heaps, the initial holder must be
/// created in the transaction of the call that produced the document.
#[test]
fn foreign_document_heap() {
    let mut budget = Budget::new(&Policy::default());
    let mut peer = Budget::new(&Policy::default());
    let mut a = Driver::new(&mut budget);
    let (budget, work) = a.scope.split();
    ready(a.heap.reserve(&a.host, budget, 7, 8)).unwrap();
    let mut guard = work.begin(budget, &mut a.heap, &(&a.host).into()).unwrap();
    let (budget, mut heap, work) = guard.split_parse();
    let charge = || Ok::<_, ()>(());
    let source = [u16::from(b'0')];
    let input = ready(jillclimb_json_work::Measured::admit(
        &a.host, &source, charge,
    ))
    .unwrap()
    .unwrap();
    let prepared = ready(work.prepare(&a.host, budget, input)).unwrap();
    let mut document = ready(prepared.parse(charge)).unwrap();
    let root = document.pending::<TryReserveError>().unwrap().unwrap();
    root.root::<TryReserveError>(Value::Number(0.0)).unwrap();
    let (_, document) = document.finish::<TryReserveError>().unwrap();
    let fuel = peer.used(Resource::Fuel);
    assert!(matches!(
        work.root_visit(&a.host, &mut peer, &mut heap.batch(), document),
        Err(Fault::InvalidState)
    ));
    assert_eq!(peer.used(Resource::Fuel), fuel);
    {
        let mut b = Driver::new(budget);
        let (budget, scratch) = b.scope.split();
        ready(b.heap.reserve(&b.host, budget, 7, 8)).unwrap();
        let mut sibling = scratch
            .begin(budget, &mut b.heap, &(&b.host).into())
            .unwrap();
        let (budget, mut other, _) = sibling.split_parse();
        let fuel = budget.used(Resource::Fuel);
        assert!(matches!(
            work.root_visit(&b.host, budget, &mut other.batch(), document),
            Err(Fault::InvalidState)
        ));
        assert_eq!(budget.used(Resource::Fuel), fuel);
        sibling.complete(&b.host).unwrap();
    }
    work.root_visit(&a.host, budget, &mut heap.batch(), document)
        .unwrap();
    guard.complete(&a.host).unwrap();
}

/// Reordered replacer names cannot redirect a trie walk after a nested getter.
#[test]
fn moved_replacer_names() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let outer = d.parse("false", true);
    let base = d.scope.split().1.end();
    let object = d.parse("{}", false).returned();
    let Value::Object(list) = d.parse("[11,12,null]", false).returned() else {
        panic!()
    };
    d.getter(list, "2");
    let args = [object, Value::Object(list), Value::Undefined];
    let nested = d.start(JsonMethod::Stringify, args);
    let (budget, work) = d.scope.split();
    let end = work.end();
    d.host.inject(Damage::Reorder(base, base + 1));
    probe_end(&d.host, work, budget, end);
    assert!(matches!(
        d.try_reply(nested, Ok(Value::Number(12.0))),
        Err(Fault::InvalidState)
    ));
    assert_eq!(d.scope.split().1.end(), base);
    let nested = d.start(JsonMethod::Stringify, args);
    let Value::String(id) = d.reply(nested, Value::Number(12.0)).returned() else {
        panic!()
    };
    assert_eq!(d.text(id), "{}");
    assert_eq!(d.reply(outer, Value::Null).returned(), Value::Null);
}

/// A restored older parent in the same allocation cannot hide an existing
/// name and serialize the duplicate twice.
#[test]
fn missing_replacer_link() {
    let mut budget = Budget::new(&Policy::default());
    let mut d = Driver::new(&mut budget);
    let outer = d.parse("false", true);
    let base = d.scope.split().1.end();
    d.parse("[1,2,3,4,5,6,7,8,9,10,11,12]", false).returned();
    let object = d.parse(r#"{"11":1,"12":2}"#, false).returned();
    let Value::Object(list) = d.parse("[11,null,null]", false).returned() else {
        panic!()
    };
    d.getter(list, "1");
    d.getter(list, "2");
    let args = [object, Value::Object(list), Value::Undefined];
    let nested = d.start(JsonMethod::Stringify, args);
    let old = d.scope.split().1.records(base..base + 1).unwrap()[0];
    let nested = d.reply(nested, Value::Number(12.0));
    let (budget, work) = d.scope.split();
    let end = work.end();
    d.host.inject(Damage::Stale(base, old));
    probe_end(&d.host, work, budget, end);
    assert!(matches!(
        d.try_reply(nested, Ok(Value::Number(12.0))),
        Err(Fault::InvalidState)
    ));
    assert_eq!(d.scope.split().1.end(), base);
    let nested = d.start(JsonMethod::Stringify, args);
    let nested = d.reply(nested, Value::Number(12.0));
    let Value::String(id) = d.reply(nested, Value::Number(12.0)).returned() else {
        panic!()
    };
    assert_eq!(d.text(id), r#"{"11":1,"12":2}"#);
    assert_eq!(d.reply(outer, Value::Null).returned(), Value::Null);
}
