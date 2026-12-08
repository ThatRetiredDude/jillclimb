#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;

use jillclimb_call::{BuiltinStep, CallStep};
use jillclimb_enumerate::{Resume, next, start};
use jillclimb_heap::{ForInId, Heap, ObjectKind, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, ReflectMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::Descriptor;
use jillclimb_snapshot::{Decoder, Encoder};
use jillclimb_snapshot_examples::{Encoding, Output};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

struct Realm {
    heap: Heap<Local>,
    budget: Budget,
}

impl Realm {
    fn new(policy: &Policy) -> Self {
        let mut heap = Heap::new();
        let mut budget = Budget::new(policy);
        let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 40;
        ready(heap.reserve(&Local, &mut budget, slots, 128)).unwrap();
        heap.initialize_roots(&Local, &mut budget).unwrap();
        Self { heap, budget }
    }

    fn object(&mut self, prototype: Option<ObjectId>) -> ObjectId {
        self.heap
            .create_object(&Local, &mut self.budget, ObjectKind::Ordinary, prototype)
            .unwrap()
    }

    fn define(&mut self, id: ObjectId, name: &str, enumerable: bool) -> StringId {
        let key = self
            .heap
            .intern_str(&Local, &mut self.budget, name)
            .unwrap();
        let descriptor = Descriptor {
            enumerable,
            ..Descriptor::data(Value::Null)
        };
        assert!(
            self.heap
                .define(
                    &Local,
                    &mut self.budget,
                    id,
                    PropertyKey::String(key),
                    descriptor.into()
                )
                .unwrap()
        );
        key
    }

    fn start(&mut self, value: Value) -> Value {
        ready(start(&Local, &mut self.budget, &mut self.heap, value)).unwrap()
    }

    fn next(&mut self, iterator: Value) -> Value {
        ready(next(&Local, &mut self.budget, &mut self.heap, iterator)).unwrap()
    }
}

struct Intercept {
    r: Realm,
    iterator: ForInId,
    proxy: Value,
    keys: Value,
    first: Value,
    second: Value,
    last: Value,
    hidden: Value,
    visible: Value,
}

impl Intercept {
    fn new(policy: &Policy) -> Self {
        let mut r = Realm::new(policy);
        let proto = r.object(None);
        r.heap
            .install_intrinsic(Intrinsic::ObjectPrototype, proto)
            .unwrap();
        let array_proto = r.object(Some(proto));
        r.heap
            .install_intrinsic(Intrinsic::ArrayPrototype, array_proto)
            .unwrap();
        for method in [
            ReflectMethod::OwnKeys,
            ReflectMethod::GetOwnPropertyDescriptor,
            ReflectMethod::GetPrototypeOf,
        ] {
            let builtin = Builtin::Reflect(method);
            let id = r
                .heap
                .create_object(&Local, &mut r.budget, ObjectKind::Builtin(builtin), None)
                .unwrap();
            r.heap
                .install_intrinsic(builtin.original().unwrap(), id)
                .unwrap();
        }
        let target = r.object(None);
        let first = Value::String(r.define(target, "hidden", false));
        let second = Value::String(r.define(target, "visible", true));
        let last = Value::String(r.define(target, "last", true));
        let symbol = Value::Symbol(r.heap.create_symbol(&Local, &mut r.budget, None).unwrap());
        let kind = ObjectKind::Proxy {
            kind: ProxyKind::Object,
            slots: Some(ProxySlots {
                target,
                handler: proto,
            }),
        };
        let proxy = Value::Object(
            r.heap
                .create_object(&Local, &mut r.budget, kind, None)
                .unwrap(),
        );
        let keys = Value::Object(
            jillclimb_array_like::array_from_list(
                &Local,
                &mut r.budget,
                &mut r.heap,
                &[first, symbol, second, last],
            )
            .unwrap(),
        );
        let mut descriptor = |enumerable| {
            let attributes = Descriptor {
                enumerable,
                ..Descriptor::data(Value::Undefined)
            };
            Value::Object(
                jillclimb_descriptor_value::from_descriptor(
                    &Local,
                    &mut r.budget,
                    &mut r.heap,
                    attributes,
                )
                .unwrap(),
            )
        };
        let hidden = descriptor(false);
        let visible = descriptor(true);
        let Value::Object(id) = r.start(proxy) else {
            panic!()
        };
        Self {
            r,
            iterator: ForInId(id.index()),
            proxy,
            keys,
            first,
            second,
            last,
            hidden,
            visible,
        }
    }

    fn request(&self, step: CallStep<Resume>, method: ReflectMethod, args: &[Value]) -> Resume {
        let CallStep::Call {
            callee,
            receiver,
            args: actual,
            resume,
        } = step
        else {
            panic!("{step:?}")
        };
        assert_eq!(
            self.r.heap.kind(callee).unwrap(),
            ObjectKind::Builtin(Builtin::Reflect(method))
        );
        assert_eq!(receiver, Value::Undefined);
        assert_eq!(actual.as_ref(), args);
        resume
    }

    fn read(
        &mut self,
        state: Resume,
        value: Value,
    ) -> Result<CallStep<Resume>, Fault<TryReserveError>> {
        ready(jillclimb_enumerate::resume(
            &Local,
            &mut self.r.budget,
            &mut self.r.heap,
            state,
            Ok(value),
        ))
    }

    fn begin(&mut self) -> Result<CallStep<Resume>, Fault<TryReserveError>> {
        ready(jillclimb_enumerate::begin(
            &Local,
            &mut self.r.budget,
            &mut self.r.heap,
            Value::Object(ObjectId::new(self.iterator.0)),
        ))
    }

    fn pending(&mut self) -> Result<Resume, Fault<TryReserveError>> {
        let step = self.begin()?;
        let request = self.request(step, ReflectMethod::OwnKeys, &[self.proxy]);
        let step = self.read(request, self.keys)?;
        let method = ReflectMethod::GetOwnPropertyDescriptor;
        let request = self.request(step, method, &[self.proxy, self.first]);
        let step = self.read(request, self.hidden)?;
        Ok(self.request(step, method, &[self.proxy, self.second]))
    }

    fn step(&mut self) -> Result<CallStep<Resume>, Fault<TryReserveError>> {
        let request = self.pending()?;
        self.read(request, self.visible)
    }
}

/// Index keys precede insertion-ordered names at each level. Symbols never
/// appear, and non-enumerable own names still shadow prototype properties.
#[test]
fn order_and_shadowing() {
    let mut r = Realm::new(&Policy::default());
    let parent = r.object(None);
    let inherited = r.define(parent, "1", true);
    r.define(parent, "hidden", true);
    r.define(parent, "a", true);
    let object = r.object(Some(parent));
    let a = r.define(object, "a", true);
    r.define(object, "hidden", false);
    let two = r.define(object, "2", true);
    let zero = r.define(object, "0", true);
    let symbol = r.heap.create_symbol(&Local, &mut r.budget, None).unwrap();
    assert!(
        r.heap
            .define(
                &Local,
                &mut r.budget,
                object,
                PropertyKey::Symbol(symbol),
                Descriptor::data(Value::Null).into()
            )
            .unwrap()
    );
    let iterator = r.start(Value::Object(object));
    for name in [zero, two, a, inherited] {
        assert_eq!(r.next(iterator), Value::String(name));
    }
    assert_eq!(r.next(iterator), Value::Undefined);
    assert_eq!(r.next(iterator), Value::Undefined);
}

/// A level's keys are captured once. Descriptor and prototype links
/// are read after intervening mutations, even following its last key.
#[test]
fn mutations() {
    let mut r = Realm::new(&Policy::default());
    let object = r.object(None);
    let a = r.define(object, "a", true);
    let gone = r.define(object, "gone", true);
    let b = r.define(object, "b", false);
    let iterator = r.start(Value::Object(object));
    assert_eq!(r.next(iterator), Value::String(a));
    assert!(
        r.heap
            .delete(&Local, &mut r.budget, object, PropertyKey::String(gone))
            .unwrap()
    );
    r.define(object, "added", true);
    r.define(object, "b", true);
    assert_eq!(r.next(iterator), Value::String(b));
    let parent = r.object(None);
    r.define(parent, "a", true);
    r.define(parent, "gone", true);
    assert!(
        r.heap
            .set_prototype(&Local, &mut r.budget, object, Some(parent))
            .unwrap()
    );
    assert_eq!(r.next(iterator), Value::String(gone));
    assert_eq!(r.next(iterator), Value::Undefined);
}

/// Boxed strings enumerate UTF-16 indices, including lone surrogates.
/// Nullish inputs are empty and other primitives inherit their realm prototype.
#[test]
fn primitives() {
    let mut r = Realm::new(&Policy::default());
    let parent = r.object(None);
    let inherited = r.define(parent, "length", true);
    r.heap
        .install_intrinsic(Intrinsic::StringPrototype, parent)
        .unwrap();
    r.heap
        .install_intrinsic(Intrinsic::NumberPrototype, parent)
        .unwrap();
    for value in [Value::Null, Value::Undefined] {
        let iterator = r.start(value);
        assert_eq!(r.next(iterator), Value::Undefined);
    }
    let iterator = r.start(Value::Number(0.0));
    assert_eq!(r.next(iterator), Value::String(inherited));
    assert_eq!(r.next(iterator), Value::Undefined);
    let text = r.heap.intern(&Local, &mut r.budget, &[0xd800; 12]).unwrap();
    let iterator = r.start(Value::String(text));
    for i in 0..12 {
        let Value::String(key) = r.next(iterator) else {
            panic!("missing index {i}")
        };
        let name = String::from_utf16(r.heap.string(key).unwrap()).unwrap();
        assert_eq!(name, i.to_string());
    }
    assert_eq!(r.next(iterator), Value::Undefined);
}

/// Staging never advances the iterator on exhaustion. Key records cannot
/// be reinterpreted as JS objects or used by a different iterator.
#[test]
fn atomicity_and_ownership() {
    let mut r = Realm::new(&Policy::permissive());
    let target = r.object(None);
    r.define(target, "a", false);
    let b = r.define(target, "b", true);
    r.define(target, "c", true);
    let input = Value::Object(target);
    for value in [
        input,
        Value::Undefined,
        Value::Object(ObjectId::new(u32::MAX)),
    ] {
        assert_eq!(
            ready(next(&Local, &mut r.budget, &mut r.heap, value)),
            Err(Fault::InvalidState)
        );
    }
    let iterator = r.start(input);
    let Value::Object(id) = iterator else {
        panic!()
    };
    let initial = r.heap.for_in(ForInId(id.index())).unwrap();
    assert_eq!(r.heap.check_value(iterator), Err(Fault::InvalidState));
    assert_eq!(r.heap.extensible(id), Err(Fault::InvalidState));
    let copy = r.start(input);
    let before = r.budget.used(Resource::Fuel);
    assert_eq!(r.next(copy), Value::String(b));
    let fuel = r.budget.used(Resource::Fuel) - before;
    for limit in 0..fuel {
        let mut policy = Policy::permissive();
        policy.set(Resource::Fuel, Limit::Finite(limit));
        let mut budget = Budget::new(&policy);
        assert_eq!(
            ready(next(&Local, &mut budget, &mut r.heap, iterator)),
            Err(Fault::Exhausted(Resource::Fuel))
        );
        assert_eq!(r.heap.for_in(ForInId(id.index())).unwrap(), initial);
    }
    assert_eq!(r.next(iterator), Value::String(b));
    let state = r.heap.for_in(ForInId(id.index())).unwrap();
    let key = state.pending.unwrap();
    assert_eq!(
        r.heap.check_value(Value::Object(ObjectId::new(key.0))),
        Err(Fault::InvalidState)
    );
    let Value::Object(other) = copy else { panic!() };
    r.heap
        .batch()
        .commit_for_in(&Local, &mut r.budget, ForInId(other.index()), state)
        .unwrap();
    assert_eq!(
        ready(next(&Local, &mut r.budget, &mut r.heap, copy)),
        Err(Fault::InvalidState)
    );
}

/// A thrown value, malformed internal response or unpolled future
/// releases stored shadows without advancing a persistent private link.
#[test]
fn dropped_shadows() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut p = Intercept::new(&policy);
        let initial = p.r.heap.for_in(p.iterator).unwrap();
        let before = p.r.budget.used(Resource::MemoryBytes);
        let request = p.pending().unwrap();
        assert!(p.r.budget.used(Resource::MemoryBytes) > before);
        drop(jillclimb_enumerate::resume(
            &Local,
            &mut p.r.budget,
            &mut p.r.heap,
            request,
            Ok(p.visible),
        ));
        assert_eq!(p.r.budget.used(Resource::MemoryBytes), before);
        let request = p.pending().unwrap();
        assert!(matches!(p.read(request, p.keys), Err(Fault::InvalidState)));
        let request = p.pending().unwrap();
        let step = ready(jillclimb_enumerate::resume(
            &Local,
            &mut p.r.budget,
            &mut p.r.heap,
            request,
            Err(p.first),
        ))
        .unwrap();
        assert!(matches!(step, CallStep::Complete(BuiltinStep::Throw(v)) if v == p.first));
        assert!(!p.r.heap.has_work());
        assert_eq!(p.r.heap.for_in(p.iterator).unwrap(), initial);
        assert!(
            matches!(p.step().unwrap(), CallStep::Complete(BuiltinStep::Return(v)) if v == p.second)
        );
    }
}

