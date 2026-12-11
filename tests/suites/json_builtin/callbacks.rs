//! Guest-visible JSON continuations driven by explicit test responses.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;

use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep};
use jillclimb_heap::{Heap, ObjectKind, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, JsonMethod, WellKnownSymbol};
use jillclimb_json_builtin::{Resume, WorkScope, begin, resume};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

struct Driver<'a> {
    scope: WorkScope<'a, Local>,
    heap: Heap<Local>,
    callback: ObjectId,
}

impl<'a> Driver<'a> {
    fn new(budget: &'a mut Budget) -> Self {
        let heap = ready(jillclimb_bootstrap::initialize(&Local, budget)).unwrap();
        let callback = heap.intrinsic(Intrinsic::FunctionPrototype).unwrap();
        Self {
            scope: WorkScope::new(budget),
            heap,
            callback,
        }
    }

    fn start(&mut self, method: JsonMethod, args: [Value; 3]) -> Active {
        let (budget, work) = self.scope.split();
        let step = ready(begin(
            &Local,
            budget,
            &mut self.heap,
            work,
            method,
            arguments(&args),
        ))
        .unwrap();
        Active { args, step }
    }

    fn try_reply(
        &mut self,
        active: Active,
        result: Result<Value, Value>,
    ) -> Result<Active, Fault<TryReserveError>> {
        let CallStep::Call { resume: next, .. } = active.step else {
            panic!("{active:?}")
        };
        let (budget, work) = self.scope.split();
        let step = ready(resume(
            &Local,
            budget,
            &mut self.heap,
            work,
            next,
            arguments(&active.args),
            result,
        ))?;
        Ok(Active { step, ..active })
    }

    fn reply(&mut self, active: Active, value: Value) -> Active {
        self.try_reply(active, Ok(value)).unwrap()
    }

    fn abandon(&mut self, active: Active) {
        let CallStep::Call { resume: next, .. } = active.step else {
            panic!("{active:?}")
        };
        let (budget, work) = self.scope.split();
        drop(resume(
            &Local,
            budget,
            &mut self.heap,
            work,
            next,
            arguments(&active.args),
            Ok(Value::Undefined),
        ));
    }

    fn key(&mut self, name: &str) -> StringId {
        let (budget, _) = self.scope.split();
        ready(self.heap.reserve(&Local, budget, 1, name.len())).unwrap();
        self.heap.intern_str(&Local, budget, name).unwrap()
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
        self.heap.own(&Local, budget, object, key).unwrap()
    }

    fn set(&mut self, object: ObjectId, name: &str, d: Descriptor) {
        let key = PropertyKey::String(self.key(name));
        let (budget, _) = self.scope.split();
        ready(self.heap.reserve(&Local, budget, 1, 0)).unwrap();
        assert!(
            self.heap
                .define(&Local, budget, object, key, d.into())
                .unwrap()
        );
    }

    fn boxed(&mut self, kind: ObjectKind) -> Value {
        let (budget, _) = self.scope.split();
        ready(self.heap.reserve(&Local, budget, 2, 0)).unwrap();
        let wrapper = self.heap.create_object(&Local, budget, kind, None).unwrap();
        let symbol = self.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap();
        assert!(
            self.heap
                .define(
                    &Local,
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
        ready(self.heap.reserve(&Local, budget, 1, 0)).unwrap();
        self.heap.create_object(&Local, budget, kind, None).unwrap()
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
        assert_eq!(
            self.request(active, Intrinsic::ReflectGetOwnPropertyDescriptor)
                .as_ref(),
            &[Value::Object(id), Value::String(self.key(key))],
        );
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
    args: [Value; 3],
    step: CallStep<Resume>,
}

impl Active {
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
    budget.charge(&Local, Resource::Fuel, charge).unwrap();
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
            .delete(&Local, d.scope.split().0, object, key)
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
            .delete(&Local, d.scope.split().0, array, key)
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
            work.guard(budget, base + 1),
            Err(Fault::InvalidState)
        ));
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
                let records = work.records_mut(&Local, budget, base..end).unwrap();
                assert!(records.len() >= 2);
                let slot = if container {
                    records.first_mut()
                } else {
                    records.last_mut()
                };
                let slot = slot.unwrap();
                assert_eq!(
                    slot.parsed().is_some(),
                    container && method == JsonMethod::Parse
                );
                *slot = jillclimb_json_builtin::JsonRecord::default();
                assert!(matches!(
                    d.try_reply(step, Ok(Value::Number(1.0))),
                    Err(Fault::InvalidState)
                ));
                let (budget, work) = d.scope.split();
                assert_eq!(work.end(), base);
                assert!(matches!(work.records(base..end), Err(Fault::InvalidState)));
                assert!(matches!(
                    work.records_mut(&Local, budget, base..end),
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
    let value = Value::BigInt(jillclimb_value::BigIntId::new(0));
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
                .delete(&Local, budget, root, PropertyKey::String(zero))
                .unwrap()
        );
        assert!(
            d.heap
                .set_prototype(&Local, budget, root, Some(proxy))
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
                .set_prototype(&Local, d.scope.split().0, proto, Some(proxy))
                .unwrap()
        );
        let primitive = Value::BigInt(jillclimb_value::BigIntId::new(0));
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
        let proxy = d.proxy(array);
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
            .transition(&Local, d.scope.split().0, proxy, |_| {
                Ok(ObjectKind::Proxy {
                    kind: ProxyKind::Object,
                    slots: None,
                })
            })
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
                budget.charge(&Local, Resource::Fuel, left).unwrap();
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
                &Local,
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
