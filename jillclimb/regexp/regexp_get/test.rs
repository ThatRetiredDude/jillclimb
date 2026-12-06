#![cfg(test)]
#![forbid(unsafe_code)]

use call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use heap::{Heap, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::{Builtin, ObjectMethod, RegExpMethod, WellKnownSymbol};
use policy::{Budget, Fault, Limit, Policy, Resource};
use property::{Descriptor, Kind};
use regexp_get::{Resume, begin, begin_flags, resume};
use value::{ObjectId, PropertyKey, Value};

struct Realm {
    heap: Heap<Local>,
    budget: Budget,
    id: ObjectId,
}

impl Realm {
    fn new() -> Self {
        let mut budget = Budget::new(&Policy::default());
        let mut heap = ready(bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 64, 128)).unwrap();
        let id = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        Self { heap, budget, id }
    }

    fn getter(&mut self, name: &str) -> ObjectId {
        let callee = self
            .heap
            .create_object(
                &Local,
                &mut self.budget,
                ObjectKind::Builtin(Builtin::Object(ObjectMethod::ValueOf)),
                None,
            )
            .unwrap();
        let key = PropertyKey::String(
            self.heap
                .intern_str(&Local, &mut self.budget, name)
                .unwrap(),
        );
        let desc = Descriptor {
            configurable: true,
            enumerable: false,
            kind: Kind::Accessor {
                get: Some(callee),
                set: None,
            },
        };
        assert!(
            self.heap
                .define(&Local, &mut self.budget, self.id, key, desc.into())
                .unwrap()
        );
        callee
    }

    fn start(&mut self, method: RegExpMethod) -> CallStep<Resume> {
        ready(begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            method,
            Value::Object(self.id),
        ))
        .unwrap()
    }

    fn delivered(&mut self, state: Resume, result: Result<Value, Value>) -> CallStep<Resume> {
        ready(resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            state,
            result,
        ))
        .unwrap()
    }

    fn string(&self, step: CallStep<Resume>) -> String {
        let CallStep::Complete(BuiltinStep::Return(Value::String(id))) = step else {
            panic!("{step:?}")
        };
        String::from_utf16(self.heap.string(id).unwrap()).unwrap()
    }
}

fn call(step: CallStep<Resume>, expected: ObjectId, object: ObjectId) -> Resume {
    let CallStep::Call {
        callee,
        receiver,
        args: Arguments::None,
        resume,
    } = step
    else {
        panic!("{step:?}")
    };
    assert_eq!(callee, expected);
    assert_eq!(receiver, Value::Object(object));
    resume
}

/// The flags getter observes a fresh property at every step, and truthy
/// objects must not trigger primitive conversion.
#[test]
fn ordered_boolean_getters() {
    let mut f = Realm::new();
    let names = [
        "hasIndices",
        "global",
        "ignoreCase",
        "multiline",
        "dotAll",
        "unicode",
        "unicodeSets",
        "sticky",
    ];
    let mut getters = names.map(|name| f.getter(name));
    let mut step = f.start(RegExpMethod::Flags);
    for i in 0..names.len() {
        let state = call(step, getters[i], f.id);
        if i + 1 < names.len() {
            getters[i + 1] = f.getter(names[i + 1]);
        }
        step = f.delivered(state, Ok(Value::Object(f.id)));
    }
    assert_eq!(f.string(step), "dgimsuvy");
}

/// A dynamic flags read returns its raw result, while the intrinsic flags
/// getter propagates a throw unchanged and skips all remaining properties.
#[test]
fn raw_flags_and_throws() {
    let mut f = Realm::new();
    let callee = f.getter("flags");
    let step = ready(begin_flags(&Local, &mut f.budget, &mut f.heap, f.id)).unwrap();
    let state = call(step, callee, f.id);
    let step = f.delivered(state, Ok(Value::Object(f.id)));
    assert!(matches!(step,CallStep::Complete(BuiltinStep::Return(Value::Object(id))) if id==f.id));
    let first = f.getter("hasIndices");
    f.getter("global");
    let step = f.start(RegExpMethod::Flags);
    let state = call(step, first, f.id);
    let step = f.delivered(state, Err(Value::Object(callee)));
    assert!(
        matches!(step,CallStep::Complete(BuiltinStep::Throw(Value::Object(id))) if id == callee)
    );
}

