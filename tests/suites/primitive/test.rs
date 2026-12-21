#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, ObjectMethod, ReflectMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_primitive::{Hint, Read, Resume, begin, ordinary, resume};
use jillclimb_property::{Change, Partial};
use jillclimb_value::{ObjectId, PropertyKey, Value};

struct Fixture {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
    prototype: ObjectId,
    input: ObjectId,
    first: ObjectId,
    second: ObjectId,
    hook: PropertyKey,
    value_of: PropertyKey,
    to_string: PropertyKey,
}

impl Fixture {
    fn new() -> Self {
        let mut heap = Heap::new();
        let mut budget = Budget::new(&Policy::default());
        let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
        ready(heap.reserve(&Local, &mut budget, roots + 16, 64)).unwrap();
        heap.initialize_roots(&Local, &mut budget).unwrap();
        let symbol = heap
            .create_well_known(&Local, &mut budget, WellKnownSymbol::ToPrimitive)
            .unwrap();
        let hook = PropertyKey::Symbol(symbol);
        let value_of =
            PropertyKey::String(heap.intern_str(&Local, &mut budget, "valueOf").unwrap());
        let to_string =
            PropertyKey::String(heap.intern_str(&Local, &mut budget, "toString").unwrap());
        let prototype = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let input = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(prototype))
            .unwrap();
        let function = ObjectKind::Builtin(Builtin::Object(ObjectMethod::ValueOf));
        let first = heap
            .create_object(&Local, &mut budget, function, None)
            .unwrap();
        let second = heap
            .create_object(&Local, &mut budget, function, None)
            .unwrap();
        Self {
            heap,
            budget,
            prototype,
            input,
            first,
            second,
            hook,
            value_of,
            to_string,
        }
    }

    fn define(&mut self, key: PropertyKey, mut descriptor: Partial) {
        descriptor.configurable = Some(true);
        assert!(
            self.heap
                .define(&Local, &mut self.budget, self.prototype, key, descriptor)
                .unwrap()
        );
    }

    fn start(&mut self, hint: Hint) -> CallStep<Resume> {
        ready(begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            Value::Object(self.input),
            hint,
        ))
        .unwrap()
    }

    fn resume(&mut self, state: Resume, value: Result<Value, Value>) -> CallStep<Resume> {
        ready(resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            state,
            value,
        ))
        .unwrap()
    }

    fn called(&self, step: CallStep<Resume>, function: ObjectId) -> (Arguments, Resume) {
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        } = step
        else {
            panic!("expected callback, got {step:?}")
        };
        assert_eq!(callee, function);
        assert_eq!(receiver, Value::Object(self.input));
        (args, resume)
    }
}

fn getter(id: ObjectId) -> Partial {
    Partial {
        change: Change::Getter(Some(id)),
        ..Partial::default()
    }
}

fn done(step: CallStep<Resume>) -> BuiltinStep {
    let CallStep::Complete(result) = step else {
        panic!("expected completion, got {step:?}")
    };
    result
}

/// An inherited exotic getter and its returned method receive the original
/// object. Only the method receives the exact hint, including "default".
#[test]
fn exotic_hint() {
    let mut f = Fixture::new();
    f.define(f.hook, getter(f.first));
    for (hint, name) in [
        (Hint::Default, "default"),
        (Hint::Number, "number"),
        (Hint::String, "string"),
    ] {
        let step = f.start(hint);
        let (args, state) = f.called(step, f.first);
        assert!(args.as_ref().is_empty());
        let step = f.resume(state, Ok(Value::Object(f.second)));
        let (args, state) = f.called(step, f.second);
        let [Value::String(id)] = args.as_ref() else {
            panic!("missing hint")
        };
        assert!(
            f.heap
                .string(*id)
                .unwrap()
                .iter()
                .copied()
                .eq(name.encode_utf16())
        );
        assert_eq!(
            done(f.resume(state, Ok(Value::Null))),
            BuiltinStep::Return(Value::Null)
        );
    }
}

