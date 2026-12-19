#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_gc::{Gc, GcSlot};
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, ObjectMethod, RegExpMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_regexp_get::{Resume, begin, begin_flags, resume};
use jillclimb_value::{ObjectId, PropertyKey, Value};

struct Realm {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
    id: ObjectId,
}

impl Realm {
    fn new() -> Self {
        Self::with_policy(&Policy::default())
    }

    fn with_policy(policy: &Policy) -> Self {
        let mut budget = Budget::new(policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 64, 128)).unwrap();
        let id = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        Self { heap, budget, id }
    }

    fn getter(&mut self, name: &str) -> ObjectId {
        self.install_getter(name, Builtin::Object(ObjectMethod::ValueOf))
    }

    fn install_getter(&mut self, name: &str, getter: Builtin) -> ObjectId {
        let callee = self
            .heap
            .create_object(&Local, &mut self.budget, ObjectKind::Builtin(getter), None)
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
    let step = ready(begin_flags(&Local, &mut f.budget, &mut f.heap, f.id))
        .unwrap()
        .map_resume(Resume::from);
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
    let getter = f.install_getter("flags", Builtin::RegExp(RegExpMethod::Source));
    assert!(matches!(
        jillclimb_regexp_get::native_flags(&Local, &mut f.budget, &mut f.heap, f.id),
        Err(Fault::Unsupported)
    ));
    let step = ready(begin_flags(&Local, &mut f.budget, &mut f.heap, f.id))
        .unwrap()
        .map_resume(Resume::from);
    let state = call(step, getter, f.id);
    assert!(matches!(
        f.delivered(state, Err(Value::Null)),
        CallStep::Complete(BuiltinStep::Throw(Value::Null))
    ));
}

/// Both the native and resumable paths must apply a borrowed flag getter
/// to the same receiver. Only the intrinsic prototype has a brand exception.
#[test]
fn aliased_flag_getters_check_the_receiver() {
    let mut f = Realm::new();
    let proto = f
        .heap
        .intrinsic(jillclimb_intrinsic::Intrinsic::RegExpPrototype)
        .unwrap();
    f.install_getter("global", Builtin::RegExp(RegExpMethod::Global));
    for getter in [RegExpMethod::Flags, RegExpMethod::Global] {
        f.install_getter("flags", Builtin::RegExp(getter));
        assert!(
            jillclimb_regexp_get::native_flags(&Local, &mut f.budget, &mut f.heap, f.id)
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            ready(begin_flags(&Local, &mut f.budget, &mut f.heap, f.id)).unwrap(),
            CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
        ));
    }
    f.id = proto;
    f.install_getter("flags", Builtin::RegExp(RegExpMethod::Global));
    let raw = ready(begin_flags(&Local, &mut f.budget, &mut f.heap, f.id)).unwrap();
    assert!(matches!(
        raw,
        CallStep::Complete(BuiltinStep::Return(Value::Undefined))
    ));
    let flags = jillclimb_regexp_get::native_flags(&Local, &mut f.budget, &mut f.heap, f.id)
        .unwrap()
        .unwrap();
    assert_eq!(flags.units().unwrap(), b"undefined".map(u16::from));
}

/// Replacing a flags override cannot change a previously captured spelling.
/// Interning that spelling must reuse its string even with lone surrogates.
#[test]
fn captured_override_survives_redefinition() {
    let mut f = Realm::new();
    let key = PropertyKey::String(f.heap.intern_str(&Local, &mut f.budget, "flags").unwrap());
    let units = [0xd800, u16::from(b'i'), 0xdc00];
    let original = f.heap.intern(&Local, &mut f.budget, &units).unwrap();
    let desc = Descriptor::data(Value::String(original));
    assert!(
        f.heap
            .define(&Local, &mut f.budget, f.id, key, desc.into())
            .unwrap()
    );
    let spelling = jillclimb_regexp_get::native_flags(&Local, &mut f.budget, &mut f.heap, f.id)
        .unwrap()
        .unwrap();
    let slots = spelling.heap().slot_count().unwrap();
    let bytes = f.budget.used(Resource::MemoryBytes);
    assert_eq!(spelling.units().unwrap(), units);
    let (batch, captured) = ready(spelling.intern(&Local, &mut f.budget)).unwrap();
    assert_eq!(captured, original);
    drop(batch);
    assert_eq!(f.heap.slot_count().unwrap(), slots);
    assert_eq!(f.budget.used(Resource::MemoryBytes), bytes);
    f.getter("flags");
    assert!(matches!(
        jillclimb_regexp_get::native_flags(&Local, &mut f.budget, &mut f.heap, f.id),
        Err(Fault::Unsupported)
    ));
    assert_eq!(f.heap.string(captured).unwrap(), units);
}

