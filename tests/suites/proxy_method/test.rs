//! Invariants on the observable target after guest traps.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_call::BuiltinStep::{Return, Throw};
use jillclimb_call::{BuiltinStep, CallStep};
use jillclimb_heap::{ObjectKind, OwnedHeap, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind, Partial};
use jillclimb_proxy_method::{Request, Resume, begin, resume};
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TRUE: Value = Value::Boolean(true);
const FALSE: Value = Value::Boolean(false);

struct Fixture {
    budget: OwnedBudget,
    heap: OwnedHeap<Local>,
    slots: ProxySlots,
    callee: ObjectId,
    key: PropertyKey,
}

impl Fixture {
    fn new() -> Self {
        let mut budget = Budget::new(&Policy::default());
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 16, 22)).unwrap();
        let target = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let handler = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let callee = heap.intrinsic(Intrinsic::Object).unwrap();
        for name in [
            "get",
            "set",
            "has",
            "deleteProperty",
            "getPrototypeOf",
            "setPrototypeOf",
            "isExtensible",
            "preventExtensions",
        ] {
            let key = PropertyKey::String(heap.intern_str(&Local, &mut budget, name).unwrap());
            assert!(
                heap.define(
                    &Local,
                    &mut budget,
                    handler,
                    key,
                    Descriptor::data(Value::Object(callee)).into()
                )
                .unwrap()
            );
        }
        let key = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Iterator).unwrap());
        Self {
            budget,
            heap,
            slots: ProxySlots { target, handler },
            callee,
            key,
        }
    }

    fn start(&mut self, request: Request) -> Resume {
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        } = ready(begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            Some(self.slots),
            request,
        ))
        .unwrap()
        else {
            panic!("missing trap")
        };
        assert_eq!(receiver, Value::Object(self.slots.handler));
        assert_eq!(callee, self.callee);
        assert_eq!(
            args.as_ref().first(),
            Some(&Value::Object(self.slots.target))
        );
        if let Request::Set {
            value, receiver, ..
        } = request
        {
            assert_eq!(&args.as_ref()[2..], &[value, receiver]);
        }
        resume
    }

    fn define(&mut self, descriptor: Partial) {
        assert!(
            self.heap
                .define(
                    &Local,
                    &mut self.budget,
                    self.slots.target,
                    self.key,
                    descriptor
                )
                .unwrap()
        );
    }

    fn step(&mut self, next: Resume, result: Result<Value, Value>) -> CallStep<Resume> {
        ready(resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            next,
            result,
        ))
        .unwrap()
    }

    fn reject(&mut self, next: Resume, answer: Value) {
        let Throw(Value::Object(error)) = self.finish(next, answer) else {
            panic!("expected an intrinsic TypeError")
        };
        assert_eq!(
            self.heap.prototype(error).unwrap(),
            Some(self.heap.intrinsic(Intrinsic::TypeErrorPrototype).unwrap())
        );
    }

    fn finish(&mut self, next: Resume, value: Value) -> BuiltinStep {
        let CallStep::Complete(result) = self.step(next, Ok(value)) else {
            panic!("expected completion")
        };
        result
    }
}

/// Frozen data uses `SameValue`, including signed zero and all NaNs.
/// The check observes a descriptor installed after the trap began.
#[test]
fn frozen_data() {
    for value in [Value::Number(-0.0), Value::Number(f64::NAN)] {
        let mut t = Fixture::new();
        let get = t.start(Request::Get {
            key: t.key,
            receiver: Value::Null,
        });
        t.define(Partial::value(value));
        let Return(returned) = t.finish(get, value) else {
            panic!("valid answer rejected")
        };
        assert!(returned.same_value(value));
        t.reject(get, Value::Number(0.0));
        let wrong = t.start(Request::Set {
            key: t.key,
            value: Value::Null,
            receiver: Value::Null,
        });
        assert_eq!(t.finish(wrong, Value::Null), Return(FALSE));
        t.reject(wrong, TRUE);
        let has = t.start(Request::Has(t.key));
        let delete = t.start(Request::Delete(t.key));
        t.reject(has, FALSE);
        t.reject(delete, TRUE);
        assert_eq!(t.finish(has, Value::Object(t.callee)), Return(TRUE));
        assert_eq!(t.finish(delete, FALSE), Return(FALSE));
    }
}

