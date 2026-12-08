#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind, Source};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, StringMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_string_regexp::Resume;
use jillclimb_value::{BigIntId, ObjectId, PropertyKey, Value};

struct Realm {
    heap: Heap<Local>,
    budget: Budget,
}

impl Realm {
    fn new() -> Self {
        let mut budget = Budget::new(&Policy::default());
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 48, 64)).unwrap();
        Self { heap, budget }
    }

    fn key(&self, symbol: WellKnownSymbol) -> PropertyKey {
        PropertyKey::Symbol(self.heap.well_known(symbol).unwrap())
    }

    fn object(&mut self, parent: Option<ObjectId>) -> ObjectId {
        self.heap
            .create_object(&Local, &mut self.budget, ObjectKind::Ordinary, parent)
            .unwrap()
    }

    fn string(&mut self, text: &str) -> Value {
        Value::String(
            self.heap
                .intern_str(&Local, &mut self.budget, text)
                .unwrap(),
        )
    }

    fn put(&mut self, id: ObjectId, key: PropertyKey, kind: Kind) {
        let descriptor = Descriptor {
            kind,
            configurable: true,
            enumerable: true,
        };
        assert!(
            self.heap
                .define(&Local, &mut self.budget, id, key, descriptor.into())
                .unwrap()
        );
    }

    fn begin(&mut self, method: StringMethod, call: Call<'_>) -> Option<CallStep<Resume>> {
        ready(jillclimb_string_regexp::begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            method,
            call,
        ))
        .unwrap()
    }

    fn resume(
        &mut self,
        r: Resume,
        call: Call<'_>,
        result: Result<Value, Value>,
    ) -> Option<CallStep<Resume>> {
        ready(jillclimb_string_regexp::resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            r,
            call,
            result,
        ))
        .unwrap()
    }
}

fn call(receiver: Value, args: &[Value]) -> Call<'_> {
    Call {
        receiver,
        new_target: None,
        args,
    }
}

fn data(value: Value) -> Kind {
    Kind::Data {
        value,
        writable: true,
    }
}

fn invoke(
    step: Option<CallStep<Resume>>,
    target: ObjectId,
    this: ObjectId,
    arguments: &[Value],
) -> Resume {
    let Some(CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    }) = step
    else {
        panic!("{step:?}")
    };
    assert_eq!(callee, target);
    assert_eq!(receiver, Value::Object(this));
    assert_eq!(args.as_ref(), arguments);
    resume
}

fn complete(step: Option<CallStep<Resume>>) -> BuiltinStep {
    let Some(CallStep::Complete(value)) = step else {
        panic!("{step:?}")
    };
    value
}

/// All six optional hooks receive the unconverted subject and original
/// second argument, with the search object as this even for inherited hooks.
#[test]
fn hooks() {
    let mut r = Realm::new();
    let target = r.heap.intrinsic(Intrinsic::String).unwrap();
    let subject = Value::Object(r.object(None));
    let second = Value::Symbol(r.heap.well_known(WellKnownSymbol::Match).unwrap());
    for (method, symbol, count) in [
        (StringMethod::Match, WellKnownSymbol::Match, 1),
        (StringMethod::Search, WellKnownSymbol::Search, 1),
        (StringMethod::MatchAll, WellKnownSymbol::MatchAll, 1),
        (StringMethod::Replace, WellKnownSymbol::Replace, 2),
        (StringMethod::ReplaceAll, WellKnownSymbol::Replace, 2),
        (StringMethod::Split, WellKnownSymbol::Split, 2),
    ] {
        let proto = r.object(None);
        let object = r.object(Some(proto));
        r.put(proto, r.key(symbol), data(Value::Object(target)));
        let args = [Value::Object(object), second];
        assert_eq!(
            complete(r.begin(method, call(Value::Null, &args))),
            BuiltinStep::Error(ErrorKind::Type)
        );
        let call = call(subject, &args);
        let state = invoke(
            r.begin(method, call),
            target,
            object,
            &[subject, second][..count],
        );
        assert_eq!(state.method(), method);
        assert_eq!(
            complete(r.resume(state, call, Ok(subject))),
            BuiltinStep::Return(subject)
        );
        assert_eq!(
            complete(r.resume(state, call, Err(second))),
            BuiltinStep::Throw(second)
        );
    }
}