/// Declining guest dispatch and rejecting a malformed prototype reply
/// both release the key list and let the original cursor retry.
#[test]
fn rejected_proxy_steps() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut p = Intercept::new(&policy);
        let iterator = Value::Object(ObjectId::new(p.iterator.0));
        let initial = p.r.heap.for_in(p.iterator).unwrap();
        let before = p.r.budget.used(Resource::MemoryBytes);
        assert_eq!(
            ready(next(&Local, &mut p.r.budget, &mut p.r.heap, iterator)),
            Err(Fault::Unsupported)
        );
        assert!(!p.r.heap.has_work());
        assert_eq!(p.r.heap.for_in(p.iterator).unwrap(), initial);

        let second = p.pending().unwrap();
        let step = p.read(second, Value::Undefined).unwrap();
        let last = p.request(
            step,
            ReflectMethod::GetOwnPropertyDescriptor,
            &[p.proxy, p.last],
        );
        let step = p.read(last, Value::Undefined).unwrap();
        let parent = p.request(step, ReflectMethod::GetPrototypeOf, &[p.proxy]);
        assert!(p.r.budget.used(Resource::MemoryBytes) > before);
        assert!(matches!(p.read(parent, p.first), Err(Fault::InvalidState)));
        assert!(!p.r.heap.has_work());
        assert_eq!(p.r.budget.used(Resource::MemoryBytes), before);
        assert_eq!(p.r.heap.for_in(p.iterator).unwrap(), initial);
        assert!(
            matches!(p.step().unwrap(), CallStep::Complete(BuiltinStep::Return(v)) if v == p.second)
        );
    }
}