/// A non-callable hook and a hook that returns an object cause a type
/// error without falling back. Getter and hook throws preserve identity.
#[test]
fn exotic_errors() {
    let mut f = Fixture::new();
    f.define(f.value_of, Partial::value(Value::Object(f.second)));
    f.define(f.hook, Partial::value(Value::Boolean(false)));
    assert_eq!(
        done(f.start(Hint::Number)),
        BuiltinStep::Error(ErrorKind::Type)
    );
    for descriptor in [getter(f.first), Partial::value(Value::Object(f.first))] {
        f.define(f.hook, descriptor);
        let step = f.start(Hint::Default);
        let (_, state) = f.called(step, f.first);
        assert_eq!(
            done(f.resume(state, Err(Value::Object(f.input)))),
            BuiltinStep::Throw(Value::Object(f.input))
        );
    }
    let step = f.start(Hint::Default);
    let (_, state) = f.called(step, f.first);
    assert_eq!(
        done(f.resume(state, Ok(Value::Object(f.input)))),
        BuiltinStep::Error(ErrorKind::Type)
    );
}

/// Fallback property lookup must observe mutations by the first call.
/// String hints reverse ordinary lookup order and non-callables are skipped.
#[test]
fn ordinary_order() {
    let mut f = Fixture::new();
    f.define(f.hook, Partial::value(Value::Null));
    f.define(f.value_of, Partial::value(Value::Object(f.first)));
    f.define(f.to_string, Partial::value(Value::Null));
    let step = f.start(Hint::Default);
    let (args, state) = f.called(step, f.first);
    assert!(args.as_ref().is_empty());
    f.define(f.to_string, Partial::value(Value::Object(f.second)));
    let step = f.resume(state, Ok(Value::Object(f.input)));
    let (_, state) = f.called(step, f.second);
    assert_eq!(
        done(f.resume(state, Ok(Value::Object(f.input)))),
        BuiltinStep::Error(ErrorKind::Type)
    );

    f.define(f.hook, Partial::value(Value::Boolean(false)));
    let step = ready(ordinary(
        &Local,
        &mut f.budget,
        &mut f.heap,
        f.input,
        Hint::String,
    ))
    .unwrap();
    let (_, state) = f.called(step, f.second);
    f.define(f.value_of, Partial::value(Value::Boolean(true)));
    assert_eq!(
        done(f.resume(state, Ok(Value::Object(f.input)))),
        BuiltinStep::Error(ErrorKind::Type)
    );
}

/// A non-callable result from an inherited getter is skipped. The
/// following getter observes any changes and keeps the original receiver.
#[test]
fn ordinary_getters() {
    let mut f = Fixture::new();
    f.define(f.to_string, getter(f.first));
    let step = f.start(Hint::String);
    let (args, state) = f.called(step, f.first);
    assert!(args.as_ref().is_empty());
    f.define(f.value_of, getter(f.second));
    let step = f.resume(state, Ok(Value::Boolean(false)));
    let (_, state) = f.called(step, f.second);
    let step = f.resume(state, Ok(Value::Object(f.first)));
    let (args, state) = f.called(step, f.first);
    assert!(args.as_ref().is_empty());
    assert_eq!(
        done(f.resume(state, Ok(Value::Boolean(true)))),
        BuiltinStep::Return(Value::Boolean(true))
    );
}

