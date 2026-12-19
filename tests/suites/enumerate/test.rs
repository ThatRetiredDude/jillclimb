#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;

use jillclimb_call::{BuiltinStep, CallStep, OwnQuery, Source};
use jillclimb_enumerate::{Resume, next, start};
use jillclimb_heap::{ForInId, Heap, ObjectKind, OwnedHeap, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, ReflectMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::Descriptor;
use jillclimb_snapshot::{Decoder, Encoder};
use jillclimb_snapshot_examples::{Encoding, Output};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

struct Realm {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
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

    fn attributes(&self, step: CallStep<Resume>, name: Value) -> Resume {
        let CallStep::Forward {
            callee,
            receiver: Value::Undefined,
            new_target: None,
            args: Source::Own(OwnQuery::Attributes, object, key),
            resume,
        } = step
        else {
            panic!("expected own attributes, got {step:?}")
        };
        assert_eq!(
            self.r.heap.kind(callee).unwrap(),
            ObjectKind::Builtin(Builtin::Reflect(ReflectMethod::GetOwnPropertyDescriptor))
        );
        assert_eq!(Value::Object(object), self.proxy);
        assert_eq!(key.value(), name);
        resume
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
        let request = self.attributes(step, self.first);
        let step = self.read(request, self.hidden)?;
        Ok(self.attributes(step, self.second))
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
    let number = r.object(Some(parent));
    r.heap
        .install_intrinsic(Intrinsic::NumberPrototype, number)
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
    let prepare = |policy: &Policy| {
        let mut r = Realm::new(policy);
        let target = r.object(None);
        r.define(target, "a", false);
        let b = r.define(target, "b", true);
        r.define(target, "c", true);
        let iterator = r.start(Value::Object(target));
        (r, target, b, iterator)
    };
    // Exercise every interrupted step with the meter that funds its heap.
    let (mut sample, _, name, probe) = prepare(&Policy::permissive());
    let before = sample.budget.used(Resource::Fuel);
    assert_eq!(sample.next(probe), Value::String(name));
    let end = sample.budget.used(Resource::Fuel);
    for limit in before..=end {
        let mut policy = Policy::permissive();
        policy.set(Resource::Fuel, Limit::Finite(limit));
        let (mut bounded, _, name, cursor) = prepare(&policy);
        let Value::Object(id) = cursor else { panic!() };
        let id = ForInId(id.index());
        let initial = bounded.heap.for_in(id).unwrap();
        let result = ready(next(&Local, &mut bounded.budget, &mut bounded.heap, cursor));
        if limit == end {
            assert_eq!(result, Ok(Value::String(name)));
        } else {
            assert_eq!(result, Err(Fault::Exhausted(Resource::Fuel)));
            assert_eq!(bounded.heap.for_in(id).unwrap(), initial);
        }
    }
    let (mut r, target, b, iterator) = prepare(&Policy::permissive());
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
    let Value::Object(id) = iterator else {
        panic!()
    };
    assert_eq!(r.heap.check_value(iterator), Err(Fault::InvalidState));
    assert_eq!(r.heap.extensible(id), Err(Fault::InvalidState));
    let copy = r.start(input);
    assert_eq!(r.next(copy), Value::String(b));
    assert_eq!(r.next(iterator), Value::String(b));
    let state = r.heap.for_in(ForInId(id.index())).unwrap();
    let key = state.pending.unwrap();
    assert_eq!(
        r.heap.check_value(Value::Object(ObjectId::new(key.0))),
        Err(Fault::InvalidState)
    );
    let Value::Object(other) = copy else { panic!() };
    assert!(matches!(
        r.heap.for_in_key(
            ForInId(other.index()),
            key,
            jillclimb_heap::ForInList::Pending
        ),
        Err(Fault::InvalidState)
    ));
    assert_eq!(r.next(copy), r.next(iterator));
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
        let last = p.attributes(step, p.last);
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
        let last = p.attributes(step, p.last);
        assert!(
            matches!(p.read(last, p.visible).unwrap(), CallStep::Complete(BuiltinStep::Return(v)) if v == p.last)
        );
    }
}

/// Replaying an interrupted queue walk after publication must fail.
#[test]
fn stale_saved_keys() {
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
        let saved = jillclimb_heap::ForInScan::open(&r.heap, id)
            .unwrap()
            .unwrap();
        let mut step = saved.stage(&Local, &mut r.budget, &mut r.heap).unwrap();
        assert_eq!(ready(step.pop()).unwrap(), Some(b));
        drop(step);
        let step = saved.stage(&Local, &mut r.budget, &mut r.heap).unwrap();
        assert_eq!(
            step.commit(Some((ObjectId::new(id.0), b))),
            Err(Fault::InvalidState)
        );
        assert_eq!(r.heap.for_in(id).unwrap(), saved.saved());
        assert_eq!(r.next(iterator), Value::String(b));
        assert!(matches!(
            saved.stage(&Local, &mut r.budget, &mut r.heap),
            Err(Fault::InvalidState)
        ));
        assert_eq!(r.next(iterator), Value::Undefined);
        assert!(
            jillclimb_heap::ForInScan::open(&r.heap, id)
                .unwrap()
                .is_none()
        );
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
            let request = p.attributes(step, last);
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

/// A scan from a different heap cannot consume a matching numeric
/// iterator or silently exhaust its remaining keys.
#[test]
fn foreign_scan() {
    let build = |name| {
        let mut r = Realm::new(&Policy::default());
        let target = r.object(None);
        let first = r.define(target, "a", true);
        let last = r.define(target, name, true);
        let iterator = r.start(Value::Object(target));
        let Value::Object(id) = iterator else {
            panic!()
        };
        assert_eq!(r.next(iterator), Value::String(first));
        (r, iterator, ForInId(id.index()), last)
    };
    let (mut left, a, owner, first) = build("left");
    let (mut right, b, twin, second) = build("else");
    assert_eq!(owner, twin);
    let mut scan = jillclimb_heap::ForInScan::open(&left.heap, owner)
        .unwrap()
        .unwrap();
    assert_eq!(scan.saved(), right.heap.for_in(twin).unwrap());
    let before = right.budget.used(Resource::Fuel);
    assert!(matches!(
        scan.stage(&Local, &mut right.budget, &mut right.heap),
        Err(Fault::InvalidState)
    ));
    assert_eq!(
        ready(scan.pop(&Local, &mut right.budget, &right.heap)),
        Err(Fault::InvalidState)
    );
    // Reserved space cannot admit a primitive box or private slot on a peer.
    let slots = left.heap.slot_count().unwrap();
    assert_eq!(
        ready(start(
            &Local,
            &mut right.budget,
            &mut left.heap,
            Value::Number(1.0)
        )),
        Err(Fault::InvalidState)
    );
    assert!(matches!(
        left.heap
            .batch()
            .start_for_in(&Local, &mut right.budget, None),
        Err(Fault::InvalidState)
    ));
    assert_eq!(left.heap.slot_count().unwrap(), slots);
    // The right heap's payer cannot consume or exhaust the left iterator.
    assert_eq!(
        ready(next(&Local, &mut right.budget, &mut left.heap, a)),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        ready(scan.pop(&Local, &mut right.budget, &left.heap)),
        Err(Fault::InvalidState)
    );
    assert!(matches!(
        scan.stage(&Local, &mut right.budget, &mut left.heap),
        Err(Fault::InvalidState)
    ));
    assert_eq!(right.budget.used(Resource::Fuel), before);
    assert_eq!(left.next(a), Value::String(first));
    assert_eq!(right.next(b), Value::String(second));
}

/// A rolled-back batch can reuse its slots. Never issue a detached scan
/// for an iterator that has not yet been published.
#[test]
fn staged_iterator() {
    let mut r = Realm::new(&Policy::default());
    let target = r.object(None);
    let slot = {
        let mut batch = r.heap.batch();
        let id = batch
            .start_for_in(&Local, &mut r.budget, Some(target))
            .unwrap();
        assert!(matches!(
            jillclimb_heap::ForInScan::open(&batch, id),
            Err(Fault::InvalidState)
        ));
        id
    };
    let iterator = r.start(Value::Object(target));
    assert_eq!(iterator, Value::Object(ObjectId::new(slot.0)));
    assert_eq!(r.next(iterator), Value::Undefined);
}

/// A missing name leaves the hidden-key count unchanged. An earlier
/// reply cannot make that name visible or discard the current getter.
#[test]
fn delivered_descriptor_cannot_restore_an_absent_name() {
    let mut p = Intercept::new(&Policy::default());
    let step = p.begin().unwrap();
    let request = p.request(step, ReflectMethod::OwnKeys, &[p.proxy]);
    let step = p.read(request, p.keys).unwrap();
    let gone = p.attributes(step, p.first);
    let step = p.read(gone, Value::Undefined).unwrap();
    let current = p.attributes(step, p.second);
    let fuel = p.r.budget.used(Resource::Fuel);
    let memory = p.r.budget.used(Resource::MemoryBytes);
    drop(jillclimb_enumerate::resume(
        &Local,
        &mut p.r.budget,
        &mut p.r.heap,
        gone,
        Ok(p.visible),
    ));
    assert!(matches!(p.read(gone, p.visible), Err(Fault::InvalidState)));
    assert_eq!(p.r.budget.used(Resource::Fuel), fuel);
    assert_eq!(p.r.budget.used(Resource::MemoryBytes), memory);
    assert!(p.r.heap.has_work());
    let step = p.read(current, p.visible).unwrap();
    assert!(matches!(step, CallStep::Complete(BuiltinStep::Return(name)) if name == p.second));
    assert!(!p.r.heap.has_work());
}