/// Global checks finish before the hook is read. Mutations made by a
/// conversion callback affect the subsequent lookup.
#[test]
fn global_check() {
    let mut r = Realm::new();
    let target = r.heap.intrinsic(Intrinsic::String).unwrap();
    let getter = Kind::Accessor {
        get: Some(target),
        set: None,
    };
    let object = r.object(None);
    let flags = r.object(None);
    let flags_key = r.heap.intern_str(&Local, &mut r.budget, "flags").unwrap();
    r.put(object, r.key(WellKnownSymbol::Match), getter);
    r.put(object, PropertyKey::String(flags_key), getter);
    r.put(
        flags,
        r.key(WellKnownSymbol::ToPrimitive),
        data(Value::Object(target)),
    );
    let args = [Value::Object(object)];
    let call = call(Value::Number(7.0), &args);
    let state = invoke(r.begin(StringMethod::ReplaceAll, call), target, object, &[]);
    let state = invoke(
        r.resume(state, call, Ok(Value::Boolean(true))),
        target,
        object,
        &[],
    );
    for invalid in [Value::Null, Value::Undefined, Value::Boolean(true)] {
        assert_eq!(
            complete(r.resume(state, call, Ok(invalid))),
            BuiltinStep::Error(ErrorKind::Type)
        );
    }
    let hint = r.string("string");
    let state = invoke(
        r.resume(state, call, Ok(Value::Object(flags))),
        target,
        flags,
        &[hint],
    );
    r.put(object, r.key(WellKnownSymbol::Replace), getter);
    let g = r.string("vgg!");
    let state = invoke(r.resume(state, call, Ok(g)), target, object, &[]);
    assert!(r.resume(state, call, Ok(Value::Null)).is_none());
    assert_eq!(
        complete(r.resume(state, call, Ok(Value::Boolean(false)))),
        BuiltinStep::Error(ErrorKind::Type)
    );
    invoke(
        r.resume(state, call, Ok(Value::Object(target))),
        target,
        object,
        &[call.receiver, Value::Undefined],
    );
}

/// Missing patterns use the intrinsic constructor. The resulting object's
/// method is mandatory and receives an already converted subject.
#[test]
fn creation() {
    let mut r = Realm::new();
    let ctor = r.heap.intrinsic(Intrinsic::RegExp).unwrap();
    let target = r.heap.intrinsic(Intrinsic::String).unwrap();
    let object = r.object(None);
    let call = call(Value::Boolean(true), &[]);
    let Some(CallStep::Forward {
        callee,
        new_target,
        args: Source::Values(Arguments::Two([Value::Undefined, flags])),
        resume,
        ..
    }) = r.begin(StringMethod::MatchAll, call)
    else {
        panic!()
    };
    assert_eq!(flags, r.string("g"));
    assert_eq!(callee, ctor);
    assert_eq!(new_target, Some(ctor));
    assert_eq!(
        complete(r.resume(resume, call, Ok(Value::Object(object)))),
        BuiltinStep::Error(ErrorKind::Type)
    );
    r.put(
        object,
        r.key(WellKnownSymbol::MatchAll),
        data(Value::Object(target)),
    );
    let subject = r.string("true");
    invoke(
        r.resume(resume, call, Ok(Value::Object(object))),
        target,
        object,
        &[subject],
    );
}

/// Both fallback conversions use the string hint in order. An object that
/// converts to undefined supplies the literal source "undefined".
#[test]
fn object_pattern() {
    let mut r = Realm::new();
    let target = r.heap.intrinsic(Intrinsic::String).unwrap();
    let subject = r.object(None);
    let pattern = r.object(None);
    for id in [subject, pattern] {
        r.put(
            id,
            r.key(WellKnownSymbol::ToPrimitive),
            data(Value::Object(target)),
        );
    }
    let hint = r.string("string");
    let args = [Value::Object(pattern)];
    let call = call(Value::Object(subject), &args);
    let state = invoke(
        r.begin(StringMethod::Search, call),
        target,
        subject,
        &[hint],
    );
    let state = invoke(
        r.resume(state, call, Ok(Value::Number(0.0))),
        target,
        pattern,
        &[hint],
    );
    let Some(CallStep::Forward {
        args: Source::Values(args),
        ..
    }) = r.resume(state, call, Ok(Value::Undefined))
    else {
        panic!()
    };
    assert_eq!(args.as_ref(), &[r.string("undefined"), Value::Undefined]);
}

/// A false Symbol.match disables brand recognition. A missing value falls
/// back to the internal slot. Fuel exhaustion remains terminal after a getter.
#[test]
fn rejection() {
    let mut r = Realm::new();
    let target = r.heap.intrinsic(Intrinsic::String).unwrap();
    let empty = r.heap.intern_str(&Local, &mut r.budget, "").unwrap();
    let object = r
        .heap
        .create_object(
            &Local,
            &mut r.budget,
            ObjectKind::RegExp {
                source: empty,
                flags: empty,
                legacy: true,
            },
            None,
        )
        .unwrap();
    r.put(
        object,
        r.key(WellKnownSymbol::Match),
        Kind::Accessor {
            get: Some(target),
            set: None,
        },
    );
    let args = [Value::Object(object)];
    let call = call(Value::String(empty), &args);
    for method in [
        StringMethod::Includes,
        StringMethod::StartsWith,
        StringMethod::EndsWith,
    ] {
        let state = invoke(r.begin(method, call), target, object, &[]);
        assert!(r.resume(state, call, Ok(Value::Boolean(false))).is_none());
        assert_eq!(
            complete(r.resume(state, call, Ok(Value::Undefined))),
            BuiltinStep::Error(ErrorKind::Type)
        );
        let mut policy = Policy::permissive();
        policy.set(Resource::Fuel, Limit::Finite(0));
        let mut denied = Budget::new(&policy);
        assert!(matches!(
            ready(jillclimb_string_regexp::resume(
                &Local,
                &mut denied,
                &mut r.heap,
                state,
                call,
                Err(Value::Null)
            )),
            Err(Fault::Exhausted(Resource::Fuel))
        ));
    }
}

