#![cfg(test)]
#![forbid(unsafe_code)]

use std::num::NonZeroU32;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, ObjectMethod, RegExpMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource, live};
use jillclimb_property::{Descriptor, Kind, Partial};
use jillclimb_regexp_exec::{
    MatchFrame, MatchStack, Resume, begin, begin_primitive, method, resume,
};
use jillclimb_regexp_instance::{LastIndex, compile, create};
use jillclimb_value::{ObjectId, PropertyKey, RealmId, StringId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const FUNCTION: ObjectKind = ObjectKind::Builtin(Builtin::Object(ObjectMethod::ValueOf));

struct Realm {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
}
impl Realm {
    fn new() -> Self {
        Self::with_policy(&Policy::default())
    }

    fn with_policy(policy: &Policy) -> Self {
        let mut budget = Budget::new(policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 32, 64)).unwrap();
        Self { heap, budget }
    }

    fn regexp(&mut self, source: &str, flags: &str) -> ObjectId {
        let source = self.text(source);
        let flags = self.text(flags);
        let BuiltinStep::Return(Value::Object(id)) = ready(create(
            &Local,
            &mut self.budget,
            &mut self.heap,
            source,
            flags,
        ))
        .unwrap() else {
            panic!("instance");
        };
        id
    }

    fn text(&mut self, text: &str) -> StringId {
        self.heap
            .intern_str(&Local, &mut self.budget, text)
            .unwrap()
    }

    fn object(&mut self, kind: ObjectKind) -> ObjectId {
        self.heap
            .create_object(&Local, &mut self.budget, kind, None)
            .unwrap()
    }

    fn define(&mut self, id: ObjectId, key: PropertyKey, desc: Partial) {
        assert!(
            self.heap
                .define(&Local, &mut self.budget, id, key, desc)
                .unwrap()
        );
    }

    fn convert(&mut self) -> (ObjectId, ObjectId) {
        let callable = self.object(FUNCTION);
        let id = self.object(ObjectKind::Ordinary);
        let hook = PropertyKey::Symbol(self.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
        self.define(id, hook, Descriptor::data(Value::Object(callable)).into());
        (id, callable)
    }

    fn method(&mut self, id: ObjectId, action: RegExpMethod, input: Value) -> CallStep<Resume> {
        let call = Call {
            receiver: Value::Object(id),
            new_target: None,
            args: &[input],
        };
        ready(method(
            &Local,
            &mut self.budget,
            &mut self.heap,
            action,
            call,
        ))
        .unwrap()
    }

    fn pass(&mut self, state: Resume, value: Value) -> CallStep<Resume> {
        ready(resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            state,
            Ok(value),
        ))
        .unwrap()
    }
}

fn callback(
    step: CallStep<Resume>,
    expected: ObjectId,
    object: ObjectId,
    arguments: &[Value],
) -> Resume {
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = step
    else {
        panic!("{step:?}")
    };
    assert_eq!(callee, expected);
    assert_eq!(receiver, Value::Object(object));
    assert_eq!(args.as_ref(), arguments);
    resume
}

fn finish(step: CallStep<Resume>) -> BuiltinStep {
    let CallStep::Complete(outcome) = step else {
        panic!("{step:?}")
    };
    outcome
}