/// Inert matching must not allocate a temporary canonical spelling.
/// Overrides needing a guest call can never use this path.
#[test]
fn inert_flags_allocate_nothing() {
    let mut f = Realm::new();
    let proto = f
        .heap
        .intrinsic(jillclimb_intrinsic::Intrinsic::RegExpPrototype)
        .unwrap();
    let source = f.heap.intern_str(&Local, &mut f.budget, "a").unwrap();
    let flags = f.heap.intern_str(&Local, &mut f.budget, "ygsi").unwrap();
    f.id = f
        .heap
        .batch()
        .commit_matcher(&Local, &mut f.budget, Some(proto), source, flags, true)
        .unwrap();
    let before = f.heap.slot_count().unwrap();
    let spelling = jillclimb_regexp_get::native_flags(&Local, &mut f.budget, &mut f.heap, f.id)
        .unwrap()
        .unwrap();
    assert_eq!(spelling.units().unwrap(), b"gisy".map(u16::from));
    assert_eq!(f.heap.slot_count().unwrap(), before);
    f.getter("global");
    assert!(matches!(
        jillclimb_regexp_get::native_flags(&Local, &mut f.budget, &mut f.heap, f.id),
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
        jillclimb_regexp_get::native_flags(&Local, &mut f.budget, &mut f.heap, f.id)
            .unwrap()
            .is_none()
    );
}

/// Private escaped source and ordered flags consume no slots, including
/// when publication fails on the last unit of fuel.
#[test]
fn one_string_publication() {
    let build = |policy: &Policy| {
        let mut f = Realm::with_policy(policy);
        let source = f.heap.intern_str(&Local, &mut f.budget, "a/b\n").unwrap();
        let flags = f.heap.intern_str(&Local, &mut f.budget, "isg").unwrap();
        let proto = f
            .heap
            .intrinsic(jillclimb_intrinsic::Intrinsic::RegExpPrototype)
            .unwrap();
        f.id = f
            .heap
            .batch()
            .commit_matcher(&Local, &mut f.budget, Some(proto), source, flags, true)
            .unwrap();
        f
    };
    let mut f = build(&Policy::default());
    let before = f.budget.used(Resource::Fuel);
    let step = f.start(RegExpMethod::ToString);
    let cost = f.budget.used(Resource::Fuel) - before;
    let expected = r"/a\/b\n/gis";
    assert_eq!(f.string(step), expected);
    for mut policy in [Policy::default(), Policy::permissive()] {
        for allowance in [0, 1, cost / 2, cost - 1, cost] {
            policy.set(Resource::Fuel, Limit::Finite(before + allowance));
            let mut f = build(&policy);
            let slots = f.heap.slot_count().unwrap();
            let step = ready(begin(
                &Local,
                &mut f.budget,
                &mut f.heap,
                RegExpMethod::ToString,
                Value::Object(f.id),
            ));
            if allowance == cost {
                assert_eq!(f.string(step.unwrap()), expected);
                assert_eq!(f.heap.slot_count().unwrap(), slots + 1);
            } else {
                assert!(matches!(step, Err(Fault::Exhausted(Resource::Fuel))));
                assert_eq!(f.heap.slot_count().unwrap(), slots);
            }
        }
    }
}

/// Only the defining realm can evaluate a prototype's intrinsic
/// getters inline. Direct native callers must defer foreign reads.
#[test]
fn foreign_getters_use_their_own_realm() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut f = Realm::with_policy(&policy);
        let owner = f.heap.realm();
        f.id = f
            .heap
            .intrinsic(jillclimb_intrinsic::Intrinsic::RegExpPrototype)
            .unwrap();
        let (slots, units) = jillclimb_bootstrap::additional_capacity().unwrap();
        ready(f.heap.reserve(&Local, &mut f.budget, slots, units)).unwrap();
        let batch = jillclimb_bootstrap::populate(
            &Local,
            &mut f.budget,
            f.heap.batch(),
            std::num::NonZeroU32::MIN,
        )
        .unwrap();
        batch.commit();
        assert_ne!(f.heap.realm(), owner);
        for (op, getter) in [
            (RegExpMethod::Flags, RegExpMethod::HasIndices),
            (RegExpMethod::ToString, RegExpMethod::Source),
        ] {
            let CallStep::Call {
                callee, receiver, ..
            } = f.start(op)
            else {
                panic!("expected a foreign getter");
            };
            assert_eq!(receiver, Value::Object(f.id));
            assert_eq!(f.heap.realm_of(callee).unwrap(), owner);
            assert_eq!(
                f.heap.kind(callee).unwrap(),
                ObjectKind::Builtin(Builtin::RegExp(getter))
            );
        }
        assert!(matches!(
            jillclimb_regexp_get::native_flags(&Local, &mut f.budget, &mut f.heap, f.id),
            Err(Fault::Unsupported)
        ));
        f.heap.enter_realm(owner).unwrap();
        let step = f.start(RegExpMethod::ToString);
        assert_eq!(f.string(step), "/(?:)/");
    }
}