/// `matchAll` consults Symbol.match before Symbol.matchAll. A getter throw
/// must prevent both hook lookup and argument conversion.
#[test]
fn match_all_check_precedes_hook() {
    let mut r = Realm::new();
    let object = r.object(None);
    let first = r.heap.intrinsic(Intrinsic::String).unwrap();
    let second = r.heap.intrinsic(Intrinsic::Number).unwrap();
    for (symbol, target) in [
        (WellKnownSymbol::Match, first),
        (WellKnownSymbol::MatchAll, second),
    ] {
        r.put(
            object,
            r.key(symbol),
            Kind::Accessor {
                get: Some(target),
                set: None,
            },
        );
    }
    let args = [Value::Object(object)];
    let call = call(r.string(""), &args);
    let state = invoke(r.begin(StringMethod::MatchAll, call), first, object, &[]);
    assert_eq!(
        complete(r.resume(state, call, Err(Value::Number(1.0)))),
        BuiltinStep::Throw(Value::Number(1.0))
    );
}

/// Search skips Symbol.match and match reads it once. The fallback
/// converts the pattern to a string without reading its source property.
#[test]
fn fallback_reads_only_requested_symbol() {
    let mut r = Realm::new();
    let pattern = r.object(None);
    let target = r.heap.intrinsic(Intrinsic::String).unwrap();
    let matcher = r.heap.intrinsic(Intrinsic::Number).unwrap();
    let to_string = PropertyKey::String(
        r.heap
            .intern_str(&Local, &mut r.budget, "toString")
            .unwrap(),
    );
    let source = PropertyKey::String(r.heap.intern_str(&Local, &mut r.budget, "source").unwrap());
    r.put(pattern, to_string, data(Value::Object(target)));
    let unused = r.string("z");
    r.put(pattern, source, data(unused));
    let args = [Value::Object(pattern)];
    let call = call(r.string("aba"), &args);
    let a = r.string("a");
    let getter = Kind::Accessor {
        get: Some(matcher),
        set: None,
    };
    for (method, kind) in [
        (StringMethod::Search, getter),
        (StringMethod::Match, getter),
        (StringMethod::Search, data(Value::Boolean(true))),
    ] {
        r.put(pattern, r.key(WellKnownSymbol::Match), kind);
        let mut step = r.begin(method, call);
        if method == StringMethod::Match {
            let state = invoke(step, matcher, pattern, &[]);
            step = r.resume(state, call, Ok(Value::Undefined));
        }
        let state = invoke(step, target, pattern, &[]);
        let Some(CallStep::Forward {
            args: Source::Values(values),
            ..
        }) = r.resume(state, call, Ok(a))
        else {
            panic!()
        };
        assert_eq!(values.as_ref(), &[a, Value::Undefined]);
    }
}

/// `BigInt` subjects and patterns use the original formatter in order.
/// Failing a pattern conversion leaves inline subject text unallocated.
#[test]
fn integer_constructor_arguments() {
    let mut r = Realm::new();
    let subject = Value::BigInt(BigIntId::new(1));
    let pattern = Value::BigInt(BigIntId::new(2));
    let formatter = r.heap.intrinsic(Intrinsic::BigIntToString).unwrap();
    let args = [pattern];
    let c = call(subject, &args);
    let mut step = r.begin(StringMethod::Search, c);
    for (input, text) in [(subject, "121"), (pattern, "21")] {
        let Some(CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        }) = step
        else {
            panic!("{step:?}")
        };
        assert_eq!(callee, formatter);
        assert_eq!(receiver, input);
        assert!(args.as_ref().is_empty());
        let text = r.string(text);
        step = r.resume(resume, c, Ok(text));
    }
    let Some(CallStep::Forward {
        args: Source::Values(values),
        ..
    }) = step
    else {
        panic!("{step:?}")
    };
    assert_eq!(values.as_ref(), &[r.string("21"), Value::Undefined]);
    let c = call(Value::Number(1_234_567.0), &args);
    let before = r.heap.slot_count().unwrap();
    let Some(CallStep::Call { resume, .. }) = r.begin(StringMethod::MatchAll, c) else {
        panic!()
    };
    assert_eq!(
        complete(r.resume(resume, c, Err(Value::Null))),
        BuiltinStep::Throw(Value::Null)
    );
    assert_eq!(r.heap.slot_count().unwrap(), before);
}