/// A nonconfigurable getterless property can return only undefined.
/// A setterless property can never report a successful write.
#[test]
fn missing_accessors() {
    let mut t = Fixture::new();
    t.define(
        Descriptor {
            kind: Kind::Accessor {
                get: None,
                set: None,
            },
            configurable: false,
            enumerable: true,
        }
        .into(),
    );
    let get = t.start(Request::Get {
        key: t.key,
        receiver: Value::Undefined,
    });
    assert_eq!(t.finish(get, Value::Undefined), Return(Value::Undefined));
    t.reject(get, Value::Null);
    let set = t.start(Request::Set {
        key: t.key,
        value: Value::Undefined,
        receiver: Value::Undefined,
    });
    t.reject(set, TRUE);
}

/// An extensible target admits different reported prototypes and hidden
/// configurable properties. Closing it changes subsequent trap checks.
#[test]
fn extension_and_prototype() {
    let mut t = Fixture::new();
    t.define(Descriptor::data(Value::Undefined).into());
    let close = t.start(Request::PreventExtensions);
    let open = t.start(Request::IsExtensible);
    let get = t.start(Request::GetPrototypeOf);
    let set = t.start(Request::SetPrototypeOf(Some(t.callee)));
    let delete = t.start(Request::Delete(t.key));
    let has = t.start(Request::Has(t.key));
    let proto = Value::Object(t.callee);
    t.reject(close, TRUE);
    t.reject(open, FALSE);
    t.reject(get, Value::Undefined);
    assert_eq!(t.finish(get, proto), Return(proto));
    assert_eq!(t.finish(set, TRUE), Return(TRUE));
    assert_eq!(t.finish(delete, TRUE), Return(TRUE));
    assert_eq!(t.finish(has, FALSE), Return(FALSE));
    t.heap
        .prevent_extensions(&Local, &mut t.budget, t.slots.target)
        .unwrap();
    assert_eq!(t.finish(close, TRUE), Return(TRUE));
    assert_eq!(t.finish(open, FALSE), Return(FALSE));
    t.reject(open, TRUE);
    t.reject(get, proto);
    assert_eq!(t.finish(get, Value::Null), Return(Value::Null));
    t.reject(set, TRUE);
    assert_eq!(t.finish(set, FALSE), Return(FALSE));
    t.reject(delete, TRUE);
    t.reject(has, FALSE);
}

/// With a nested target, extensibility precedes the prototype check.
/// A thrown value propagates without consulting any later trap.
#[test]
fn nested_effects() {
    let mut t = Fixture::new();
    let kind = ObjectKind::Proxy {
        kind: ProxyKind::Object,
        slots: Some(t.slots),
    };
    t.slots.target = t
        .heap
        .create_object(&Local, &mut t.budget, kind, None)
        .unwrap();
    let get = t.start(Request::GetPrototypeOf);
    let CallStep::Call {
        callee,
        resume: ext,
        ..
    } = t.step(get, Ok(Value::Null))
    else {
        panic!("missing extensibility check")
    };
    assert_eq!(
        callee,
        t.heap.intrinsic(Intrinsic::ReflectIsExtensible).unwrap()
    );
    let thrown = Value::Object(t.callee);
    assert!(matches!(t.step(ext,Err(thrown)),CallStep::Complete(Throw(v)) if v==thrown));
    let CallStep::Call {
        callee,
        resume: proto,
        ..
    } = t.step(ext, Ok(FALSE))
    else {
        panic!("missing prototype check")
    };
    assert_eq!(
        callee,
        t.heap.intrinsic(Intrinsic::ReflectGetPrototypeOf).unwrap()
    );
    assert_eq!(t.finish(proto, Value::Null), Return(Value::Null));
}

/// Equal target IDs cannot substitute another heap's missing property for
/// a non-configurable property while the has trap runs.
#[test]
fn trap_keeps_its_target_heap() {
    let mut owner = Fixture::new();
    let mut peer = Fixture::new();
    assert_eq!(owner.slots.target, peer.slots.target);
    let next = owner.start(Request::Has(owner.key));
    let local = peer.start(Request::Has(peer.key));
    owner.define(Partial::value(TRUE));
    let spent = peer.budget.used(Resource::Fuel);
    assert!(matches!(
        ready(resume(
            &Local,
            &mut peer.budget,
            &mut owner.heap,
            next,
            Ok(FALSE)
        )),
        Err(Fault::InvalidState)
    ));
    for answer in [Ok(FALSE), Err(FALSE)] {
        let step = ready(resume(
            &Local,
            &mut peer.budget,
            &mut peer.heap,
            next,
            answer,
        ));
        assert!(matches!(step, Err(Fault::InvalidState)), "{step:?}");
    }
    assert_eq!(peer.budget.used(Resource::Fuel), spent);
    owner.reject(next, FALSE);
    assert!(matches!(
        peer.finish(local, FALSE),
        Return(Value::Boolean(false))
    ));
}
