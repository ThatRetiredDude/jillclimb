//! Calls through native dispatch using the original realm intrinsics.
#![forbid(unsafe_code)]
#![cfg(test)]

use bigint_store::BigInts;
use bootstrap::initialize;
use buffers::Buffers;
use call::{BuiltinStep, Call, ErrorKind};
use heap::ObjectKind;
use heap_test_host::{Local, ready};
use intrinsic::{Builtin, DataViewMethod, Intrinsic};
use policy::{Budget, Policy};
use typed_array::Buffer;
use value::{ObjectId, Value};
use view_access::Views;
use view_builtin::call;

fn realm(run: impl FnOnce(Views<'_, Local>, Value)) {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let mut buffers = Buffers::new();
    let mut integers = BigInts::new();
    let shape = Buffer::new(16, Some(20)).unwrap();
    let id = ready(buffers.prepare(&Local, &mut budget, shape))
        .unwrap()
        .commit()
        .unwrap();
    ready(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
    let prototype = heap.intrinsic(Intrinsic::ArrayBufferPrototype).unwrap();
    let buffer = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::ArrayBuffer(id),
            Some(prototype),
        )
        .unwrap();
    run(
        Views {
            host: &Local,
            budget: &mut budget,
            heap: &mut heap,
            buffers: &mut buffers,
            integers: &mut integers,
        },
        Value::Object(buffer),
    );
}

fn invoke(
    v: &mut Views<'_, Local>,
    method: Builtin,
    receiver: Value,
    args: &[Value],
    new_target: Option<ObjectId>,
) -> BuiltinStep {
    ready(call(
        v.host,
        v.budget,
        v.heap,
        v.buffers,
        v.integers,
        method,
        Call {
            receiver,
            args,
            new_target,
        },
    ))
    .unwrap()
}

fn construct(v: &mut Views<'_, Local>, args: &[Value]) -> BuiltinStep {
    let constructor = v.heap.intrinsic(Intrinsic::DataView).unwrap();
    invoke(
        v,
        Builtin::DataView(DataViewMethod::Constructor),
        Value::Undefined,
        args,
        Some(constructor),
    )
}

fn data(
    v: &mut Views<'_, Local>,
    method: DataViewMethod,
    receiver: Value,
    args: &[Value],
) -> BuiltinStep {
    invoke(v, Builtin::DataView(method), receiver, args, None)
}

fn returned(step: BuiltinStep) -> Value {
    let BuiltinStep::Return(value) = step else {
        panic!("{step:?}")
    };
    value
}

/// A data view can start at an odd address. Endianness defaults to big
/// endian and uses `ToBoolean` on the final argument.
#[test]
fn data_bytes() {
    use DataViewMethod::{Buffer, ByteLength, ByteOffset, GetUint8, GetUint16, SetUint16};
    realm(|mut v, buffer| {
        let view = returned(construct(
            &mut v,
            &[buffer, Value::Number(3.5), Value::Number(7.0)],
        ));
        let Value::Object(id) = view else { panic!() };
        assert_eq!(
            v.heap.prototype(id).unwrap(),
            Some(v.heap.intrinsic(Intrinsic::DataViewPrototype).unwrap())
        );
        for (m, result) in [
            (Buffer, buffer),
            (ByteOffset, Value::Number(3.0)),
            (ByteLength, Value::Number(7.0)),
        ] {
            assert_eq!(returned(data(&mut v, m, view, &[])), result);
        }
        let n = Value::Number(4660.0);
        assert_eq!(
            returned(data(&mut v, SetUint16, view, &[Value::Null, n])),
            Value::Undefined
        );
        assert_eq!(
            returned(data(&mut v, GetUint8, view, &[])),
            Value::Number(18.0)
        );
        assert_eq!(returned(data(&mut v, GetUint16, view, &[])), n);
        assert_eq!(
            returned(data(&mut v, GetUint16, view, &[Value::Null, buffer])),
            Value::Number(13330.0)
        );
        assert_eq!(
            data(&mut v, SetUint16, view, &[Value::Number(6.0), n]),
            BuiltinStep::Error(ErrorKind::Range)
        );
        assert_eq!(
            returned(data(&mut v, GetUint8, view, &[Value::Number(6.0)])),
            Value::Number(0.0)
        );
    });
}

/// All numeric pairs map to the expected width and preserve exact inputs.
#[test]
fn numeric_methods() {
    use DataViewMethod as D;
    realm(|mut v, buffer| {
        let view = returned(construct(&mut v, &[buffer]));
        for (set, get, value) in [
            (D::SetInt8, D::GetInt8, -121.0),
            (D::SetUint8, D::GetUint8, 251.0),
            (D::SetInt16, D::GetInt16, -32500.0),
            (D::SetUint16, D::GetUint16, 65535.0),
            (D::SetInt32, D::GetInt32, -2_147_483_647.0),
            (D::SetUint32, D::GetUint32, 4_294_967_295.0),
            (D::SetFloat16, D::GetFloat16, 1.25),
            (D::SetFloat32, D::GetFloat32, 1_234_567.0),
            (D::SetFloat64, D::GetFloat64, f64::from_bits(1)),
        ] {
            let value = Value::Number(value);
            returned(data(
                &mut v,
                set,
                view,
                &[Value::Null, value, Value::Boolean(true)],
            ));
            assert_eq!(
                returned(data(
                    &mut v,
                    get,
                    view,
                    &[Value::Null, Value::Boolean(true)]
                )),
                value
            );
        }
        for (set, get, signed) in [
            (D::SetBigInt64, D::GetBigInt64, true),
            (D::SetBigUint64, D::GetBigUint64, false),
        ] {
            let id = ready(v.integers.intern64(&Local, v.budget, u64::MAX, signed)).unwrap();
            let value = Value::BigInt(id);
            returned(data(&mut v, set, view, &[Value::Null, value]));
            assert_eq!(returned(data(&mut v, get, view, &[])), value);
            assert_eq!(
                data(&mut v, set, view, &[Value::Null, Value::Number(1.0)]),
                BuiltinStep::Error(ErrorKind::Type)
            );
        }
    });
}

/// The current getters map out-of-bounds and detached views to positive
/// zero. Element access still throws, after index and value conversion.
#[test]
fn invalidation_order() {
    use DataViewMethod as D;
    realm(|mut v, buffer| {
        let range = BuiltinStep::Error(ErrorKind::Range);
        let wrong = BuiltinStep::Error(ErrorKind::Type);
        let negative = Value::Number(-1.0);
        assert_eq!(construct(&mut v, &[Value::Null, negative]), wrong);
        assert_eq!(data(&mut v, D::Constructor, buffer, &[buffer]), wrong);
        assert_eq!(data(&mut v, D::GetInt32, buffer, &[negative]), wrong);
        let fixed = returned(construct(
            &mut v,
            &[buffer, Value::Number(3.0), Value::Number(13.0)],
        ));
        let tracking = returned(construct(&mut v, &[buffer, Value::Number(3.0)]));
        let backing = v.inputs().buffer(buffer).unwrap();
        ready(v.buffers.resize(
            &Local,
            v.budget,
            backing.id,
            backing.shape.resized(4).unwrap(),
        ))
        .unwrap();
        assert_eq!(
            returned(data(&mut v, D::ByteLength, tracking, &[])),
            Value::Number(1.0)
        );
        assert_eq!(data(&mut v, D::GetInt32, tracking, &[]), range);
        ready(v.heap.reserve(&Local, v.budget, 1, 3)).unwrap();
        let text = Value::String(v.heap.intern_str(&Local, v.budget, "xyz").unwrap());
        for detached in [false, true] {
            if detached {
                v.buffers.detach(&Local, v.budget, backing.id).unwrap();
                assert_eq!(construct(&mut v, &[buffer, negative]), range);
                assert_eq!(construct(&mut v, &[buffer, Value::Null, negative]), wrong);
            }
            for m in [D::ByteLength, D::ByteOffset] {
                let Value::Number(zero) = returned(data(&mut v, m, fixed, &[])) else {
                    panic!()
                };
                assert_eq!(zero.to_bits(), 0);
            }
            assert_eq!(returned(data(&mut v, D::Buffer, fixed, &[])), buffer);
            assert_eq!(data(&mut v, D::GetInt8, fixed, &[]), wrong);
            assert_eq!(data(&mut v, D::GetInt8, fixed, &[negative]), range);
            assert_eq!(
                data(&mut v, D::SetBigUint64, fixed, &[Value::Null, text]),
                BuiltinStep::Error(ErrorKind::Syntax)
            );
        }
    });
}
