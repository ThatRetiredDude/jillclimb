//! Guest conversions and observable error property order.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_bootstrap::initialize;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_error_builtin::{Resume, begin, resume};
use jillclimb_heap::{ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, ErrorMethod, Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, OwnedBudget, Policy};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

struct Realm {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
}

impl Realm {
    fn new() -> Self {
        let mut budget = Budget::new(&Policy::default());
        let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 48, 128)).unwrap();
        Self { heap, budget }
    }

    fn object(&mut self, kind: ObjectKind, parent: Option<ObjectId>) -> ObjectId {
        self.heap
            .create_object(&Local, &mut self.budget, kind, parent)
            .unwrap()
    }

    fn set(&mut self, id: ObjectId, name: &str, kind: Kind) {
        let key = PropertyKey::String(
            self.heap
                .intern_str(&Local, &mut self.budget, name)
                .unwrap(),
        );
        let descriptor = Descriptor {
            configurable: true,
            enumerable: false,
            kind,
        };
        assert!(
            self.heap
                .define(&Local, &mut self.budget, id, key, descriptor.into())
                .unwrap()
        );
    }

    fn data(&mut self, id: ObjectId, name: &str, value: Value) {
        self.set(id, name, Descriptor::data(value).kind);
    }

    fn getter(&mut self, id: ObjectId, name: &str, get: ObjectId) {
        self.set(
            id,
            name,
            Kind::Accessor {
                get: Some(get),
                set: None,
            },
        );
    }

    fn own(&mut self, id: ObjectId, name: &str) -> Option<Value> {
        let units: Vec<_> = name.encode_utf16().collect();
        let key = PropertyKey::String(self.heap.find(&Local, &mut self.budget, &units).unwrap()?);
        let d = self.heap.own(&Local, &mut self.budget, id, key).unwrap()?;
        assert!(d.configurable && !d.enumerable);
        let Kind::Data {
            writable: true,
            value,
        } = d.kind
        else {
            panic!("expected data")
        };
        Some(value)
    }

    fn begin(&mut self, method: ErrorMethod, call: Call<'_>) -> CallStep<Resume> {
        ready(begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            method,
            call,
        ))
        .unwrap()
    }

    fn resume(&mut self, next: Resume, result: Result<Value, Value>) -> CallStep<Resume> {
        ready(resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            next,
            result,
        ))
        .unwrap()
    }

    fn text(&self, value: Value) -> &[u16] {
        let Value::String(id) = value else {
            panic!("missing text")
        };
        self.heap.string(id).unwrap()
    }
}

fn returned(step: CallStep<Resume>) -> Value {
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        panic!("missing return: {step:?}")
    };
    value
}

fn request(step: CallStep<Resume>, target: ObjectId, object: ObjectId) -> Resume {
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = step
    else {
        panic!("missing request: {step:?}")
    };
    assert_eq!(callee, target);
    assert_eq!(receiver, Value::Object(object));
    assert!(args.as_ref().is_empty());
    resume
}

