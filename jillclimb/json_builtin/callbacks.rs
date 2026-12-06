//! Guest-visible JSON continuations driven by explicit test responses.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;

use call::{Arguments, BuiltinStep, Call, CallStep};
use heap::{Heap, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::{Intrinsic, JsonMethod, WellKnownSymbol};
use json_builtin::{Resume, WorkScope, begin, resume};
use policy::{Budget, Fault, Limit, Policy, Resource};
use property::{Descriptor, Kind};
use value::{ObjectId, PropertyKey, StringId, Value};

struct Driver<'a> {
    scope: WorkScope<'a, Local>,
    heap: Heap<Local>,
    callback: ObjectId,
}

impl<'a> Driver<'a> {
    fn new(budget: &'a mut Budget) -> Self {
        let heap = ready(bootstrap::initialize(&Local, budget)).unwrap();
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
        BuiltinStep::Error(call::ErrorKind::Type)
    );
    assert_eq!(d.scope.split().1.end(), 0);
}