/// The intrinsic exec checks internal slots before converting its argument.
/// Test converts first and sees the new exec getter installed by conversion.
#[test]
fn test_and_intrinsic_exec() {
    let mut f = Realm::new();
    let id = f.object(ObjectKind::Ordinary);
    let (arg, convert) = f.convert();
    assert_eq!(
        finish(f.method(id, RegExpMethod::Exec, Value::Object(arg))),
        TYPE_ERROR
    );
    let hint = Value::String(f.text("string"));
    let state = callback(
        f.method(id, RegExpMethod::Test, Value::Object(arg)),
        convert,
        arg,
        &[hint],
    );
    let getter = f.object(FUNCTION);
    let key = PropertyKey::String(f.text("exec"));
    f.define(
        id,
        key,
        Descriptor {
            configurable: true,
            enumerable: false,
            kind: Kind::Accessor {
                get: Some(getter),
                set: None,
            },
        }
        .into(),
    );
    let state = callback(f.pass(state, Value::Number(42.0)), getter, id, &[]);
    assert!(
        f.heap
            .find(&Local, &mut f.budget, &b"42".map(u16::from))
            .unwrap()
            .is_none()
    );
    let run = f.object(FUNCTION);
    let request = f.pass(state, Value::Object(run));
    let arg = Value::String(f.text("42"));
    let state = callback(request, run, id, &[arg]);
    assert_eq!(
        finish(f.pass(state, Value::Object(id))),
        BuiltinStep::Return(Value::Boolean(true))
    );
}

/// Custom exec accepts only object or null, preserving object and throw
/// identity even on a generic receiver.
#[test]
fn override_result() {
    let mut f = Realm::new();
    let id = f.object(ObjectKind::Ordinary);
    let run = f.object(FUNCTION);
    let key = PropertyKey::String(f.text("exec"));
    f.define(id, key, Descriptor::data(Value::Object(run)).into());
    let input = f.text("text");
    for (result, want) in [
        (
            Ok(Value::Object(run)),
            BuiltinStep::Return(Value::Object(run)),
        ),
        (Ok(Value::Null), BuiltinStep::Return(Value::Null)),
        (Ok(Value::String(input)), TYPE_ERROR),
        (Ok(Value::Undefined), TYPE_ERROR),
        (
            Err(Value::Object(id)),
            BuiltinStep::Throw(Value::Object(id)),
        ),
    ] {
        let step = ready(begin(&Local, &mut f.budget, &mut f.heap, id, input)).unwrap();
        let state = callback(step, run, id, &[Value::String(input)]);
        let step = ready(resume(&Local, &mut f.budget, &mut f.heap, state, result)).unwrap();
        assert_eq!(finish(step), want);
    }
}

/// Recompiling and changing the index during its conversion replaces the
/// matcher. Native execution uses the returned index and current writability.
#[test]
fn index_conversion_precedes_reading_matcher() {
    for writable in [false, true] {
        let mut f = Realm::new();
        let id = f.regexp("a", "");
        let (index, convert) = f.convert();
        let key = PropertyKey::String(f.text("lastIndex"));
        f.define(id, key, Partial::value(Value::Object(index)));
        let input = Value::String(f.text("bb"));
        let hint = Value::String(f.text("number"));
        let state = callback(
            f.method(id, RegExpMethod::Test, input),
            convert,
            index,
            &[hint],
        );
        let args = [Value::String(f.text("b")), Value::String(f.text("g"))];
        let call = Call {
            receiver: Value::Object(id),
            new_target: None,
            args: &args,
        };
        assert_eq!(
            ready(compile(&Local, &mut f.budget, &mut f.heap, call)).unwrap(),
            BuiltinStep::Return(Value::Object(id))
        );
        f.define(
            id,
            key,
            Descriptor {
                configurable: false,
                enumerable: false,
                kind: Kind::Data {
                    value: Value::Number(99.0),
                    writable,
                },
            }
            .into(),
        );
        let exec = PropertyKey::String(f.text("exec"));
        f.define(id, exec, Descriptor::data(Value::Object(convert)).into());
        let result = finish(f.pass(state, Value::Number(1.0)));
        let last = LastIndex::get(&Local, &mut f.budget, &f.heap, id).unwrap();
        if writable {
            assert_eq!(result, BuiltinStep::Return(Value::Boolean(true)));
            assert_eq!(last.value, Value::Number(2.0));
        } else {
            assert_eq!(result, TYPE_ERROR);
            assert_eq!(last.value, Value::Number(99.0));
        }
    }
}