/// Native error functions choose their original prototypes. The brand
/// belongs to the instance even when its prototype chain changes.
#[test]
fn native_errors() {
    let mut r = Realm::new();
    let call = Call {
        receiver: Value::Null,
        new_target: None,
        args: &[],
    };
    for (method, prototype) in [
        (ErrorMethod::Constructor, Intrinsic::ErrorPrototype),
        (ErrorMethod::TypeError, Intrinsic::TypeErrorPrototype),
        (ErrorMethod::EvalError, Intrinsic::EvalErrorPrototype),
        (ErrorMethod::RangeError, Intrinsic::RangeErrorPrototype),
        (
            ErrorMethod::ReferenceError,
            Intrinsic::ReferenceErrorPrototype,
        ),
        (ErrorMethod::SyntaxError, Intrinsic::SyntaxErrorPrototype),
        (ErrorMethod::UriError, Intrinsic::UriErrorPrototype),
        (
            ErrorMethod::SuppressedError,
            Intrinsic::SuppressedErrorPrototype,
        ),
    ] {
        let Value::Object(id) = returned(r.begin(method, call)) else {
            panic!("no error")
        };
        let proto = r.heap.intrinsic(prototype).unwrap();
        assert_eq!(r.heap.prototype(id).unwrap(), Some(proto));
        assert_eq!(r.own(id, "message"), None);
        assert_eq!(r.own(id, "cause"), None);
        if method == ErrorMethod::SuppressedError {
            assert_eq!(r.own(id, "error"), Some(Value::Undefined));
            assert_eq!(r.own(id, "suppressed"), Some(Value::Undefined));
        }
        assert!(
            r.heap
                .set_prototype(&Local, &mut r.budget, id, None)
                .unwrap()
        );
        for (arg, result) in [
            (Value::Object(id), true),
            (Value::Object(proto), false),
            (Value::Null, false),
        ] {
            let call = Call {
                args: &[arg],
                ..call
            };
            assert_eq!(
                returned(r.begin(ErrorMethod::IsError, call)),
                Value::Boolean(result)
            );
        }
    }
}

/// Derived prototype lookup precedes message conversion. An inherited cause
/// getter runs last and an undefined result still installs the own property.
#[test]
fn constructor_effects() {
    let mut r = Realm::new();
    let target = r.object(
        ObjectKind::Builtin(Builtin::Error(ErrorMethod::Constructor)),
        None,
    );
    let prototype = r.object(ObjectKind::Ordinary, None);
    let input = r.object(ObjectKind::Ordinary, None);
    let options = r.object(ObjectKind::Ordinary, Some(prototype));
    let get = r.heap.intrinsic(Intrinsic::FunctionPrototype).unwrap();
    r.getter(target, "prototype", get);
    r.data(input, "toString", Value::Object(get));
    let call = Call {
        receiver: Value::Undefined,
        new_target: Some(target),
        args: &[Value::Object(input), Value::Object(options)],
    };
    let next = request(r.begin(ErrorMethod::TypeError, call), get, target);
    let next = request(r.resume(next, Ok(Value::Object(prototype))), get, input);
    r.getter(prototype, "cause", get);
    let next = request(r.resume(next, Ok(Value::Undefined)), get, options);
    let Value::Object(id) = returned(r.resume(next, Ok(Value::Undefined))) else {
        panic!("no error")
    };
    assert_eq!(r.heap.prototype(id).unwrap(), Some(prototype));
    assert_eq!(r.own(id, "cause"), Some(Value::Undefined));
    let message = r.own(id, "message").unwrap();
    assert_eq!(r.text(message), &b"undefined".map(u16::from));
}

/// The generic method handles missing fields, empty names and lone
/// surrogates without coercing them through native Unicode strings.
#[test]
fn error_text() {
    let mut r = Realm::new();
    let object = r.object(ObjectKind::Ordinary, None);
    let call = Call {
        receiver: Value::Object(object),
        new_target: None,
        args: &[],
    };
    let method = ErrorMethod::ToString;
    let value = returned(r.begin(method, call));
    assert_eq!(r.text(value), &b"Error".map(u16::from));
    let message = Value::String(r.heap.intern(&Local, &mut r.budget, &[0xd800, 0]).unwrap());
    r.data(object, "message", message);
    let value = returned(r.begin(method, call));
    assert_eq!(r.text(value), &[69, 114, 114, 111, 114, 58, 32, 0xd800, 0]);
    let empty = Value::String(r.heap.intern(&Local, &mut r.budget, &[]).unwrap());
    r.data(object, "name", empty);
    assert_eq!(returned(r.begin(method, call)), message);
    r.data(object, "name", Value::Null);
    r.data(object, "message", empty);
    let value = returned(r.begin(method, call));
    assert_eq!(r.text(value), &b"null".map(u16::from));
}

