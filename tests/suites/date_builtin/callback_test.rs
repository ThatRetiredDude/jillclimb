//! Replay guest callback completions without consuming a native stack frame.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_date_builtin::Resume;
use jillclimb_heap::{Heap, ObjectKind, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{DateMethod, Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

struct Realm {
    heap: Heap<Local>,
    budget: Budget,
    hook: ObjectId,
}

impl Realm {
    fn new() -> Self {
        let mut budget = Budget::new(&Policy::default());
        let heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let hook = heap.intrinsic(Intrinsic::Date).unwrap();
        Self { heap, budget, hook }
    }

    fn object(&mut self, kind: ObjectKind) -> ObjectId {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, 0)).unwrap();
        self.heap
            .create_object(&Local, &mut self.budget, kind, None)
            .unwrap()
    }

    fn string(&mut self, text: &str) -> Value {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, text.len())).unwrap();
        Value::String(
            self.heap
                .intern_str(&Local, &mut self.budget, text)
                .unwrap(),
        )
    }

    fn define(&mut self, object: ObjectId, key: PropertyKey, descriptor: Descriptor) {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, 0)).unwrap();
        assert!(
            self.heap
                .define(&Local, &mut self.budget, object, key, descriptor.into())
                .unwrap()
        );
    }

    fn argument(&mut self) -> ObjectId {
        let object = self.object(ObjectKind::Ordinary);
        let key = PropertyKey::Symbol(self.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
        self.define(object, key, Descriptor::data(Value::Object(self.hook)));
        object
    }

    fn getter(&mut self, object: ObjectId, name: &str, callee: ObjectId) {
        let Value::String(key) = self.string(name) else {
            panic!();
        };
        self.define(
            object,
            PropertyKey::String(key),
            Descriptor {
                configurable: true,
                enumerable: true,
                kind: Kind::Accessor {
                    get: Some(callee),
                    set: None,
                },
            },
        );
    }

    fn begin(&mut self, method: DateMethod, call: Call<'_>) -> CallStep<Resume> {
        ready(jillclimb_date_builtin::begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            method,
            call,
        ))
        .unwrap()
    }

    fn resume(&mut self, next: Resume, call: Call<'_>, value: Value) -> CallStep<Resume> {
        ready(jillclimb_date_builtin::resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            next,
            call,
            Ok(value),
        ))
        .unwrap()
    }

    fn conversion(&mut self, step: CallStep<Resume>, object: ObjectId, hint: &str) -> Resume {
        nested(step, self.hook, object, &[self.string(hint)])
    }

    fn intercepted(
        &mut self,
        step: CallStep<Resume>,
        target: ObjectId,
        name: &str,
        receiver: ObjectId,
    ) -> Resume {
        let CallStep::Call {
            callee,
            args,
            resume,
            ..
        } = step
        else {
            panic!("{step:?}")
        };
        assert_eq!(callee, self.heap.intrinsic(Intrinsic::ReflectGet).unwrap());
        assert_eq!(
            args.as_ref(),
            &[
                Value::Object(target),
                self.string(name),
                Value::Object(receiver)
            ]
        );
        resume
    }
}

fn nested(
    step: CallStep<Resume>,
    target: ObjectId,
    object: ObjectId,
    expected: &[Value],
) -> Resume {
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = step
    else {
        panic!("expected callback, got {step:?}");
    };
    assert_eq!(callee, target);
    assert_eq!(receiver, Value::Object(object));
    assert_eq!(args.as_ref(), expected);
    resume
}

fn outcome(step: CallStep<Resume>) -> BuiltinStep {
    let CallStep::Complete(outcome) = step else {
        panic!("expected completion, got {step:?}");
    };
    outcome
}

fn method(object: ObjectId, args: &[Value]) -> Call<'_> {
    Call {
        receiver: Value::Object(object),
        new_target: None,
        args,
    }
}