/// Two outstanding steps can observe the same cursor. After the inner
/// step publishes, the outer reply cannot overwrite the remaining queue.
#[test]
fn stale_reply_after_nested_step() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut p = Intercept::new(&policy);
        let outer = p.pending().unwrap();
        let inner = p.pending().unwrap();
        let initial = p.r.heap.for_in(p.iterator).unwrap();
        let reserved = p.r.budget.used(Resource::MemoryBytes);
        assert!(matches!(p.read(outer, p.visible), Err(Fault::InvalidState)));
        assert_eq!(p.r.heap.for_in(p.iterator).unwrap(), initial);
        assert_eq!(p.r.budget.used(Resource::MemoryBytes), reserved);
        assert!(
            matches!(p.read(inner, p.visible).unwrap(), CallStep::Complete(BuiltinStep::Return(v)) if v == p.second)
        );
        let published = p.r.heap.for_in(p.iterator).unwrap();
        let before = p.r.budget.used(Resource::MemoryBytes);
        assert!(matches!(p.read(outer, p.visible), Err(Fault::InvalidState)));
        assert!(!p.r.heap.has_work());
        assert!(p.r.budget.used(Resource::MemoryBytes) < before);
        assert_eq!(p.r.heap.for_in(p.iterator).unwrap(), published);
        let step = p.begin().unwrap();
        let last = p.request(
            step,
            ReflectMethod::GetOwnPropertyDescriptor,
            &[p.proxy, p.last],
        );
        assert!(
            matches!(p.read(last, p.visible).unwrap(), CallStep::Complete(BuiltinStep::Return(v)) if v == p.last)
        );
    }
}

