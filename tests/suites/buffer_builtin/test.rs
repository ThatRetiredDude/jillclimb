//! `ArrayBuffer` calls over the bootstrapped intrinsics.

#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bootstrap::initialize;
use jillclimb_buffer_builtin::{State, begin};
use jillclimb_buffers::{BufferId, Buffers};
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{ArrayBufferMethod, Builtin, Intrinsic, SharedArrayBufferMethod};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::Descriptor;
use jillclimb_value::{ObjectId, PropertyKey, Value};

struct Realm {
    budget: OwnedBudget,
    heap: OwnedHeap<Local>,
    buffers: Buffers<Local>,
}

impl Realm {
    fn new() -> Self {
        Self::with_policy(&Policy::default())
    }

    fn with_policy(policy: &Policy) -> Self {
        let mut budget = Budget::new(policy);
        let heap = ready(initialize(&Local, &mut budget)).unwrap();
        Self {
            budget,
            heap,
            buffers: Buffers::new(),
        }
    }

    fn invoke(
        &mut self,
        method: Builtin,
        receiver: Value,
        args: &[Value],
        target: Option<ObjectId>,
    ) -> BuiltinStep {
        let step = ready(begin(
            &mut self.state(),
            method,
            Call {
                receiver,
                new_target: target,
                args,
            },
        ))
        .unwrap();
        let CallStep::Complete(done) = step else {
            panic!("{step:?}")
        };
        done
    }

    const fn state(&mut self) -> State<'_, Local> {
        State {
            host: &Local,
            budget: &mut self.budget,
            heap: &mut self.heap,
            buffers: &mut self.buffers,
        }
    }

    fn construct(&mut self, shared: bool, args: &[Value]) -> BuiltinStep {
        let (name, method) = if shared {
            (
                Intrinsic::SharedArrayBuffer,
                Builtin::SharedArrayBuffer(SharedArrayBufferMethod::Constructor),
            )
        } else {
            (
                Intrinsic::ArrayBuffer,
                Builtin::ArrayBuffer(ArrayBufferMethod::Constructor),
            )
        };
        self.invoke(
            method,
            Value::Undefined,
            args,
            Some(self.heap.intrinsic(name).unwrap()),
        )
    }

    fn apply(
        &mut self,
        method: ArrayBufferMethod,
        receiver: ObjectId,
        args: &[Value],
    ) -> BuiltinStep {
        self.invoke(
            Builtin::ArrayBuffer(method),
            Value::Object(receiver),
            args,
            None,
        )
    }

    fn property(&mut self, object: ObjectId, name: &str, value: Value) {
        ready(self.heap.reserve(&Local, &mut self.budget, 2, name.len())).unwrap();
        let key = self
            .heap
            .intern_str(&Local, &mut self.budget, name)
            .unwrap();
        assert!(
            self.heap
                .define(
                    &Local,
                    &mut self.budget,
                    object,
                    PropertyKey::String(key),
                    Descriptor::data(value).into()
                )
                .unwrap()
        );
    }

    fn options(&mut self, maximum: f64) -> Value {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, 0)).unwrap();
        let options = self
            .heap
            .create_object(&Local, &mut self.budget, ObjectKind::Ordinary, None)
            .unwrap();
        self.property(options, "maxByteLength", Value::Number(maximum));
        Value::Object(options)
    }

    fn id(&self, object: ObjectId) -> BufferId {
        let ObjectKind::ArrayBuffer(id) = self.heap.kind(object).unwrap() else {
            panic!("wrong brand")
        };
        id
    }
}

fn object(step: BuiltinStep) -> ObjectId {
    let BuiltinStep::Return(Value::Object(id)) = step else {
        panic!("expected a buffer, got {step:?}")
    };
    id
}