/// Capture receiver defaults before coercion. An invalid starting date still
/// converts every supplied component, without clobbering a reentrant update.
#[test]
fn original_fields() {
    let mut js = Realm::new();
    let arg = js.argument();
    let args = [Value::Object(arg); 2];
    for original in [3_723_456.0, f64::NAN] {
        let date = js.object(ObjectKind::Date(original));
        let call = method(date, &args);
        let step = js.begin(DateMethod::SetUtcHours, call);
        let next = js.conversion(step, arg, "number");
        let change = method(date, &[Value::Number(86_400_100.0)]);
        assert_eq!(
            outcome(js.begin(DateMethod::SetTime, change)),
            BuiltinStep::Return(Value::Number(86_400_100.0))
        );
        let step = js.resume(next, call, Value::Number(5.0));
        let next = js.conversion(step, arg, "number");
        let result = outcome(js.resume(next, call, Value::Number(18.0)));
        if original.is_nan() {
            assert!(matches!(result,BuiltinStep::Return(Value::Number(n)) if n.is_nan()));
            assert_eq!(js.heap.kind(date).unwrap(), ObjectKind::Date(86_400_100.0));
        } else {
            assert_eq!(result, BuiltinStep::Return(Value::Number(19_083_456.0)));
            assert_eq!(js.heap.kind(date).unwrap(), ObjectKind::Date(19_083_456.0));
        }
    }
}

/// Seven calls contribute fields in order. Excess arguments stay unread.
#[test]
fn utc_components() {
    let mut js = Realm::new();
    let object = js.argument();
    let args = [Value::Object(object); 8];
    let call = method(js.hook, &args);
    let mut step = js.begin(DateMethod::Utc, call);
    for n in [1970.0, 0.0, 2.0, 1.0, 2.0, 3.0, 4.0] {
        let next = js.conversion(step, object, "number");
        step = js.resume(next, call, Value::Number(n));
    }
    assert_eq!(
        outcome(step),
        BuiltinStep::Return(Value::Number(90_123_004.0))
    );
}

/// Constructor argument coercion uses the default hint and precedes
/// new-target prototype lookup. Static parsing requests the string hint.
#[test]
fn argument_then_prototype() {
    let mut js = Realm::new();
    let object = js.argument();
    let target = js.object(ObjectKind::Ordinary);
    let custom = js.object(ObjectKind::Ordinary);
    let args = [Value::Object(object)];
    let call = Call {
        receiver: Value::Undefined,
        new_target: Some(target),
        args: &args,
    };
    let step = js.begin(DateMethod::Constructor, call);
    let next = js.conversion(step, object, "default");
    js.getter(target, "prototype", js.hook);
    let instant = js.string("1970-01-01T00:00:00.007Z");
    let next = nested(js.resume(next, call, instant), js.hook, target, &[]);
    let result = outcome(js.resume(next, call, Value::Object(custom)));
    let BuiltinStep::Return(Value::Object(date)) = result else {
        panic!();
    };
    assert_eq!(js.heap.kind(date).unwrap(), ObjectKind::Date(7.0));
    assert_eq!(js.heap.prototype(date).unwrap(), Some(custom));
    let call = method(object, &args);
    let step = js.begin(DateMethod::Parse, call);
    let next = js.conversion(step, object, "string");
    assert_eq!(
        outcome(js.resume(next, call, instant)),
        BuiltinStep::Return(Value::Number(7.0))
    );
}

/// Generic `toJSON` converts before looking up `toISOString`. Nonfinite
/// numbers skip both getter and invocation. Any return type is permitted.
#[test]
fn json_protocol() {
    let mut js = Realm::new();
    let object = js.argument();
    let call = method(object, &[]);
    let step = js.begin(DateMethod::ToJson, call);
    let next = js.conversion(step, object, "number");
    assert_eq!(
        outcome(js.resume(next, call, Value::Number(f64::NEG_INFINITY))),
        BuiltinStep::Return(Value::Null)
    );
    let step = js.begin(DateMethod::ToJson, call);
    let next = js.conversion(step, object, "number");
    let getter = js.heap.intrinsic(Intrinsic::Boolean).unwrap();
    js.getter(object, "toISOString", getter);
    let step = js.resume(next, call, Value::Null);
    let next = nested(step, getter, object, &[]);
    let step = js.resume(next, call, Value::Object(js.hook));
    let next = nested(step, js.hook, object, &[]);
    assert_eq!(
        outcome(js.resume(next, call, Value::Object(object))),
        BuiltinStep::Return(Value::Object(object))
    );
}

/// Date's generic default hint means string-first. A failed first method
/// discovers a second method installed only after the guest callback.
#[test]
fn ordinary_fallback() {
    let mut js = Realm::new();
    let object = js.argument();
    let getter = js.heap.intrinsic(Intrinsic::Boolean).unwrap();
    js.getter(object, "toString", getter);
    let args = [js.string("default")];
    let call = method(object, &args);
    let next = nested(js.begin(DateMethod::ToPrimitive, call), getter, object, &[]);
    let next = nested(
        js.resume(next, call, Value::Object(js.hook)),
        js.hook,
        object,
        &[],
    );
    js.getter(object, "valueOf", getter);
    let next = nested(
        js.resume(next, call, Value::Object(object)),
        getter,
        object,
        &[],
    );
    assert_eq!(
        outcome(js.resume(next, call, Value::Null)),
        BuiltinStep::Error(ErrorKind::Type)
    );
}