/// Each conversion hook is read through the exotic ancestor in order.
/// Returned methods run with the initial receiver and throws stop lookup.
#[test]
fn inherited_proxy_reads() {
    let mut f = Fixture::new();
    let get = f
        .heap
        .create_object(
            &Local,
            &mut f.budget,
            ObjectKind::Builtin(Builtin::Reflect(ReflectMethod::Get)),
            None,
        )
        .unwrap();
    f.heap
        .install_intrinsic(Intrinsic::ReflectGet, get)
        .unwrap();
    let proxy = f
        .heap
        .create_object(
            &Local,
            &mut f.budget,
            ObjectKind::Proxy {
                kind: ProxyKind::Object,
                slots: Some(ProxySlots {
                    target: f.prototype,
                    handler: f.prototype,
                }),
            },
            None,
        )
        .unwrap();
    assert!(
        f.heap
            .set_prototype(&Local, &mut f.budget, f.input, Some(proxy))
            .unwrap()
    );
    let receiver = Value::Object(f.input);
    let read = |step, key| {
        let CallStep::Call {
            callee,
            args,
            resume,
            ..
        } = step
        else {
            panic!("expected intercepted Get")
        };
        let name = match key {
            PropertyKey::Symbol(id) => Value::Symbol(id),
            PropertyKey::String(id) => Value::String(id),
        };
        assert_eq!(callee, get);
        assert_eq!(args.as_ref(), [Value::Object(proxy), name, receiver]);
        resume
    };
    let state = read(f.start(Hint::String), f.hook);
    let state = read(f.resume(state, Ok(Value::Null)), f.to_string);
    let step = f.resume(state, Ok(Value::Object(f.first)));
    let (_, state) = f.called(step, f.first);
    let state = read(f.resume(state, Ok(receiver)), f.value_of);
    assert_eq!(
        done(f.resume(state, Err(receiver))),
        BuiltinStep::Throw(receiver)
    );
    let state = read(f.start(Hint::Number), f.hook);
    let step = f.resume(state, Ok(Value::Object(f.second)));
    let (args, state) = f.called(step, f.second);
    let Arguments::One(Value::String(name)) = args else {
        panic!("missing hint")
    };
    assert_eq!(f.heap.string(name).unwrap(), b"number".map(u16::from));
    assert_eq!(
        done(f.resume(state, Ok(receiver))),
        BuiltinStep::Error(ErrorKind::Type)
    );
}

/// A resumed conversion cannot turn exhausted fuel into a guest throw.
#[test]
fn fuel_on_resume() {
    let mut f = Fixture::new();
    f.define(f.value_of, getter(f.first));
    let step = f.start(Hint::Number);
    let (_, state) = f.called(step, f.first);
    let Limit::Finite(limit) = f.budget.policy().limit(Resource::Fuel) else {
        panic!("expected finite policy")
    };
    let remaining = limit - f.budget.used(Resource::Fuel);
    f.budget.charge(&Local, Resource::Fuel, remaining).unwrap();
    assert!(matches!(
        ready(resume(
            &Local,
            &mut f.budget,
            &mut f.heap,
            state,
            Err(Value::Null)
        )),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
}

/// Equal receiver and function slots cannot redirect a getter or conversion reply.
#[test]
fn conversion_owner() {
    let mut f = Fixture::new();
    let mut peer = Fixture::new();
    assert_eq!(f.input, peer.input);
    assert_eq!(f.second, peer.second);
    f.define(f.hook, getter(f.first));
    peer.define(peer.hook, getter(peer.first));
    let _ = peer.start(Hint::Default);
    let step = f.start(Hint::Default);
    let (_, get) = f.called(step, f.first);
    let step = f.resume(get, Ok(Value::Object(f.second)));
    let (_, invoke) = f.called(step, f.second);
    let before = peer.budget.used(Resource::Fuel);
    for state in [get, invoke] {
        assert!(matches!(
            Read::convert(&mut peer.heap, 3_u8, state),
            Err(Fault::InvalidState)
        ));
        let cast = Read::convert(&mut f.heap, 3_u8, state).unwrap();
        assert!(matches!(
            cast.enter(&mut peer.heap),
            Err(Fault::InvalidState)
        ));
        let (tag, restored) = cast.enter(&mut f.heap).unwrap();
        assert_eq!(tag, 3);
        restored.unwrap().check_heap(&f.heap).unwrap();
        for result in [
            Ok(Value::Object(peer.second)),
            Err(Value::Object(peer.input)),
        ] {
            let other = ready(resume(
                &Local,
                &mut peer.budget,
                &mut peer.heap,
                state,
                result,
            ));
            assert!(matches!(other, Err(Fault::InvalidState)), "{other:?}");
            let unpaid = ready(resume(&Local, &mut peer.budget, &mut f.heap, state, result));
            assert!(matches!(unpaid, Err(Fault::InvalidState)), "{unpaid:?}");
        }
    }
    assert_eq!(peer.budget.used(Resource::Fuel), before);
    assert_eq!(
        done(f.resume(invoke, Ok(Value::Null))),
        BuiltinStep::Return(Value::Null)
    );
}