/// Getter results go through `ToPrimitive` with a string hint. Converting
/// source precedes the flags lookup, including an abrupt symbol result.
#[test]
fn string_conversion_order() {
    let mut f = Realm::new();
    let source = f.getter("source");
    let initial = f.getter("flags");
    let convert = f.getter("convert");
    let key = PropertyKey::Symbol(f.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    assert!(
        f.heap
            .define(
                &Local,
                &mut f.budget,
                f.id,
                key,
                Descriptor::data(Value::Object(convert)).into()
            )
            .unwrap()
    );
    let state = call(f.start(RegExpMethod::ToString), source, f.id);
    let step = f.delivered(state, Ok(Value::Object(f.id)));
    let CallStep::Call {
        callee,
        receiver,
        args: Arguments::One(Value::String(hint)),
        resume,
    } = step
    else {
        panic!("{step:?}")
    };
    assert_eq!(callee, convert);
    assert_eq!(receiver, Value::Object(f.id));
    assert_eq!(f.heap.string(hint).unwrap(), b"string".map(u16::from));
    let fresh = f.getter("flags");
    assert_ne!(fresh, initial);
    let state = call(f.delivered(resume, Ok(Value::Number(17.0))), fresh, f.id);
    let step = f.delivered(state, Ok(Value::Boolean(true)));
    assert_eq!(f.string(step), "/17/true");

    let state = call(f.start(RegExpMethod::ToString), source, f.id);
    let symbol = f.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap();
    let step = f.delivered(state, Ok(Value::Symbol(symbol)));
    assert!(matches!(
        step,
        CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
    ));
}

/// A guest throw cannot conceal exhausted fuel on the way back from a getter.
#[test]
fn resume_checks_budget() {
    let mut f = Realm::new();
    let first = f.getter("global");
    let state = call(f.start(RegExpMethod::Flags), first, f.id);
    let Limit::Finite(limit) = f.budget.policy().limit(Resource::Fuel) else {
        panic!("expected finite policy")
    };
    let remaining = limit - f.budget.used(Resource::Fuel);
    f.budget.charge(&Local, Resource::Fuel, remaining).unwrap();
    let result = ready(resume(
        &Local,
        &mut f.budget,
        &mut f.heap,
        state,
        Err(Value::Null),
    ));
    assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
}

/// A source getter installed as "flags" needs its own guest frame, because
/// its output can exceed the eight units reserved for an intrinsic flags read.
#[test]
fn aliased_source_getter() {
    let mut f = Realm::new();
    let key = PropertyKey::String(f.heap.intern_str(&Local, &mut f.budget, "flags").unwrap());
    let getter = f
        .heap
        .create_object(
            &Local,
            &mut f.budget,
            ObjectKind::Builtin(Builtin::RegExp(RegExpMethod::Source)),
            None,
        )
        .unwrap();
    let desc = Descriptor {
        configurable: true,
        enumerable: false,
        kind: Kind::Accessor {
            get: Some(getter),
            set: None,
        },
    };
    assert!(
        f.heap
            .define(&Local, &mut f.budget, f.id, key, desc.into())
            .unwrap()
    );
    let step = ready(begin_flags(&Local, &mut f.budget, &mut f.heap, f.id)).unwrap();
    let state = call(step, getter, f.id);
    assert!(matches!(
        f.delivered(state, Err(Value::Null)),
        CallStep::Complete(BuiltinStep::Throw(Value::Null))
    ));
}

/// Inert matching must not allocate a temporary canonical spelling.
/// Overrides needing a guest call can never use this path.
#[test]
fn inert_flags_allocate_nothing() {
    let mut f = Realm::new();
    let proto = f
        .heap
        .intrinsic(intrinsic::Intrinsic::RegExpPrototype)
        .unwrap();
    let source = f.heap.intern_str(&Local, &mut f.budget, "a").unwrap();
    let flags = f.heap.intern_str(&Local, &mut f.budget, "ygsi").unwrap();
    f.id = f
        .heap
        .create_object(
            &Local,
            &mut f.budget,
            ObjectKind::RegExp { source, flags },
            Some(proto),
        )
        .unwrap();
    let before = f.heap.slot_count().unwrap();
    let spelling = regexp_get::native_flags(&Local, &mut f.budget, &f.heap, f.id)
        .unwrap()
        .unwrap();
    assert_eq!(spelling.units(&f.heap).unwrap(), b"gisy".map(u16::from));
    assert_eq!(f.heap.slot_count().unwrap(), before);
    f.getter("global");
    assert!(matches!(
        regexp_get::native_flags(&Local, &mut f.budget, &f.heap, f.id),
        Err(Fault::Unsupported)
    ));

    let key = PropertyKey::String(f.heap.intern_str(&Local, &mut f.budget, "flags").unwrap());
    let symbol = Value::Symbol(f.heap.well_known(WellKnownSymbol::Match).unwrap());
    assert!(
        f.heap
            .define(
                &Local,
                &mut f.budget,
                f.id,
                key,
                Descriptor::data(symbol).into()
            )
            .unwrap()
    );
    assert!(
        regexp_get::native_flags(&Local, &mut f.budget, &f.heap, f.id)
            .unwrap()
            .is_none()
    );
}