/// A guest throw preserves its identity. Fuel failure during resumption
/// stays outside guest handling and cannot publish a setter update.
#[test]
fn abrupt_completion() {
    let mut js = Realm::new();
    let arg = js.argument();
    let args = [Value::Object(arg)];
    let old = ObjectKind::Date(123.0);
    let date = js.object(old);
    let call = method(date, &args);
    let step = js.begin(DateMethod::SetTime, call);
    let next = js.conversion(step, arg, "number");
    let thrown = Value::Object(arg);
    let step = ready(jillclimb_date_builtin::resume(
        &Local,
        &mut js.budget,
        &mut js.heap,
        next,
        call,
        Err(thrown),
    ))
    .unwrap();
    assert_eq!(outcome(step), BuiltinStep::Throw(thrown));
    let step = js.begin(DateMethod::SetTime, call);
    let next = js.conversion(step, arg, "number");
    let Limit::Finite(limit) = js.budget.policy().limit(Resource::Fuel) else {
        panic!()
    };
    js.budget
        .charge(
            &Local,
            Resource::Fuel,
            limit - js.budget.used(Resource::Fuel),
        )
        .unwrap();
    assert!(matches!(
        ready(jillclimb_date_builtin::resume(
            &Local,
            &mut js.budget,
            &mut js.heap,
            next,
            call,
            Ok(Value::Null)
        )),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    assert_eq!(js.heap.kind(date).unwrap(), old);
}

/// Subsequent guest calls reuse the native stack. Seven component callbacks
/// and nested prototype selection must fit on a bounded worker stack.
#[test]
fn bounded_callbacks() {
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            utc_components();
            argument_then_prototype();
            json_protocol();
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Both the intercepted method lookup and the method itself receive
/// the coerced object even when the proxy is an ancestor.
#[test]
fn inherited_iso_method() {
    let mut js = Realm::new();
    let object = js.argument();
    let handler = js.object(ObjectKind::Ordinary);
    let proxy = js.object(ObjectKind::Proxy {
        kind: ProxyKind::Object,
        slots: Some(ProxySlots {
            target: handler,
            handler,
        }),
    });
    let call = method(object, &[]);
    let step = js.begin(DateMethod::ToJson, call);
    let next = js.conversion(step, object, "number");
    assert!(
        js.heap
            .set_prototype(&Local, &mut js.budget, object, Some(proxy))
            .unwrap()
    );
    let step = js.resume(next, call, Value::Number(0.0));
    let next = js.intercepted(step, proxy, "toISOString", object);
    let step = js.resume(next, call, Value::Object(js.hook));
    let next = nested(step, js.hook, object, &[]);
    let output = js.string("custom");
    assert_eq!(
        outcome(js.resume(next, call, output)),
        BuiltinStep::Return(output)
    );
}

/// Revocation during the prototype read matters only for a non-object
/// result, which requires consulting the constructor's realm.
#[test]
fn prototype_after_revocation() {
    let mut js = Realm::new();
    let handler = js.object(ObjectKind::Ordinary);
    for value in [Value::Null, Value::Object(handler)] {
        let kind = ProxyKind::Constructor;
        let proxy = js.object(ObjectKind::Proxy {
            kind,
            slots: Some(ProxySlots {
                target: js.hook,
                handler,
            }),
        });
        let call = Call {
            receiver: Value::Undefined,
            new_target: Some(proxy),
            args: &[Value::Number(27.0)],
        };
        let step = js.begin(DateMethod::Constructor, call);
        let next = js.intercepted(step, proxy, "prototype", proxy);
        js.heap
            .transition(&Local, &mut js.budget, proxy, |_| {
                Ok(ObjectKind::Proxy { kind, slots: None })
            })
            .unwrap();
        let result = outcome(js.resume(next, call, value));
        if let Value::Object(p) = value {
            let BuiltinStep::Return(Value::Object(date)) = result else {
                panic!("{result:?}")
            };
            assert_eq!(js.heap.kind(date).unwrap(), ObjectKind::Date(27.0));
            assert_eq!(js.heap.prototype(date).unwrap(), Some(p));
        } else {
            assert_eq!(result, BuiltinStep::Error(ErrorKind::Type));
        }
    }
}