/// Live keys need both a current object and a previous visit. An
/// inconsistent cursor cannot silently finish or restart enumeration.
#[test]
fn inconsistent_saved_keys() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut r = Realm::new(&policy);
        let target = r.object(None);
        let a = r.define(target, "a", true);
        let b = r.define(target, "b", true);
        let iterator = r.start(Value::Object(target));
        let Value::Object(id) = iterator else {
            panic!()
        };
        let id = ForInId(id.index());
        assert_eq!(r.next(iterator), Value::String(a));
        let saved = r.heap.for_in(id).unwrap();
        let mut no_object = saved;
        no_object.object = None;
        let mut no_visit = saved;
        no_visit.visited = None;
        for broken in [no_object, no_visit] {
            r.heap
                .batch()
                .commit_for_in(&Local, &mut r.budget, id, broken)
                .unwrap();
            assert_eq!(
                ready(next(&Local, &mut r.budget, &mut r.heap, iterator)),
                Err(Fault::InvalidState)
            );
            assert_eq!(r.heap.for_in(id).unwrap(), broken);
            assert!(!r.heap.has_work());
        }
        r.heap
            .batch()
            .commit_for_in(&Local, &mut r.budget, id, saved)
            .unwrap();
        assert_eq!(r.next(iterator), Value::String(b));
        assert_eq!(r.next(iterator), Value::Undefined);
    }
}