/// Resizing, slicing and transferring operate on the allocated bytes,
/// preserve original prototypes and leave detached views recognizable.
#[test]
fn operations() {
    let mut realm = Realm::new();
    let options = realm.options(8.0);
    let original = object(realm.construct(false, &[Value::Number(4.9), options]));
    assert_eq!(
        realm.heap.prototype(original).unwrap(),
        Some(
            realm
                .heap
                .intrinsic(Intrinsic::ArrayBufferPrototype)
                .unwrap()
        )
    );
    assert_eq!(
        realm.apply(ArrayBufferMethod::ByteLength, original, &[]),
        BuiltinStep::Return(Value::Number(4.0))
    );
    assert_eq!(
        realm.apply(ArrayBufferMethod::MaxByteLength, original, &[]),
        BuiltinStep::Return(Value::Number(8.0))
    );
    let id = realm.id(original);
    realm
        .buffers
        .get_mut(&Local, &mut realm.budget, id)
        .unwrap()
        .1
        .copy_from_slice(&[0xff, 0, 0x80, 3]);
    let view = ready(realm.heap.create_buffer_alias(
        &Local,
        &mut realm.budget,
        &realm.buffers,
        original,
        jillclimb_heap::BufferAlias::Data {
            byte_offset: 1,
            byte_length: None,
        },
        None,
    ))
    .unwrap()
    .unwrap();
    let copied = object(realm.apply(ArrayBufferMethod::Slice, original, &[Value::Number(-2.0)]));
    assert_eq!(realm.buffers.get(realm.id(copied)).unwrap().1, [0x80, 3]);
    assert_eq!(
        realm.apply(ArrayBufferMethod::Resize, original, &[Value::Number(2.0)]),
        BuiltinStep::Return(Value::Undefined)
    );
    assert_eq!(
        realm.apply(ArrayBufferMethod::Transfer, original, &[Value::Number(9.0)]),
        BuiltinStep::Error(ErrorKind::Range)
    );
    let result = object(realm.apply(
        ArrayBufferMethod::TransferToFixedLength,
        original,
        &[Value::Number(9.0)],
    ));
    assert_eq!(
        realm.buffers.get(realm.id(result)).unwrap().1,
        [0xff, 0, 0, 0, 0, 0, 0, 0, 0]
    );
    for (method, value) in [
        (ArrayBufferMethod::Detached, Value::Boolean(true)),
        (ArrayBufferMethod::Resizable, Value::Boolean(true)),
        (ArrayBufferMethod::MaxByteLength, Value::Number(0.0)),
    ] {
        assert_eq!(
            realm.apply(method, original, &[]),
            BuiltinStep::Return(value)
        );
    }
    assert_eq!(
        realm.apply(ArrayBufferMethod::IsView, original, &[Value::Object(view)]),
        BuiltinStep::Return(Value::Boolean(true))
    );
    assert_eq!(
        realm.apply(
            ArrayBufferMethod::IsView,
            original,
            &[Value::Object(original)]
        ),
        BuiltinStep::Return(Value::Boolean(false))
    );
}

/// Receiver and construction checks precede argument conversion. Detachment
/// is checked after `ToIndex` for transfer but before it for slice.
#[test]
fn error_ordering() {
    let mut realm = Realm::new();
    let neg = [Value::Number(-1.0)];
    assert_eq!(
        realm.invoke(
            Builtin::ArrayBuffer(ArrayBufferMethod::Constructor),
            Value::Undefined,
            &neg,
            None
        ),
        BuiltinStep::Error(ErrorKind::Type)
    );
    assert_eq!(
        realm.construct(false, &neg),
        BuiltinStep::Error(ErrorKind::Range)
    );
    let options = realm.options(1.0);
    assert_eq!(
        realm.construct(false, &[Value::Number(2.0), options]),
        BuiltinStep::Error(ErrorKind::Range)
    );
    let fixed = object(realm.construct(false, &[]));
    assert_eq!(
        realm.apply(ArrayBufferMethod::Resize, fixed, &neg),
        BuiltinStep::Error(ErrorKind::Type)
    );
    realm.property(fixed, "constructor", Value::Null);
    assert_eq!(
        realm.apply(ArrayBufferMethod::Slice, fixed, &[]),
        BuiltinStep::Error(ErrorKind::Type)
    );
    let next = object(realm.apply(ArrayBufferMethod::Transfer, fixed, &[]));
    assert_eq!(
        realm.apply(ArrayBufferMethod::Transfer, fixed, &neg),
        BuiltinStep::Error(ErrorKind::Range)
    );
    assert_eq!(
        realm.apply(ArrayBufferMethod::Slice, fixed, &neg),
        BuiltinStep::Error(ErrorKind::Type)
    );
    let args = [Value::Object(next)];
    let method = Builtin::ArrayBuffer(ArrayBufferMethod::Transfer);
    let invocation = Call {
        receiver: Value::Object(next),
        new_target: None,
        args: &args,
    };
    assert!(matches!(
        ready(begin(&mut realm.state(), method, invocation)),
        Ok(CallStep::Call { .. })
    ));
    assert!(!realm.buffers.get(realm.id(next)).unwrap().0.is_detached());
}