/// Equal string indices cannot redirect a stored override or charge the peer.
#[test]
fn flags_keep_the_issuing_heap_and_payer() {
    let mut f = Realm::new();
    let mut peer = Realm::new();
    let mut original = None;
    for (r, name) in [(&mut f, "ig"), (&mut peer, "mi")] {
        let key = PropertyKey::String(r.heap.intern_str(&Local, &mut r.budget, "flags").unwrap());
        let id = r.heap.intern_str(&Local, &mut r.budget, name).unwrap();
        assert_eq!(*original.get_or_insert(id), id);
        let desc = Descriptor::data(Value::String(id));
        assert!(
            r.heap
                .define(&Local, &mut r.budget, r.id, key, desc.into())
                .unwrap()
        );
    }
    let fuel = peer.budget.used(Resource::Fuel);
    assert!(matches!(
        jillclimb_regexp_get::native_flags(&Local, &mut peer.budget, &mut f.heap, f.id),
        Err(Fault::InvalidState)
    ));
    let flags = jillclimb_regexp_get::native_flags(&Local, &mut f.budget, &mut f.heap, f.id)
        .unwrap()
        .unwrap();
    assert_eq!(flags.units().unwrap(), b"ig".map(u16::from));
    assert!(matches!(
        ready(flags.intern(&Local, &mut peer.budget)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(peer.budget.used(Resource::Fuel), fuel);
    let flags = jillclimb_regexp_get::native_flags(&Local, &mut f.budget, &mut f.heap, f.id)
        .unwrap()
        .unwrap();
    let (batch, id) = ready(flags.intern(&Local, &mut f.budget)).unwrap();
    assert_eq!(Some(id), original);
    assert_eq!(batch.string(id).unwrap(), b"ig".map(u16::from));
}

/// Collection may move another spelling into the old flags slot. Reacquire
/// native flags from the traced receiver after releasing the original read.
#[test]
fn flags_after_collection_use_the_remapped_property() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(&Local, &mut budget, 16, 32)).unwrap();
    let receiver = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let key = PropertyKey::String(heap.intern_str(&Local, &mut budget, "flags").unwrap());
    heap.intern_str(&Local, &mut budget, "unused").unwrap();
    let original = heap.intern_str(&Local, &mut budget, "gi").unwrap();
    let other = heap.intern_str(&Local, &mut budget, "is").unwrap();
    let desc = Descriptor::data(Value::String(original));
    assert!(
        heap.define(&Local, &mut budget, receiver, key, desc.into())
            .unwrap()
    );
    let flags = jillclimb_regexp_get::native_flags(&Local, &mut budget, &mut heap, receiver)
        .unwrap()
        .unwrap();
    assert_eq!(flags.units().unwrap(), b"gi".map(u16::from));

    let count = heap.slot_count().unwrap() as usize;
    let mut slots = vec![GcSlot::default(); count];
    let mut gc = Gc::new(&mut slots, [count, 0, 0, 0, 0, 0, 0, 0], &|| false).unwrap();
    gc.object(receiver).unwrap();
    gc.string(other).unwrap();
    let trace = heap.gc_roots(&mut gc).unwrap();
    while let Some((_, id)) = gc.pop().unwrap() {
        trace.visit(id, &mut gc).unwrap();
    }
    gc.plan().unwrap();
    trace.compact(&mut gc, &mut budget).unwrap();

    assert_eq!(gc.string(other).unwrap(), original);
    let receiver = gc.object(receiver).unwrap();
    let flags = jillclimb_regexp_get::native_flags(&Local, &mut budget, &mut heap, receiver)
        .unwrap()
        .unwrap();
    assert_eq!(flags.units().unwrap(), b"gi".map(u16::from));
    let (_batch, id) = ready(flags.intern(&Local, &mut budget)).unwrap();
    assert_eq!(id, gc.string(original).unwrap());
}

/// Flag collection and raw property replies stay on their issuing heap.
#[test]
fn foreign_flags() {
    let mut f = Realm::new();
    let first = f.getter("hasIndices");
    let second = f.getter("global");
    let raw = f.getter("flags");
    let collecting = call(f.start(RegExpMethod::Flags), first, f.id);
    let step = ready(begin_flags(&Local, &mut f.budget, &mut f.heap, f.id))
        .unwrap()
        .map_resume(Resume::from);
    let reading = call(step, raw, f.id);
    let mut copy = ready(f.heap.duplicate(&Local, &mut f.budget)).unwrap();
    let fuel = f.budget.used(Resource::Fuel);
    let value = Ok(Value::Boolean(true));
    let mut other = Budget::new(&Policy::default());
    let step = ready(begin_flags(&Local, &mut other, &mut f.heap, f.id));
    assert!(matches!(step, Err(Fault::InvalidState)));
    let step = ready(begin(
        &Local,
        &mut other,
        &mut f.heap,
        RegExpMethod::Flags,
        Value::Object(f.id),
    ));
    assert!(matches!(step, Err(Fault::InvalidState)));
    let reply = ready(resume(&Local, &mut other, &mut f.heap, reading, value));
    assert!(matches!(reply, Err(Fault::InvalidState)));
    assert_eq!(other.used(Resource::Fuel), 0);
    for state in [collecting, reading] {
        let reply = ready(resume(&Local, &mut f.budget, &mut copy, state, value));
        assert!(matches!(reply, Err(Fault::InvalidState)), "{reply:?}");
        assert_eq!(f.budget.used(Resource::Fuel), fuel);
    }
    let state = call(f.delivered(collecting, value), second, f.id);
    let step = f.delivered(state, value);
    assert_eq!(f.string(step), "dg");
}