/// A shadow, a yielded key and the remaining fresh queue must all
/// survive a snapshot. The next step uses the saved queue directly.
#[test]
fn pending_proxy_keys() {
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut p = Intercept::new(&policy);
            assert!(
                matches!(p.step().unwrap(), CallStep::Complete(BuiltinStep::Return(v)) if v == p.second)
            );
            let state = p.r.heap.for_in(p.iterator).unwrap();
            let mut data = Output::new(encoding);
            let mut writer = Encoder::new(&Local, &mut data, &p.r.budget, 1).unwrap();
            p.r.heap.write_snapshot(&mut writer).unwrap();
            let checkpoint = writer.finish().unwrap();
            let mut reader = data.input();
            let (mut input, mut resumed) =
                Decoder::new(&Local, &mut reader, &checkpoint, &policy, 1).unwrap();
            let copy = ready(Heap::stage_snapshot(
                &Local,
                &mut resumed,
                &mut input,
                |kind| {
                    Ok(matches!(
                        kind,
                        ObjectKind::Proxy {
                            kind: ProxyKind::Object,
                            ..
                        }
                    ))
                },
            ))
            .unwrap();
            input.finish().unwrap();
            p.r = Realm {
                heap: copy,
                budget: resumed,
            };
            assert_eq!(p.r.heap.for_in(p.iterator).unwrap(), state);
            let last = Value::String(
                p.r.heap
                    .find(&Local, &mut p.r.budget, &b"last".map(u16::from))
                    .unwrap()
                    .unwrap(),
            );
            let step = p.begin().unwrap();
            let request = p.request(
                step,
                ReflectMethod::GetOwnPropertyDescriptor,
                &[p.proxy, last],
            );
            assert!(
                matches!(p.read(request, p.visible).unwrap(), CallStep::Complete(BuiltinStep::Return(v)) if v == last)
            );
        }
    }
}

/// Every interrupted pre-yield operation is atomic, including shadow
/// growth and copying the pending tail. The exact fuel boundary succeeds.
#[test]
fn intercepted_fuel_boundaries() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut sample = Intercept::new(&policy);
        let start = sample.r.budget.used(Resource::Fuel);
        sample.step().unwrap();
        let end = sample.r.budget.used(Resource::Fuel);
        for limit in start..=end {
            let mut bounded = policy.clone();
            bounded.set(Resource::Fuel, Limit::Finite(limit));
            let mut p = Intercept::new(&bounded);
            let initial = p.r.heap.for_in(p.iterator).unwrap();
            let slots = p.r.heap.slot_count().unwrap();
            let result = p.step();
            assert!(!p.r.heap.has_work());
            if limit == end {
                assert!(
                    matches!(result, Ok(CallStep::Complete(BuiltinStep::Return(v))) if v == p.second)
                );
                assert!(p.r.heap.for_in(p.iterator).unwrap().pending.is_some());
            } else {
                assert!(
                    matches!(result, Err(Fault::Exhausted(Resource::Fuel))),
                    "{result:?}"
                );
                assert_eq!(p.r.heap.for_in(p.iterator).unwrap(), initial);
                assert_eq!(p.r.heap.slot_count().unwrap(), slots);
            }
        }
    }
}