/// Boolean matches and failures never retain private numeric subjects.
/// A successful result exposes the subject together with its matching array.
#[test]
fn primitive_subjects() {
    let input = Value::Number(74_501.25);
    for mut policy in [Policy::default(), Policy::permissive()] {
        let mut f = Realm::with_policy(&policy);
        let id = f.regexp("^7", "g");
        let before = f.heap.slot_count().unwrap();
        let initial = f.heap.regexp_history().unwrap();
        assert_eq!(
            finish(f.method(id, RegExpMethod::Test, input)),
            BuiltinStep::Return(Value::Boolean(true))
        );
        let updated = f.heap.regexp_history().unwrap();
        assert_ne!(initial, updated);
        assert_eq!(
            finish(f.method(id, RegExpMethod::Exec, input)),
            BuiltinStep::Return(Value::Null)
        );
        assert_eq!(f.heap.regexp_history().unwrap(), updated);
        assert_eq!(f.heap.slot_count().unwrap(), before);

        let start = f.budget.used(Resource::Fuel);
        let step = ready(begin_primitive(
            &Local,
            &mut f.budget,
            &mut f.heap,
            id,
            input,
        ))
        .unwrap();
        let cost = f.budget.used(Resource::Fuel) - start;
        let BuiltinStep::Return(Value::Object(result)) = finish(step) else {
            panic!("match array");
        };
        let value = jillclimb_regexp_instance::read(
            &Local,
            &mut f.budget,
            &f.heap,
            result,
            &b"input".map(u16::from),
        )
        .unwrap();
        assert_eq!(value, Value::String(f.text("74501.25")));
        for allowance in [0, cost / 2, cost - 1, cost] {
            policy.set(Resource::Fuel, Limit::Finite(start + allowance));
            let mut f = Realm::with_policy(&policy);
            let id = f.regexp("^7", "g");
            let warmup = start - f.budget.used(Resource::Fuel);
            f.budget.charge(&Local, Resource::Fuel, warmup).unwrap();
            let bytes = f.budget.used(Resource::MemoryBytes);
            let step = ready(begin_primitive(
                &Local,
                &mut f.budget,
                &mut f.heap,
                id,
                input,
            ));
            assert_eq!(f.budget.used(Resource::MemoryBytes), bytes);
            let mut inspect = Budget::new(&Policy::default());
            let last = LastIndex::get(&Local, &mut inspect, &f.heap, id).unwrap();
            if allowance == cost {
                assert_eq!(f.heap.regexp_history().unwrap(), updated);
                assert!(matches!(
                    finish(step.unwrap()),
                    BuiltinStep::Return(Value::Object(_))
                ));
                assert_eq!(last.value, Value::Number(1.0));
            } else {
                assert!(matches!(step, Err(Fault::Exhausted(Resource::Fuel))));
                assert_eq!(f.heap.regexp_history().unwrap(), initial);
                assert_eq!(f.heap.slot_count().unwrap(), before);
                assert_eq!(last.value, Value::Number(0.0));
            }
        }
    }
}