/// Shared stores can grow but cannot shrink, detach or pass the
/// ordinary buffer brand check, even when size conversion would fail.
#[test]
fn shared_brand() {
    let mut realm = Realm::new();
    let options = realm.options(4.0);
    let shared = object(realm.construct(true, &[Value::Number(1.0), options]));
    assert_eq!(
        realm.apply(ArrayBufferMethod::Transfer, shared, &[Value::Number(-1.0)]),
        BuiltinStep::Error(ErrorKind::Type)
    );
    let grow = Builtin::SharedArrayBuffer(SharedArrayBufferMethod::Grow);
    for (n, expected) in [
        (3.0, BuiltinStep::Return(Value::Undefined)),
        (2.0, BuiltinStep::Error(ErrorKind::Range)),
    ] {
        assert_eq!(
            realm.invoke(grow, Value::Object(shared), &[Value::Number(n)], None),
            expected
        );
    }
    let copy = object(realm.invoke(
        Builtin::SharedArrayBuffer(SharedArrayBufferMethod::Slice),
        Value::Object(shared),
        &[],
        None,
    ));
    let (shape, bytes) = realm.buffers.get(realm.id(copy)).unwrap();
    assert!(shape.is_shared());
    assert!(shape.is_fixed_length());
    assert_eq!(bytes.len(), 3);
}

/// Copying into a species result charges the staged destination and each
/// copied byte. Exhaustion must preserve both buffers and live charges.
#[test]
fn transactional_copy() {
    for policy in [Policy::default(), Policy::permissive()] {
        for (resource, required) in [(Resource::MemoryBytes, 4), (Resource::Fuel, 7)] {
            for remaining in [0, required - 1, required] {
                let limit = 10_000_000;
                let mut policy = policy.clone();
                policy.set(resource, Limit::Finite(limit));
                let mut realm = Realm::with_policy(&policy);
                let from = object(realm.construct(false, &[Value::Number(3.0)]));
                let to = object(realm.construct(false, &[Value::Number(4.0)]));
                let (from, to) = (realm.id(from), realm.id(to));
                realm
                    .buffers
                    .get_mut(&Local, &mut realm.budget, from)
                    .unwrap()
                    .1
                    .copy_from_slice(&[9, 8, 7]);
                realm
                    .buffers
                    .get_mut(&Local, &mut realm.budget, to)
                    .unwrap()
                    .1
                    .fill(1);
                let spent = realm.budget.used(resource);
                realm
                    .budget
                    .charge(&Local, resource, limit - spent - remaining)
                    .unwrap();
                let bytes = realm.budget.used(Resource::MemoryBytes);
                let result = ready(realm.state().copy(from, 0, to, 3));
                if remaining < required {
                    assert_eq!(result, Err(Fault::Exhausted(resource)));
                    assert_eq!(realm.buffers.get(to).unwrap().1, [1, 1, 1, 1]);
                } else {
                    result.unwrap();
                    assert_eq!(realm.buffers.get(to).unwrap().1, [9, 8, 7, 1]);
                }
                assert_eq!(realm.buffers.get(from).unwrap().1, [9, 8, 7]);
                assert_eq!(realm.budget.used(Resource::MemoryBytes), bytes);
            }
        }
    }
}

/// `ToIndex` reports a guest `RangeError` for a negative string. The same
/// operand with depleted fuel preserves a terminal typed fault, and neither
/// diagnostic reveals the operand. Inert property reads must decline getters.
#[test]
fn conversion_failure_sources() {
    use std::error::Error;
    type LocalFault = Fault<<Local as jillclimb_policy::Host>::Error>;

    for mut policy in [Policy::default(), Policy::permissive()] {
        let limit = 10_000_000;
        policy.set(Resource::Fuel, Limit::Finite(limit));
        let mut realm = Realm::with_policy(&policy);
        let buffer = object(realm.construct(false, &[Value::Number(2.0)]));
        assert_eq!(
            realm
                .state()
                .inputs()
                .property(buffer, &b"byteLength".map(u16::from)),
            Err(Fault::Unsupported)
        );
        assert_eq!(
            realm.apply(ArrayBufferMethod::ByteLength, buffer, &[]),
            BuiltinStep::Return(Value::Number(2.0))
        );
        let secret = "-734091";
        ready(
            realm
                .heap
                .reserve(&Local, &mut realm.budget, 1, secret.len()),
        )
        .unwrap();
        let index = Value::String(
            realm
                .heap
                .intern_str(&Local, &mut realm.budget, secret)
                .unwrap(),
        );
        let before = realm.budget.used(Resource::MemoryBytes);
        let error = realm.state().inputs().index(index).unwrap_err();
        assert_eq!(error.to_string(), "RangeError");
        assert_eq!(
            error.source().unwrap().downcast_ref::<ErrorKind>(),
            Some(&ErrorKind::Range)
        );
        assert_eq!(error.completion(), Ok(BuiltinStep::Error(ErrorKind::Range)));

        let left = limit - realm.budget.used(Resource::Fuel);
        realm.budget.charge(&Local, Resource::Fuel, left).unwrap();
        let error = realm.state().inputs().index(index).unwrap_err();
        assert_eq!(error.to_string(), "resource exhausted: Fuel");
        assert_eq!(
            error.source().unwrap().downcast_ref::<LocalFault>(),
            Some(&Fault::Exhausted(Resource::Fuel))
        );
        assert_eq!(error.completion(), Err(Fault::Exhausted(Resource::Fuel)));
        assert_eq!(realm.budget.used(Resource::MemoryBytes), before);
    }
}