/// Name conversion reads a later message only on success. A throw or
/// a symbol conversion error must not dispatch the message getter.
#[test]
fn ordered_getters() {
    let mut r = Realm::new();
    let object = r.object(ObjectKind::Ordinary, None);
    let value = r.object(ObjectKind::Ordinary, None);
    let get = r.heap.intrinsic(Intrinsic::FunctionPrototype).unwrap();
    r.getter(object, "name", get);
    r.data(value, "toString", Value::Object(get));
    let call = Call {
        receiver: Value::Object(object),
        new_target: None,
        args: &[],
    };
    let next = request(r.begin(ErrorMethod::ToString, call), get, object);
    let next = request(r.resume(next, Ok(Value::Object(value))), get, value);
    r.getter(object, "message", get);
    let symbol = Value::Symbol(r.heap.well_known(WellKnownSymbol::Iterator).unwrap());
    assert!(matches!(
        r.resume(next, Ok(symbol)),
        CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
    ));
    let next = request(r.resume(next, Ok(Value::Boolean(true))), get, object);
    let reason = Value::Object(object);
    assert!(
        matches!(r.resume(next,Err(reason)),CallStep::Complete(BuiltinStep::Throw(v)) if v == reason)
    );
    let result = returned(r.resume(next, Ok(Value::Number(3.0))));
    assert_eq!(r.text(result), &b"true: 3".map(u16::from));
}

/// Formatting an integer message uses the original method without
/// consulting a replaced public property or passing a radix.
#[test]
fn integer_message() {
    let mut r = Realm::new();
    let prototype = r.heap.intrinsic(Intrinsic::BigIntPrototype).unwrap();
    r.data(prototype, "toString", Value::Null);
    let integer = Value::BigInt(jillclimb_value::BigIntSpace::fresh().unwrap().id(1));
    let call = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[integer],
    };
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = r.begin(ErrorMethod::Constructor, call)
    else {
        panic!("no integer conversion")
    };
    assert_eq!(callee, r.heap.intrinsic(Intrinsic::BigIntToString).unwrap());
    assert_eq!(receiver, integer);
    assert!(args.as_ref().is_empty());
    let text = Value::String(
        r.heap
            .intern_str(&Local, &mut r.budget, "9007199254740993")
            .unwrap(),
    );
    let Value::Object(id) = returned(r.resume(resume, Ok(text))) else {
        panic!("no error")
    };
    assert_eq!(r.own(id, "message"), Some(text));
}

/// The prototype reply retains its target and message across rejected foreign retries.
#[test]
fn resumed_prototype_retains_target() {
    let mut r = Realm::new();
    let target = r.object(
        ObjectKind::Builtin(Builtin::Error(ErrorMethod::Constructor)),
        None,
    );
    let prototype = r.object(ObjectKind::Ordinary, None);
    let get = r.heap.intrinsic(Intrinsic::FunctionPrototype).unwrap();
    r.getter(target, "prototype", get);
    let call = Call {
        receiver: Value::Undefined,
        new_target: Some(target),
        args: &[Value::Number(3.0)],
    };
    let next = request(r.begin(ErrorMethod::TypeError, call), get, target);
    let mut peer = Realm::new();
    let fuel = peer.budget.used(jillclimb_policy::Resource::Fuel);
    let reply = Ok(Value::Object(prototype));
    assert!(matches!(
        ready(resume(
            &Local,
            &mut peer.budget,
            &mut peer.heap,
            next,
            reply
        )),
        Err(jillclimb_policy::Fault::InvalidState)
    ));
    assert!(matches!(
        ready(resume(&Local, &mut peer.budget, &mut r.heap, next, reply)),
        Err(jillclimb_policy::Fault::InvalidState)
    ));
    assert_eq!(peer.budget.used(jillclimb_policy::Resource::Fuel), fuel);
    let Value::Object(id) = returned(r.resume(next, Ok(Value::Object(prototype)))) else {
        panic!("no error");
    };
    let message = r.own(id, "message").unwrap();
    assert_eq!(r.text(message), &[u16::from(b'3')]);
    assert_eq!(r.heap.prototype(id).unwrap(), Some(prototype));
}