/// Intrinsic execution with a foreign receiver preserves both histories.
/// Dynamic execution must call a foreign builtin in its own realm.
#[test]
fn foreign_match_history() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut f = Realm::with_policy(&policy);
        let re = f.regexp("(.)", "");
        let one = Value::Number(1.0);
        let two = Value::Number(2.0);
        let yes = BuiltinStep::Return(Value::Boolean(true));
        assert_eq!(finish(f.method(re, RegExpMethod::Test, one)), yes);
        let primary = f.heap.regexp_history().unwrap();
        let (slots, units) = jillclimb_bootstrap::additional_capacity().unwrap();
        ready(f.heap.reserve(&Local, &mut f.budget, slots, units)).unwrap();
        let batch =
            jillclimb_bootstrap::populate(&Local, &mut f.budget, f.heap.batch(), NonZeroU32::MIN)
                .unwrap();
        let child = batch.realm();
        batch.commit();
        ready(f.heap.reserve(&Local, &mut f.budget, 32, 64)).unwrap();
        let native = f.regexp("(.)", "");
        assert_eq!(finish(f.method(native, RegExpMethod::Test, two)), yes);
        let own = f.heap.regexp_history().unwrap();
        assert_ne!(primary, own);
        let three = Value::Number(3.0);
        assert!(matches!(
            finish(f.method(re, RegExpMethod::Exec, three)),
            BuiltinStep::Return(Value::Object(_))
        ));
        assert_eq!(f.heap.regexp_history().unwrap(), own);
        let CallStep::Call {
            callee, receiver, ..
        } = f.method(re, RegExpMethod::Test, three)
        else {
            panic!("foreign exec");
        };
        assert_eq!(receiver, Value::Object(re));
        assert_eq!(f.heap.realm_of(callee).unwrap(), RealmId::PRIMARY);
        assert_eq!(
            f.heap.kind(callee).unwrap(),
            ObjectKind::Builtin(Builtin::RegExp(RegExpMethod::Exec))
        );
        assert_eq!(f.heap.realm(), child);
        f.heap.enter_realm(RealmId::PRIMARY).unwrap();
        assert_eq!(f.heap.regexp_history().unwrap(), primary);
    }
}

/// Matcher growth charges both buffers until the old allocation is freed.
/// Nested transfer and failure recover exactly the enclosing reservation.
#[test]
fn replacement_peak() {
    let frame = size_of::<MatchFrame>();
    for mut policy in [Policy::default(), Policy::permissive()] {
        for previous in [0, 3, 257] {
            for (extra, expected) in [
                (9 * frame - 1, None),
                (9 * frame, Some(5)),
                (10 * frame - 1, Some(5)),
                (10 * frame, Some(6)),
                (12 * frame - 1, Some(6)),
                (12 * frame, Some(8)),
            ] {
                policy.set(Resource::MemoryBytes, Limit::Finite(previous + extra));
                let mut budget = Budget::new(&policy);
                {
                    let mut outer = budget.reserve(&Local, live::MemoryBytes, previous).unwrap();
                    {
                        let mut stack = MatchStack::new(&Local, &mut outer).unwrap();
                        ready(stack.grow(&Local, 4)).unwrap();
                        assert_eq!(stack.storage_bytes(), 4 * frame);
                        let result = ready(stack.grow(&Local, 5));
                        if let Some(count) = expected {
                            result.unwrap();
                            assert_eq!(stack.frames(&Local).unwrap().0.len(), count);
                            assert_eq!(stack.storage_bytes(), count * frame);
                            assert_eq!(
                                stack.budget().used(Resource::MemoryBytes),
                                previous + count * frame
                            );
                        } else {
                            assert!(matches!(
                                result,
                                Err(Fault::Exhausted(Resource::MemoryBytes))
                            ));
                            assert_eq!(stack.storage_bytes(), 4 * frame);
                            assert_eq!(
                                stack.budget().used(Resource::MemoryBytes),
                                previous + 4 * frame
                            );
                        }
                    }
                    assert_eq!(outer.used(Resource::MemoryBytes), previous);
                }
                assert_eq!(budget.used(Resource::MemoryBytes), 0);
            }
        }
    }
}