/// Rolling back an outer batch must never discard the only wrapper for
/// bytes transferred from a detached source.
#[test]
fn transfer_requires_published_heap() {
    let mut realm = Realm::new();
    let source = object(realm.construct(false, &[Value::Number(2.0)]));
    let id = realm.id(source);
    let bytes = [0x80, 0xff];
    realm
        .buffers
        .get_mut(&Local, &mut realm.budget, id)
        .unwrap()
        .1
        .copy_from_slice(&bytes);
    let memory = realm.budget.used(Resource::MemoryBytes);
    let count = realm.buffers.count();
    let result = {
        let mut batch = realm.heap.batch();
        let mut state = State {
            host: &Local,
            budget: &mut realm.budget,
            heap: &mut batch,
            buffers: &mut realm.buffers,
        };
        ready(begin(
            &mut state,
            Builtin::ArrayBuffer(ArrayBufferMethod::Transfer),
            Call {
                receiver: Value::Object(source),
                new_target: None,
                args: &[],
            },
        ))
    };
    assert_eq!(realm.buffers.get(id).unwrap().1, bytes);
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert_eq!(realm.buffers.count(), count);
    assert_eq!(realm.budget.used(Resource::MemoryBytes), memory);
    let target = object(realm.apply(ArrayBufferMethod::Transfer, source, &[]));
    assert_eq!(realm.buffers.get(realm.id(target)).unwrap().1, bytes);
}

/// Size conversion must not detach a peer's equal-numbered backing block.
#[test]
fn transfer_keeps_the_issuing_heap() {
    let mut owner = Realm::new();
    let mut peer = Realm::new();
    let source = object(owner.construct(false, &[Value::Number(2.0)]));
    assert_eq!(object(peer.construct(false, &[Value::Number(2.0)])), source);
    let id = owner.id(source);
    assert_eq!(peer.id(source), id);
    owner
        .buffers
        .get_mut(&Local, &mut owner.budget, id)
        .unwrap()
        .1
        .copy_from_slice(&[1, 2]);
    peer.buffers
        .get_mut(&Local, &mut peer.budget, id)
        .unwrap()
        .1
        .copy_from_slice(&[3, 4]);
    let CallStep::Call { resume, .. } = ready(begin(
        &mut owner.state(),
        Builtin::ArrayBuffer(ArrayBufferMethod::Transfer),
        Call {
            receiver: Value::Object(source),
            new_target: None,
            args: &[Value::Object(source)],
        },
    ))
    .unwrap() else {
        panic!("missing size conversion");
    };
    let fuel = peer.budget.used(Resource::Fuel);
    let memory = peer.budget.used(Resource::MemoryBytes);
    for result in [Ok(Value::Number(1.0)), Err(Value::Object(source))] {
        let step = ready(jillclimb_buffer_builtin::resume(
            &mut peer.state(),
            resume,
            result,
        ));
        assert!(matches!(step, Err(Fault::InvalidState)), "{step:?}");
    }
    assert_eq!(peer.budget.used(Resource::Fuel), fuel);
    assert_eq!(peer.budget.used(Resource::MemoryBytes), memory);
    assert_eq!(peer.buffers.get(id).unwrap().1, [3, 4]);
    let fuel = owner.budget.used(Resource::Fuel);
    // Recovering the issuing heap alone cannot authorize a different store.
    let mut mixed = owner.state();
    mixed.buffers = &mut peer.buffers;
    let wrong = ready(jillclimb_buffer_builtin::resume(
        &mut mixed,
        resume,
        Ok(Value::Number(1.0)),
    ));
    assert!(matches!(wrong, Err(Fault::InvalidState)));
    assert_eq!(owner.budget.used(Resource::Fuel), fuel);
    assert_eq!(peer.buffers.get(id).unwrap().1, [3, 4]);
    let CallStep::Complete(done) = ready(jillclimb_buffer_builtin::resume(
        &mut owner.state(),
        resume,
        Ok(Value::Number(1.0)),
    ))
    .unwrap() else {
        panic!("incomplete transfer");
    };
    assert!(owner.buffers.get(id).unwrap().0.is_detached());
    assert_eq!(owner.buffers.get(owner.id(object(done))).unwrap().1, [1]);
}
