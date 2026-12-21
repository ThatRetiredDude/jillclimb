//! Calls through native dispatch using the original realm intrinsics.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bigint_store::BigInts;
use jillclimb_bootstrap::initialize;
use jillclimb_buffers::Buffers;
use jillclimb_call::{BuiltinStep, Call, ErrorKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, DataViewMethod, Intrinsic, Role, TypedArrayMethod};
use jillclimb_policy::{Budget, Policy, Resource};
use jillclimb_property::Partial;
use jillclimb_typed_array::Buffer;
use jillclimb_value::{ObjectId, PropertyKey, Value};
use jillclimb_view_access::Views;
use jillclimb_view_builtin::call;

fn realm(run: impl FnOnce(Views<'_, Local>, Value)) {
    with_buffer(Buffer::new(16, Some(20)).unwrap(), run);
}

fn with_buffer(shape: Buffer, run: impl FnOnce(Views<'_, Local>, Value)) {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    let mut buffers = Buffers::new();
    let mut integers = BigInts::new();
    ready(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
    let prototype = heap.intrinsic(Intrinsic::ArrayBufferPrototype).unwrap();
    let prepared = ready(buffers.prepare(&Local, &mut budget, shape)).unwrap();
    let buffer = ready(heap.publish_buffer(prepared.ready(), Some(prototype), None)).unwrap();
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

fn concrete(v: &mut Views<'_, Local>, method: TypedArrayMethod, args: &[Value]) -> BuiltinStep {
    let method = Builtin::TypedArray(method);
    let Role::Constructor { function, .. } = method.definition().role else {
        panic!()
    };
    let target = v.heap.intrinsic(function).unwrap();
    invoke(v, method, Value::Undefined, args, Some(target))
}

fn typed(
    v: &mut Views<'_, Local>,
    method: TypedArrayMethod,
    receiver: Value,
    args: &[Value],
) -> BuiltinStep {
    invoke(v, Builtin::TypedArray(method), receiver, args, None)
}

fn array(v: &mut Views<'_, Local>, elements: &[Value]) -> Value {
    let (slots, units) = jillclimb_array_like::list_capacity(elements.len()).unwrap();
    ready(v.heap.reserve(&Local, v.budget, slots, units)).unwrap();
    Value::Object(
        jillclimb_array_like::array_from_list(&Local, v.budget, v.heap, elements).unwrap(),
    )
}

/// Data and byte view writes reject a sealed backing before offset
/// coercion and even when an empty codec input would write no bytes.
#[test]
fn immutable_inputs() {
    use DataViewMethod as D;
    use TypedArrayMethod as T;
    with_buffer(Buffer::immutable(8).unwrap(), |mut v, buffer| {
        let d = returned(construct(&mut v, &[buffer]));
        let t = returned(concrete(&mut v, T::Uint8Array, &[buffer]));
        let type_error = BuiltinStep::Error(ErrorKind::Type);
        for method in [
            D::SetUint8,
            D::SetInt8,
            D::SetUint16,
            D::SetInt16,
            D::SetUint32,
            D::SetInt32,
            D::SetBigInt64,
            D::SetBigUint64,
            D::SetFloat16,
            D::SetFloat32,
            D::SetFloat64,
        ] {
            assert_eq!(data(&mut v, method, d, &[Value::Number(-1.0)]), type_error);
        }
        ready(v.heap.reserve(&Local, v.budget, 1, 0)).unwrap();
        let empty = Value::String(v.heap.intern_str(&Local, v.budget, "").unwrap());
        for method in [T::SetFromHex, T::SetFromBase64] {
            assert_eq!(typed(&mut v, method, t, &[empty]), type_error);
        }
        assert_eq!(
            returned(data(&mut v, D::GetUint8, d, &[])),
            Value::Number(0.0)
        );
    });
}

/// Every concrete constructor uses its own prototype, element width and tag.
#[test]
fn all_constructors() {
    use TypedArrayMethod as T;
    realm(|mut v, buffer| {
        let type_error = BuiltinStep::Error(ErrorKind::Type);
        assert_eq!(concrete(&mut v, T::Constructor, &[]), type_error);
        assert_eq!(
            returned(typed(&mut v, T::ToStringTag, buffer, &[])),
            Value::Undefined
        );
        for (method, width) in [
            (T::Int8Array, 1),
            (T::Uint8Array, 1),
            (T::Uint8ClampedArray, 1),
            (T::Int16Array, 2),
            (T::Uint16Array, 2),
            (T::Int32Array, 4),
            (T::Uint32Array, 4),
            (T::BigInt64Array, 8),
            (T::BigUint64Array, 8),
            (T::Float16Array, 2),
            (T::Float32Array, 4),
            (T::Float64Array, 8),
        ] {
            assert_eq!(typed(&mut v, method, Value::Undefined, &[]), type_error);
            let receiver = returned(concrete(&mut v, method, &[Value::Number(3.5)]));
            let Value::Object(id) = receiver else {
                panic!()
            };
            let definition = Builtin::TypedArray(method).definition();
            let Role::Constructor { prototype, .. } = definition.role else {
                panic!()
            };
            assert_eq!(
                v.heap.prototype(id).unwrap(),
                Some(v.heap.intrinsic(prototype).unwrap())
            );
            let Value::String(name) = returned(typed(&mut v, T::ToStringTag, receiver, &[])) else {
                panic!()
            };
            assert_eq!(
                v.heap.string(name).unwrap(),
                definition.name.encode_utf16().collect::<Vec<_>>()
            );
            assert_eq!(
                returned(typed(&mut v, T::Length, receiver, &[])),
                Value::Number(3.0)
            );
            assert_eq!(
                returned(typed(&mut v, T::ByteLength, receiver, &[])),
                Value::Number(f64::from(3 * width))
            );
            assert_eq!(
                returned(typed(&mut v, T::At, receiver, &[Value::Number(3.0)])),
                Value::Undefined
            );
        }
    });
}

/// Constructing from a buffer shares bytes while typed construction copies
/// just the source interval, including arbitrary floating-point payloads.
#[test]
fn sharing_and_copying() {
    use TypedArrayMethod as T;
    realm(|mut v, buffer| {
        let range = BuiltinStep::Error(ErrorKind::Range);
        let type_error = BuiltinStep::Error(ErrorKind::Type);
        let source = returned(concrete(
            &mut v,
            T::Float32Array,
            &[buffer, Value::Number(4.0)],
        ));
        let backing = v.inputs().buffer(buffer).unwrap();
        v.buffers.get_mut(v.host, v.budget, backing.id).unwrap().1[4..8]
            .copy_from_slice(&0xffa5_872cu32.to_le_bytes());
        assert_eq!(returned(typed(&mut v, T::Buffer, source, &[])), buffer);
        assert_eq!(
            returned(typed(&mut v, T::ByteOffset, source, &[])),
            Value::Number(4.0)
        );
        let copy = returned(concrete(&mut v, T::Float32Array, &[source]));
        let other = returned(typed(&mut v, T::Buffer, copy, &[]));
        assert_ne!(other, buffer);
        let saved = v.inputs().buffer(other).unwrap();
        let raw = v.buffers.get(saved.id).unwrap().1;
        assert_eq!(raw.len(), 12);
        assert_eq!(raw[..4], 0xffa5_872cu32.to_le_bytes());
        let unsigned = returned(concrete(&mut v, T::Uint8Array, &[source]));
        assert_eq!(
            returned(typed(&mut v, T::At, unsigned, &[])),
            Value::Number(0.0)
        );
        assert_eq!(concrete(&mut v, T::BigUint64Array, &[unsigned]), type_error);
        assert_eq!(
            concrete(&mut v, T::Int32Array, &[buffer, Value::Number(1.0)]),
            range
        );
        ready(v.buffers.resize(
            &Local,
            v.budget,
            backing.id,
            backing.shape.resized(3).unwrap(),
        ))
        .unwrap();
        assert_eq!(
            returned(typed(&mut v, T::ByteOffset, source, &[])),
            Value::Number(0.0)
        );
        assert_eq!(typed(&mut v, T::At, source, &[]), type_error);
        assert_eq!(
            returned(typed(&mut v, T::Length, copy, &[])),
            Value::Number(3.0)
        );
        v.buffers.detach(&Local, v.budget, backing.id).unwrap();
        assert_eq!(
            concrete(
                &mut v,
                T::Uint8Array,
                &[buffer, Value::Null, Value::Number(-1.0)]
            ),
            range
        );
        assert_eq!(concrete(&mut v, T::Uint8Array, &[buffer]), type_error);
    });
}

/// Factories honor the iterator protocol and discard every staged element
/// if a later conversion fails.
#[test]
fn factories() {
    use TypedArrayMethod as T;
    realm(|mut v, _| {
        let type_error = BuiltinStep::Error(ErrorKind::Type);
        let ctor = Value::Object(v.heap.intrinsic(Intrinsic::Uint8ClampedArray).unwrap());
        let inputs = [
            Value::Number(-1.0),
            Value::Number(256.5),
            Value::Number(3.5),
        ];
        let source = array(&mut v, &inputs);
        for view in [
            returned(concrete(&mut v, T::Uint8ClampedArray, &[source])),
            returned(typed(&mut v, T::From, ctor, &[source])),
            returned(typed(&mut v, T::Of, ctor, &inputs)),
        ] {
            for (index, value) in [(0.0, 0.0), (1.0, 255.0), (-1.0, 4.0)] {
                assert_eq!(
                    returned(typed(&mut v, T::At, view, &[Value::Number(index)])),
                    Value::Number(value)
                );
            }
        }
        let big = Value::Object(v.heap.intrinsic(Intrinsic::BigInt64Array).unwrap());
        let before = v.budget.used(Resource::MemoryBytes);
        assert_eq!(
            typed(&mut v, T::Of, big, &[Value::Boolean(true), Value::Null]),
            type_error
        );
        assert_eq!(v.budget.used(Resource::MemoryBytes), before);
        assert_eq!(
            typed(&mut v, T::From, ctor, &[source, Value::Null]),
            type_error
        );
        let iterator = v.heap.intrinsic(Intrinsic::ArrayIteratorPrototype).unwrap();
        let next = v
            .heap
            .find(&Local, v.budget, &b"next".map(u16::from))
            .unwrap()
            .unwrap();
        assert!(
            v.heap
                .define(
                    &Local,
                    v.budget,
                    iterator,
                    PropertyKey::String(next),
                    Partial::value(Value::Null)
                )
                .unwrap()
        );
        assert_eq!(typed(&mut v, T::From, ctor, &[source]), type_error);
        assert_eq!(concrete(&mut v, T::Int8Array, &[source]), type_error);
    });
}

/// Slices are independent copies while subarrays share bytes. Omission
/// of the end tracks regrowth only for a tracking source.
#[test]
fn slices_and_subarrays() {
    use TypedArrayMethod as T;
    realm(|mut v, buffer| {
        let backing = v.inputs().buffer(buffer).unwrap();
        let source = returned(concrete(
            &mut v,
            T::Uint16Array,
            &[buffer, Value::Number(2.0)],
        ));
        let args = [Value::Number(1.0), Value::Number(3.0)];
        let slice = returned(typed(&mut v, T::Slice, source, &args));
        let fixed = returned(typed(&mut v, T::Subarray, source, &args));
        let tracking = returned(typed(&mut v, T::Subarray, source, &args[..1]));
        assert_eq!(returned(typed(&mut v, T::Buffer, tracking, &[])), buffer);
        assert_ne!(returned(typed(&mut v, T::Buffer, slice, &[])), buffer);
        v.buffers.get_mut(v.host, v.budget, backing.id).unwrap().1[4] = 31;
        assert_eq!(
            returned(typed(&mut v, T::At, fixed, &[])),
            Value::Number(31.0)
        );
        assert_eq!(
            returned(typed(&mut v, T::At, slice, &[])),
            Value::Number(0.0)
        );
        ready(v.buffers.resize(
            &Local,
            v.budget,
            backing.id,
            backing.shape.resized(20).unwrap(),
        ))
        .unwrap();
        assert_eq!(
            returned(typed(&mut v, T::Length, fixed, &[])),
            Value::Number(2.0)
        );
        assert_eq!(
            returned(typed(&mut v, T::Length, tracking, &[])),
            Value::Number(8.0)
        );
        ready(v.buffers.resize(
            &Local,
            v.budget,
            backing.id,
            backing.shape.resized(4).unwrap(),
        ))
        .unwrap();
        assert_eq!(
            typed(&mut v, T::Slice, fixed, &[]),
            BuiltinStep::Error(ErrorKind::Type)
        );
        let empty = returned(typed(&mut v, T::Subarray, fixed, &[]));
        assert_eq!(
            returned(typed(&mut v, T::ByteOffset, empty, &[])),
            Value::Number(4.0)
        );
        assert_eq!(
            returned(typed(&mut v, T::Length, empty, &[])),
            Value::Number(0.0)
        );
    });
}

/// Change-by-copy methods ignore species, and with converts the replacement
/// before rejecting an invalid index.
#[test]
fn replacement_and_reversal() {
    use TypedArrayMethod as T;
    realm(|mut v, _| {
        let array = array(&mut v, &[Value::Number(3.0), Value::Number(5.0)]);
        let source = returned(concrete(&mut v, T::Int8Array, &[array]));
        let Value::Object(id) = source else { panic!() };
        ready(v.heap.reserve(&Local, v.budget, 1, 0)).unwrap();
        let key = PropertyKey::String(
            v.heap
                .find(&Local, v.budget, &b"constructor".map(u16::from))
                .unwrap()
                .unwrap(),
        );
        assert!(
            v.heap
                .define(&Local, v.budget, id, key, Partial::value(Value::Null))
                .unwrap()
        );
        assert_eq!(
            typed(&mut v, T::Slice, source, &[]),
            BuiltinStep::Error(ErrorKind::Type)
        );
        let reversed = returned(typed(&mut v, T::ToReversed, source, &[]));
        let replaced = returned(typed(
            &mut v,
            T::With,
            source,
            &[Value::Number(-1.0), Value::Number(129.0)],
        ));
        for (receiver, first, last) in [
            (source, 3.0, 5.0),
            (reversed, 5.0, 3.0),
            (replaced, 3.0, -127.0),
        ] {
            assert_eq!(
                returned(typed(&mut v, T::At, receiver, &[])),
                Value::Number(first)
            );
            assert_eq!(
                returned(typed(&mut v, T::At, receiver, &[Value::Number(-1.0)])),
                Value::Number(last)
            );
        }
        let empty = returned(concrete(&mut v, T::BigInt64Array, &[]));
        assert_eq!(
            typed(&mut v, T::With, empty, &[]),
            BuiltinStep::Error(ErrorKind::Type)
        );
        assert_eq!(
            typed(&mut v, T::With, empty, &[Value::Null, Value::Boolean(true)]),
            BuiltinStep::Error(ErrorKind::Range)
        );
    });
}

/// Search uses the original operand without narrowing. Reverse search
/// distinguishes omitted and explicit undefined, and only includes finds NaN.
#[test]
fn searches() {
    use TypedArrayMethod as T;
    realm(|mut v, _| {
        let n = Value::Number(f64::NAN);
        let zero = Value::Number(0.0);
        let list = array(&mut v, &[Value::Number(-0.0), n, zero]);
        let source = returned(concrete(&mut v, T::Float32Array, &[list]));
        for (method, args, expected) in [
            (T::Includes, vec![n], Value::Boolean(true)),
            (T::IndexOf, vec![n], Value::Number(-1.0)),
            (
                T::IndexOf,
                vec![zero, Value::Number(-1.0)],
                Value::Number(2.0),
            ),
            (T::LastIndexOf, vec![zero], Value::Number(2.0)),
            (T::LastIndexOf, vec![zero, Value::Undefined], zero),
            (
                T::Includes,
                vec![zero, Value::Number(f64::INFINITY)],
                Value::Boolean(false),
            ),
        ] {
            assert_eq!(returned(typed(&mut v, method, source, &args)), expected);
        }
        let positive =
            Value::BigInt(ready(v.integers.intern64(&Local, v.budget, u64::MAX, false)).unwrap());
        let negative =
            Value::BigInt(ready(v.integers.intern64(&Local, v.budget, u64::MAX, true)).unwrap());
        let ctor = Value::Object(v.heap.intrinsic(Intrinsic::BigInt64Array).unwrap());
        let signed = returned(typed(&mut v, T::Of, ctor, &[positive]));
        for (wanted, expected) in [
            (negative, true),
            (positive, false),
            (Value::Number(-1.0), false),
        ] {
            assert_eq!(
                returned(typed(&mut v, T::Includes, signed, &[wanted])),
                Value::Boolean(expected)
            );
        }
    });
}

/// Overlapping `set` reads stable input even when destination widening
/// overwrites the source bytes. `copyWithin` handles both directions.
#[test]
fn overlapping_ranges() {
    use TypedArrayMethod as T;
    realm(|mut v, buffer| {
        let n = Value::Number;
        let src = returned(concrete(&mut v, T::Uint8Array, &[buffer, n(1.0), n(3.0)]));
        let dst = returned(concrete(&mut v, T::Uint16Array, &[buffer, n(0.0), n(5.0)]));
        let backing = v.inputs().buffer(buffer).unwrap().id;
        v.buffers.get_mut(v.host, v.budget, backing).unwrap().1[1..4]
            .copy_from_slice(&[22, 33, 44]);
        assert_eq!(
            returned(typed(&mut v, T::Set, dst, &[src, n(1.0)])),
            Value::Undefined
        );
        assert_eq!(
            &v.buffers.get(backing).unwrap().1[..8],
            &[0, 22, 22, 0, 33, 0, 44, 0]
        );
        let sub = returned(concrete(&mut v, T::Uint16Array, &[buffer, n(2.0), n(3.0)]));
        returned(typed(&mut v, T::Set, dst, &[sub, n(2.0)]));
        assert_eq!(
            &v.buffers.get(backing).unwrap().1[2..10],
            &[22, 0, 22, 0, 33, 0, 44, 0]
        );
        for (args, expected) in [
            ([0.0, -3.0, 5.0], [22, 33, 44, 33, 44]),
            ([1.0, 0.0, 9.0], [22, 22, 33, 44, 33]),
        ] {
            assert_eq!(
                returned(typed(&mut v, T::CopyWithin, dst, &args.map(n))),
                dst
            );
            for (index, value) in (0..5).zip(expected) {
                assert_eq!(
                    returned(typed(&mut v, T::At, dst, &[n(f64::from(index))])),
                    n(f64::from(value))
                );
            }
        }
    });
}

/// Raw range copies preserve NaN payloads and negative zero. Reversal
/// leaves the center element's bytes intact for an odd length.
#[test]
fn raw_range_copies() {
    use TypedArrayMethod as T;
    realm(|mut v, buffer| {
        let n = Value::Number;
        let data = returned(concrete(&mut v, T::Float32Array, &[buffer, n(0.0), n(3.0)]));
        let backing = v.inputs().buffer(buffer).unwrap().id;
        let nan = 0xffa5_872cu32.to_le_bytes();
        let minus_zero = (-0.0_f32).to_le_bytes();
        v.buffers.get_mut(v.host, v.budget, backing).unwrap().1[4..8].copy_from_slice(&nan);
        v.buffers.get_mut(v.host, v.budget, backing).unwrap().1[8..12].copy_from_slice(&minus_zero);
        assert_eq!(returned(typed(&mut v, T::Reverse, data, &[])), data);
        assert_eq!(v.buffers.get(backing).unwrap().1[..4], minus_zero);
        assert_eq!(v.buffers.get(backing).unwrap().1[4..8], nan);
        returned(typed(&mut v, T::CopyWithin, data, &[n(2.0), n(1.0)]));
        assert_eq!(v.buffers.get(backing).unwrap().1[8..12], nan);
    });
}

/// Guest conversion failures on array-like input expose the completed
/// prefix. Invalid offsets and target types preserve error ordering.
#[test]
fn partial_guest_writes() {
    use TypedArrayMethod as T;
    realm(|mut v, buffer| {
        let n = Value::Number;
        let type_error = BuiltinStep::Error(ErrorKind::Type);
        let range_error = BuiltinStep::Error(ErrorKind::Range);
        let target = returned(concrete(&mut v, T::BigInt64Array, &[buffer]));
        let backing = v.inputs().buffer(buffer).unwrap().id;
        let list = array(&mut v, &[Value::Boolean(true), Value::Null]);
        assert_eq!(typed(&mut v, T::Set, target, &[list]), type_error);
        assert_eq!(v.buffers.get(backing).unwrap().1[..8], 1_u64.to_le_bytes());
        assert_eq!(v.buffers.get(backing).unwrap().1[8..], 0_u64.to_le_bytes());
        assert_eq!(
            typed(&mut v, T::Fill, target, &[n(0.0), n(1.0), n(0.0)]),
            type_error
        );
        assert_eq!(
            typed(&mut v, T::Set, target, &[Value::Null, n(f64::INFINITY)]),
            type_error
        );
        assert_eq!(
            typed(&mut v, T::Set, target, &[Value::Null, n(-1.0)]),
            range_error
        );
        let dst = returned(concrete(
            &mut v,
            T::Uint8ClampedArray,
            &[buffer, n(0.0), n(4.0)],
        ));
        assert_eq!(typed(&mut v, T::Set, target, &[dst]), range_error);
        assert_eq!(typed(&mut v, T::Set, dst, &[target]), type_error);
        let text = v.heap.intern_str(&Local, v.budget, "37").unwrap();
        returned(typed(&mut v, T::Set, dst, &[Value::String(text)]));
        assert_eq!(
            returned(typed(&mut v, T::Fill, dst, &[n(3.5), n(-2.1), n(8.0)])),
            dst
        );
        assert_eq!(v.buffers.get(backing).unwrap().1[..4], [3, 7, 4, 4]);
    });
}

/// Inert iteration uses the element values, including when changing
/// width. An empty iterator has no content to convert.
#[test]
fn typed_factory_values() {
    use TypedArrayMethod as T;
    realm(|mut v, _| {
        let to = Value::Object(v.heap.intrinsic(Intrinsic::Uint8Array).unwrap());
        let values = array(&mut v, &[Value::Number(-1.0), Value::Number(257.0)]);
        let source = returned(concrete(&mut v, T::Int16Array, &[values]));
        let dest = returned(typed(&mut v, T::From, to, &[source]));
        for (k, expected) in [(0.0, 255.0), (1.0, 1.0)] {
            assert_eq!(
                returned(typed(&mut v, T::At, dest, &[Value::Number(k)])),
                Value::Number(expected)
            );
        }
        let empty = returned(concrete(&mut v, T::BigInt64Array, &[]));
        let dest = returned(typed(&mut v, T::From, to, &[empty]));
        assert_eq!(
            returned(typed(&mut v, T::Length, dest, &[])),
            Value::Number(0.0)
        );
        let big = returned(concrete(&mut v, T::BigInt64Array, &[Value::Number(1.0)]));
        let before = v.budget.used(Resource::MemoryBytes);
        assert_eq!(
            typed(&mut v, T::From, to, &[big]),
            BuiltinStep::Error(ErrorKind::Type)
        );
        assert_eq!(v.budget.used(Resource::MemoryBytes), before);
    });
}

/// A direct caller has no guest stack. Distinguish definite type
/// errors from requests that need a mapper, constructor or iterator
/// callback, without reserving a destination in either case.
#[test]
fn inert_factory_refusals() {
    use jillclimb_intrinsic::WellKnownSymbol;
    use jillclimb_policy::Fault;
    use jillclimb_property::Change;

    realm(|mut v, _| {
        let to = Value::Object(v.heap.intrinsic(Intrinsic::Uint8Array).unwrap());
        let other = v.heap.intrinsic(Intrinsic::Array).unwrap();
        let source = array(&mut v, &[Value::Number(1.0)]);
        let from = |v: &mut Views<'_, Local>, receiver, args: &[Value]| {
            let before = v.budget.used(Resource::MemoryBytes);
            let result = ready(call(
                v.host,
                v.budget,
                v.heap,
                v.buffers,
                v.integers,
                Builtin::TypedArray(TypedArrayMethod::From),
                Call {
                    receiver,
                    args,
                    new_target: None,
                },
            ));
            assert_eq!(v.budget.used(Resource::MemoryBytes), before);
            result
        };
        let type_error = Ok(BuiltinStep::Error(ErrorKind::Type));
        let unsupported = Err(Fault::Unsupported);
        for receiver in [Value::Null, source] {
            assert_eq!(from(&mut v, receiver, &[source]), type_error);
        }
        assert_eq!(from(&mut v, to, &[Value::Undefined]), type_error);
        assert_eq!(from(&mut v, to, &[Value::Number(5.0)]), unsupported);
        assert_eq!(from(&mut v, Value::Object(other), &[source]), unsupported);
        assert_eq!(
            from(&mut v, to, &[source, Value::Object(other)]),
            unsupported
        );

        let define = |v: &mut Views<'_, Local>, owner, key, desc| {
            assert!(v.heap.define(&Local, v.budget, owner, key, desc).unwrap());
        };
        let iter = v.heap.intrinsic(Intrinsic::ArrayIteratorPrototype).unwrap();
        let name = b"next".map(u16::from);
        let next = PropertyKey::String(v.heap.find(&Local, v.budget, &name).unwrap().unwrap());
        let saved = v.inputs().property(iter, &name).unwrap();
        for (method, expected) in [(source, &type_error), (Value::Object(other), &unsupported)] {
            define(&mut v, iter, next, Partial::value(method));
            assert_eq!(&from(&mut v, to, &[source]), expected);
        }
        define(&mut v, iter, next, Partial::value(saved));

        let array = v.heap.intrinsic(Intrinsic::ArrayPrototype).unwrap();
        let typed = v.heap.intrinsic(Intrinsic::TypedArrayPrototype).unwrap();
        let key = PropertyKey::Symbol(v.heap.well_known(WellKnownSymbol::Iterator).unwrap());
        let typed_values = v
            .inputs()
            .property(typed, &b"values".map(u16::from))
            .unwrap();
        // The typed values method is callable but requires a branded view.
        for method in [Value::Number(1.0), source, typed_values] {
            define(&mut v, array, key, Partial::value(method));
            assert_eq!(from(&mut v, to, &[source]), type_error);
        }
        for descriptor in [
            Partial::value(Value::Object(other)),
            Partial {
                change: Change::Getter(Some(other)),
                ..Partial::default()
            },
        ] {
            define(&mut v, array, key, descriptor);
            assert_eq!(from(&mut v, to, &[source]), unsupported);
        }
    });
}

/// A checked destination cannot authorize a sorted prefix on another heap.
#[test]
fn prefix_keeps_its_destination() {
    use jillclimb_buffer_builtin::Failure;
    use jillclimb_policy::Fault;
    use jillclimb_typed_index::Index;
    use jillclimb_typed_write::{Target, Update};

    realm(|mut source, buffer| {
        let Value::Object(id) = returned(concrete(
            &mut source,
            TypedArrayMethod::Uint8Array,
            &[buffer],
        )) else {
            panic!("expected byte view")
        };
        let (target, _) = Target::new(&mut source, id).unwrap().unwrap();
        // Reject even an empty replacement before a comparator reply
        // can move scratch values on the strength of this identity.
        let mut empty = Buffers::new();
        core::mem::swap(source.buffers, &mut empty);
        assert!(matches!(target.id(&source), Err(Fault::InvalidState)));
        core::mem::swap(source.buffers, &mut empty);
        let values = [Value::Number(17.0)];
        let update = Update::Prefix(target, &values);
        realm(|mut other, buffer| {
            assert_eq!(
                returned(concrete(
                    &mut other,
                    TypedArrayMethod::Uint8Array,
                    &[buffer]
                )),
                Value::Object(id)
            );
            // Keeping the original heap while exchanging only the backing
            // store must not redirect the write to a same-numbered block.
            core::mem::swap(source.buffers, other.buffers);
            let fuel = source.budget.used(Resource::Fuel);
            let result = ready(Update::Prefix(target, &values).finish(&mut source));
            let shape = source.inputs().buffer(buffer);
            core::mem::swap(source.buffers, other.buffers);
            assert_eq!(
                ready(other.get(id, Index::At(0))).unwrap(),
                Some(Value::Number(0.0))
            );
            assert!(matches!(result, Err(Failure::Fault(Fault::InvalidState))));
            assert!(matches!(shape, Err(Failure::Fault(Fault::InvalidState))));
            assert_eq!(source.budget.used(Resource::Fuel), fuel);

            let fuel = other.budget.used(Resource::Fuel);
            let memory = other.budget.used(Resource::MemoryBytes);
            let result = ready(update.finish(&mut other));
            let charged = other.budget.used(Resource::Fuel);
            assert_eq!(
                ready(other.get(id, Index::At(0))).unwrap(),
                Some(Value::Number(0.0))
            );
            assert!(matches!(result, Err(Failure::Fault(Fault::InvalidState))));
            assert_eq!(charged, fuel);
            assert_eq!(other.budget.used(Resource::MemoryBytes), memory);
        });
        let update = Update::Prefix(target, &values);
        assert_eq!(
            ready(update.finish(&mut source)).ok(),
            Some(Value::Object(id))
        );
        assert_eq!(
            ready(source.get(id, Index::At(0))).unwrap(),
            Some(values[0])
        );
    });
}

/// A fixed-length view that loses its last element accepts no sorted prefix.
#[test]
fn pending_prefix_uses_current_bounds() {
    use jillclimb_typed_write::{Target, Update};

    realm(|mut source, buffer| {
        let args = [buffer, Value::Number(0.0), Value::Number(8.0)];
        let Value::Object(id) =
            returned(concrete(&mut source, TypedArrayMethod::Uint8Array, &args))
        else {
            panic!("expected byte view")
        };
        let (target, _) = Target::new(&mut source, id).unwrap().unwrap();
        let values = [Value::Number(17.0)];
        let update = Update::Prefix(target, &values);
        let backing = source.inputs().buffer(buffer).unwrap();
        ready(source.buffers.resize(
            &Local,
            source.budget,
            backing.id,
            backing.shape.resized(3).unwrap(),
        ))
        .unwrap();
        let result = ready(update.finish(&mut source));
        assert_eq!(source.buffers.get(backing.id).unwrap().1[0], 0);
        assert_eq!(result.ok(), Some(Value::Object(id)));
    });
}

/// `DataView` index conversion may grow the integer table but may not
/// substitute a different value at the same index on the same payer.
#[test]
fn data_setter_keeps_its_integer_table() {
    realm(|mut v, buffer| {
        let receiver = returned(construct(&mut v, &[buffer]));
        let n = ready(v.integers.intern64(v.host, v.budget, 7, true)).unwrap();
        let setter = jillclimb_data_access::Setter::new(
            &mut v,
            Call {
                receiver,
                new_target: None,
                args: &[],
            },
            jillclimb_binary::ElementType::BigInt64,
        )
        .unwrap();
        let mut other = BigInts::new();
        let rival = ready(other.intern64(v.host, v.budget, 19, true)).unwrap();
        assert_eq!(n.index(), rival.index());
        assert_ne!(n, rival);
        std::mem::swap(v.integers, &mut other);
        let fuel = v.budget.used(Resource::Fuel);
        let refused = setter.set(&mut v, 0, Value::BigInt(n));
        let id = v.buffers.id_at(0).unwrap();
        assert_eq!(v.buffers.get(id).unwrap().1, [0; 16]);
        assert_eq!(v.budget.used(Resource::Fuel), fuel);
        assert!(matches!(
            refused,
            Err(jillclimb_buffer_builtin::Failure::Fault(
                jillclimb_policy::Fault::InvalidState
            ))
        ));
        std::mem::swap(v.integers, &mut other);
        setter.set(&mut v, 0, Value::BigInt(n)).unwrap();
        assert_eq!(&v.buffers.get(id).unwrap().1[..8], &7_u64.to_be_bytes());
    });
}

/// Offset and value callbacks both reject a misplaced `BigInt` reply
/// before charging fuel. Either continuation can retry on its own table.
#[test]
fn data_conversion_keeps_its_integer_table() {
    use jillclimb_call::CallStep;
    use jillclimb_data_builtin::{begin, resume};

    realm(|mut v, buffer| {
        let receiver = returned(construct(&mut v, &[buffer]));
        let id = ready(v.integers.intern64(v.host, v.budget, 7, true)).unwrap();
        let mut other = BigInts::new();
        let rival = ready(other.intern64(v.host, v.budget, 19, true)).unwrap();
        assert_eq!(id.index(), rival.index());
        assert_ne!(id, rival);
        let n = Value::BigInt(id);
        for (args, reply) in [
            ([buffer, n], Value::Number(0.0)),
            ([Value::Null, buffer], n),
        ] {
            let call = Call {
                receiver,
                new_target: None,
                args: &args,
            };
            let step = ready(begin(&mut v, DataViewMethod::SetBigInt64, call)).unwrap();
            let CallStep::Call { resume: next, .. } = step else {
                panic!("expected coercion")
            };
            std::mem::swap(v.integers, &mut other);
            let fuel = v.budget.used(Resource::Fuel);
            assert!(matches!(
                ready(resume(&mut v, next, Ok(reply))),
                Err(jillclimb_policy::Fault::InvalidState)
            ));
            assert_eq!(v.budget.used(Resource::Fuel), fuel);
            std::mem::swap(v.integers, &mut other);
            assert!(matches!(
                ready(resume(&mut v, next, Ok(reply))).unwrap(),
                CallStep::Complete(BuiltinStep::Return(Value::Undefined))
            ));
            assert_eq!(
                returned(data(&mut v, DataViewMethod::GetBigInt64, receiver, &[])),
                n
            );
        }
    });
}

/// A saved `BigInt` prefix cannot resolve its indices on an equal-sized
/// replacement table, even when both retained tables share one payer.
#[test]
fn prefix_integer_owner() {
    use jillclimb_typed_write::{Target, Update};

    realm(|mut v, buffer| {
        let Value::Object(object) =
            returned(concrete(&mut v, TypedArrayMethod::BigInt64Array, &[buffer]))
        else {
            panic!("expected integer view")
        };
        let (target, indexed) = Target::new(&mut v, object).unwrap().unwrap();
        let n = ready(v.integers.intern64(v.host, v.budget, 7, true)).unwrap();
        let mut peer = BigInts::new();
        let rival = ready(peer.intern64(v.host, v.budget, 19, true)).unwrap();
        assert_eq!(n.index(), rival.index());
        assert_ne!(n, rival);
        let values = [Value::BigInt(n)];
        core::mem::swap(v.integers, &mut peer);
        let before = v.budget.used(Resource::Fuel);
        let result = ready(Update::Prefix(target, &values).finish(&mut v));
        assert_eq!(v.buffers.get(indexed.backing.id).unwrap().1[0], 0);
        assert!(matches!(
            result,
            Err(jillclimb_buffer_builtin::Failure::Fault(
                jillclimb_policy::Fault::InvalidState
            ))
        ));
        assert_eq!(v.budget.used(Resource::Fuel), before);
        core::mem::swap(v.integers, &mut peer);
        ready(Update::Prefix(target, &values).finish(&mut v)).unwrap();
        assert_eq!(v.buffers.get(indexed.backing.id).unwrap().1[0], 7);
    });
}
