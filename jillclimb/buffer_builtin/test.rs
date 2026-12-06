//! `ArrayBuffer` calls over the bootstrapped intrinsics.

#![forbid(unsafe_code)]
#![cfg(test)]

use bootstrap::initialize;
use buffer_builtin::call;
use buffers::{BufferId, Buffers};
use call::{BuiltinStep, Call, ErrorKind};
use heap::{Heap, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::{ArrayBufferMethod, Builtin, Intrinsic, SharedArrayBufferMethod};
use policy::{Budget, Fault, Policy};
use property::Descriptor;
use typed_array::DataView;
use value::{ObjectId, PropertyKey, Value};

struct Realm {
    budget: Budget,
    heap: Heap<Local>,
    buffers: Buffers<Local>,
}

impl Realm {
    fn new() -> Self {
        let mut budget = Budget::new(&Policy::default());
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
        ready(call(
            &Local,
            &mut self.budget,
            &mut self.heap,
            &mut self.buffers,
            method,
            Call {
                receiver,
                new_target: target,
                args,
            },
        ))
        .unwrap()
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
    let (shape, bytes) = realm.buffers.get_mut(id).unwrap();
    bytes.copy_from_slice(&[0xff, 0, 0x80, 3]);
    let view = DataView::new(shape, 1, None).unwrap();
    ready(realm.heap.reserve(&Local, &mut realm.budget, 1, 0)).unwrap();
    let view = realm
        .heap
        .create_object(
            &Local,
            &mut realm.budget,
            ObjectKind::DataView {
                buffer: original,
                view,
            },
            None,
        )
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
        ready(call(
            &Local,
            &mut realm.budget,
            &mut realm.heap,
            &mut realm.buffers,
            method,
            invocation
        )),
        Err(Fault::Unsupported)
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