/// Clients without a guest stack must decline an overridden exec without
/// publishing a match. The intrinsic exec still uses the native matcher.
#[test]
fn direct_execution_cannot_skip_guest_code() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut f = Realm::with_policy(&policy);
        let id = f.regexp(".", "g");
        let input = f.text("ab");
        let key = PropertyKey::String(f.text("exec"));
        let callee = f.object(FUNCTION);
        f.define(id, key, Descriptor::data(Value::Object(callee)).into());
        let call = Call {
            receiver: Value::Object(id),
            args: &[Value::String(input)],
            new_target: None,
        };
        let before = f.heap.regexp_history().unwrap();
        let slots = f.heap.slot_count().unwrap();
        let bytes = f.budget.used(Resource::MemoryBytes);
        assert!(matches!(
            ready(jillclimb_regexp_exec::exec(
                &Local,
                &mut f.budget,
                &mut f.heap,
                id,
                input
            )),
            Err(Fault::Unsupported)
        ));
        assert!(matches!(
            ready(jillclimb_regexp_exec::call(
                &Local,
                &mut f.budget,
                &mut f.heap,
                RegExpMethod::Test,
                call
            )),
            Err(Fault::Unsupported)
        ));
        assert_eq!(f.heap.regexp_history().unwrap(), before);
        assert_eq!(f.heap.slot_count().unwrap(), slots);
        assert_eq!(f.budget.used(Resource::MemoryBytes), bytes);
        assert_eq!(
            LastIndex::get(&Local, &mut f.budget, &f.heap, id)
                .unwrap()
                .value,
            Value::Number(0.0)
        );

        let result = ready(jillclimb_regexp_exec::call(
            &Local,
            &mut f.budget,
            &mut f.heap,
            RegExpMethod::Exec,
            call,
        ))
        .unwrap();
        let BuiltinStep::Return(Value::Object(array)) = result else {
            panic!("expected a native match");
        };
        let matched = jillclimb_regexp_instance::read(
            &Local,
            &mut f.budget,
            &f.heap,
            array,
            &b"0".map(u16::from),
        )
        .unwrap();
        assert_eq!(matched, Value::String(f.text("a")));
        assert_eq!(
            LastIndex::get(&Local, &mut f.budget, &f.heap, id)
                .unwrap()
                .value,
            Value::Number(1.0)
        );
        assert_ne!(f.heap.regexp_history().unwrap(), before);
    }
}

/// A lastIndex conversion from another heap must not start the peer matcher.
#[test]
fn peer_index_conversion() {
    let pair = || {
        let mut r = Realm::new();
        let id = r.regexp("x", "g");
        let (index, convert) = r.convert();
        let key = PropertyKey::String(r.text("lastIndex"));
        r.define(id, key, Partial::value(Value::Object(index)));
        let input = Value::String(r.text("xx"));
        let hint = Value::String(r.text("number"));
        let after = callback(
            r.method(id, RegExpMethod::Test, input),
            convert,
            index,
            &[hint],
        );
        (r, id, index, after)
    };
    let (mut a, id, _, after) = pair();
    let (mut b, peer, index, own) = pair();
    assert_eq!(id, peer);
    let next = Value::Number(1.0);
    for value in [Ok(next), Err(Value::Null)] {
        let spent = b.budget.used(Resource::Fuel);
        let result = ready(resume(&Local, &mut b.budget, &mut b.heap, after, value));
        let charged = b.budget.used(Resource::Fuel);
        assert_eq!(
            LastIndex::get(&Local, &mut b.budget, &b.heap, id)
                .unwrap()
                .value,
            Value::Object(index)
        );
        assert!(matches!(result, Err(Fault::InvalidState)));
        assert_eq!(charged, spent);
    }
    let dangling = Value::Object(ObjectId::new(u32::MAX));
    assert!(matches!(
        ready(resume(
            &Local,
            &mut b.budget,
            &mut b.heap,
            own,
            Err(dangling)
        )),
        Err(Fault::InvalidState)
    ));
    for (r, pending) in [(&mut a, after), (&mut b, own)] {
        assert_eq!(
            finish(r.pass(pending, next)),
            BuiltinStep::Return(Value::Boolean(true))
        );
        assert_eq!(
            LastIndex::get(&Local, &mut r.budget, &r.heap, id)
                .unwrap()
                .value,
            Value::Number(2.0)
        );
    }
}
