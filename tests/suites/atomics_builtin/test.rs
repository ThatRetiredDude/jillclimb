//! Ordered guest coercions and single-agent Atomics behavior.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_atomics_builtin::{Resume, begin, resume};
use jillclimb_bigint_store::BigInts;
use jillclimb_binary::ElementType;
use jillclimb_bootstrap::initialize;
use jillclimb_buffers::{BufferId, Buffers, MirrorTransfer};
use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::ObjectKind;
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{AtomicsMethod as Method, Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Capability, Fault, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_typed_array::Buffer;
use jillclimb_value::{PropertyKey, Value};
use jillclimb_view_access::Views;

const TYPE: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const RANGE: BuiltinStep = BuiltinStep::Error(ErrorKind::Range);

fn realm(policy: &Policy, shape: Buffer, run: impl FnOnce(&mut Views<'_, Local>, Value, BufferId)) {
    with_element(policy, shape, ElementType::Int32, run);
}

fn with_element(
    policy: &Policy,
    shape: Buffer,
    element: ElementType,
    run: impl FnOnce(&mut Views<'_, Local>, Value, BufferId),
) {
    let mut budget = Budget::new(policy);
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 24, 80)).unwrap();
    let mut buffers = Buffers::new();
    let prepared = ready(buffers.prepare(&Local, &mut budget, shape)).unwrap();
    let buffer = ready(heap.publish_buffer(prepared.ready(), None, None)).unwrap();
    let ObjectKind::ArrayBuffer(id) = heap.kind(buffer).unwrap() else {
        unreachable!()
    };

    let target = ready(heap.create_buffer_alias(
        &Local,
        &mut budget,
        &buffers,
        buffer,
        jillclimb_heap::BufferAlias::Elements {
            element,
            byte_offset: 0,
            length: None,
        },
        None,
    ))
    .unwrap()
    .unwrap();
    run(
        &mut Views {
            host: &Local,
            budget: &mut budget,
            heap: &mut heap,
            buffers: &mut buffers,
            integers: &mut BigInts::new(),
        },
        Value::Object(target),
        id,
    );
}

fn operand(v: &mut Views<'_, Local>) -> Value {
    let id = v
        .heap
        .create_object(&Local, v.budget, ObjectKind::Ordinary, None)
        .unwrap();
    let key = PropertyKey::Symbol(v.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    let function = v.heap.intrinsic(Intrinsic::Number).unwrap();
    let desc = Descriptor::data(Value::Object(function));
    assert!(
        v.heap
            .define(&Local, v.budget, id, key, desc.into())
            .unwrap()
    );
    Value::Object(id)
}

fn call(args: &[Value]) -> Call<'_> {
    Call {
        receiver: Value::Null,
        new_target: None,
        args,
    }
}

fn start(v: &mut Views<'_, Local>, method: Method, args: &[Value]) -> CallStep<Resume> {
    ready(begin(v, None, method, call(args))).unwrap()
}

fn requested(v: &Views<'_, Local>, step: CallStep<Resume>, object: Value) -> Resume {
    let CallStep::Call {
        callee,
        receiver,
        args: Arguments::One(Value::String(hint)),
        resume,
    } = step
    else {
        panic!("{step:?}")
    };
    assert_eq!(callee, v.heap.intrinsic(Intrinsic::Number).unwrap());
    assert_eq!(receiver, object);
    assert_eq!(v.heap.string(hint).unwrap(), b"number".map(u16::from));
    resume
}

fn completed(step: CallStep<Resume>) -> BuiltinStep {
    let CallStep::Complete(result) = step else {
        panic!("{step:?}")
    };
    result
}

/// Compare-exchange reads the current bytes only after coercing the index,
/// expected value and replacement, in that order.
#[test]
fn compare_exchange_order() {
    let shape = Buffer::new(8, Some(16)).unwrap();
    realm(&Policy::default(), shape, |v, array, id| {
        let index = operand(v);
        let expected = operand(v);
        let replacement = operand(v);
        let args = [array, index, expected, replacement];
        let step = start(v, Method::CompareExchange, &args);
        let next = requested(v, step, index);
        let step = ready(resume(v, None, next, Ok(Value::Number(1.0)))).unwrap();
        let next = requested(v, step, expected);
        ready(
            v.buffers
                .resize(&Local, v.budget, id, shape.resized(1).unwrap()),
        )
        .unwrap();
        let step = ready(resume(v, None, next, Ok(Value::Number(0.0)))).unwrap();
        let next = requested(v, step, replacement);
        ready(v.buffers.resize(&Local, v.budget, id, shape)).unwrap();
        let step = ready(resume(v, None, next, Ok(Value::Number(33.0)))).unwrap();
        assert_eq!(completed(step), BuiltinStep::Return(Value::Number(0.0)));
        assert_eq!(v.buffers.get(id).unwrap().1, [0, 0, 0, 0, 33, 0, 0, 0]);

        let step = start(v, Method::CompareExchange, &args);
        let next = requested(v, step, index);
        ready(
            v.buffers
                .resize(&Local, v.budget, id, shape.resized(16).unwrap()),
        )
        .unwrap();
        let step = ready(resume(v, None, next, Ok(Value::Number(2.0)))).unwrap();
        assert_eq!(completed(step), RANGE);
    });
}

/// Wait rejects an unshared buffer before touching an index. Notify
/// still converts the count on that buffer and does not revalidate afterward.
#[test]
fn notification_order() {
    realm(
        &Policy::default(),
        Buffer::new(4, None).unwrap(),
        |v, array, id| {
            let value = operand(v);
            for method in [Method::Wait, Method::WaitAsync] {
                assert_eq!(completed(start(v, method, &[array, value])), TYPE);
            }
            let step = start(v, Method::Notify, &[array, Value::Undefined, value]);
            let next = requested(v, step, value);
            v.buffers.detach(&Local, v.budget, id).unwrap();
            let result = ready(resume(v, None, next, Ok(Value::Number(42.0)))).unwrap();
            assert_eq!(completed(result), BuiltinStep::Return(Value::Number(0.0)));
        },
    );
}

/// Sync wait cannot block this agent. Immediate async outcomes are ordinary
/// data properties. Positive finite delays need an explicit clock grant.
#[test]
fn immediate_waits() {
    realm(
        &Policy::default(),
        Buffer::shared(4, None).unwrap(),
        |v, array, _| {
            let n = Value::Number;
            let timeout = operand(v);
            let step = start(v, Method::Wait, &[array, n(0.0), n(1.0), timeout]);
            let next = requested(v, step, timeout);
            assert_eq!(
                completed(ready(resume(v, None, next, Err(array))).unwrap()),
                BuiltinStep::Throw(array)
            );
            for (expected, time, message) in [
                (1.0, 0.0, "not-equal"),
                (1.0, f64::MAX, "not-equal"),
                (0.0, 0.0, "timed-out"),
                (0.0, f64::NEG_INFINITY, "timed-out"),
            ] {
                let args = [array, n(0.0), n(expected), n(time)];
                assert_eq!(completed(start(v, Method::Wait, &args)), TYPE);
                let result = completed(start(v, Method::WaitAsync, &args));
                let BuiltinStep::Return(Value::Object(object)) = result else {
                    panic!("{result:?}")
                };
                assert_eq!(
                    v.heap.prototype(object).unwrap(),
                    Some(v.heap.intrinsic(Intrinsic::ObjectPrototype).unwrap())
                );
                let text = Value::String(v.heap.intern_str(&Local, v.budget, message).unwrap());
                for (key, expected) in [("async", Value::Boolean(false)), ("value", text)] {
                    let units: Vec<_> = key.encode_utf16().collect();
                    let desc = v
                        .heap
                        .own_units(&Local, v.budget, object, &units)
                        .unwrap()
                        .unwrap();
                    assert!(desc.enumerable && desc.configurable);
                    let Kind::Data {
                        value,
                        writable: true,
                    } = desc.kind
                    else {
                        panic!()
                    };
                    assert_eq!(value, expected);
                }
            }
            for time in [n(0.25), n(1.0), n(f64::MAX)] {
                let result = ready(begin(
                    v,
                    None,
                    Method::WaitAsync,
                    call(&[array, n(0.0), n(0.0), time]),
                ));
                assert!(matches!(
                    result,
                    Err(Fault::MissingCapability(Capability::Clock))
                ));
            }
        },
    );
}

/// Pause ignores its arguments. Supported word sizes are determined
/// by integer coercion without exposing a platform query.
#[test]
fn capability_free_methods() {
    realm(
        &Policy::default(),
        Buffer::new(0, None).unwrap(),
        |v, _, _| {
            let value = operand(v);
            assert_eq!(
                completed(start(v, Method::Pause, &[value])),
                BuiltinStep::Return(Value::Undefined)
            );
            for (size, expected) in [
                (1.9, true),
                (2.0, true),
                (4.1, true),
                (8.0, true),
                (3.0, false),
                (-1.0, false),
                (f64::INFINITY, false),
            ] {
                let step = start(v, Method::IsLockFree, &[value]);
                let next = requested(v, step, value);
                let result = ready(resume(v, None, next, Ok(Value::Number(size)))).unwrap();
                assert_eq!(
                    completed(result),
                    BuiltinStep::Return(Value::Boolean(expected))
                );
            }
        },
    );
}

/// A coercion continuation cannot regain fuel, even under a permissive
/// policy with only the fuel quota re-enabled.
#[test]
fn suspended_quota() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        let limit = 10_000_000;
        policy.set(Resource::Fuel, Limit::Finite(limit));
        realm(&policy, Buffer::new(4, None).unwrap(), |v, array, id| {
            let value = operand(v);
            let step = start(v, Method::Add, &[array, Value::Number(0.0), value]);
            let next = requested(v, step, value);
            let charge = limit - v.budget.used(Resource::Fuel);
            v.budget.charge(&Local, Resource::Fuel, charge).unwrap();
            let result = ready(resume(v, None, next, Ok(Value::Number(2.0))));
            assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
            assert_eq!(v.buffers.get(id).unwrap().1, [0; 4]);
        });
    }
}

/// A write parked for operand conversion must not modify a peer's equal-index array.
#[test]
fn coercion_keeps_the_issuing_heap() {
    let shape = Buffer::new(4, None).unwrap();
    realm(&Policy::default(), shape, |owner, array, id| {
        let value = operand(owner);
        let step = start(owner, Method::Store, &[array, Value::Number(0.0), value]);
        let next = requested(owner, step, value);
        let result = Ok(Value::Number(42.0));
        realm(&Policy::default(), shape, |peer, target, block| {
            assert_eq!(target, array);
            assert_eq!(operand(peer), value);
            let fuel = peer.budget.used(Resource::Fuel);
            let step = ready(resume(peer, None, next, result));
            assert!(matches!(step, Err(Fault::InvalidState)), "{step:?}");
            assert_eq!(peer.budget.used(Resource::Fuel), fuel);
            assert_eq!(peer.buffers.get(block).unwrap().1, [0; 4]);
        });
        let step = ready(resume(owner, None, next, result)).unwrap();
        assert_eq!(completed(step), BuiltinStep::Return(Value::Number(42.0)));
        assert_eq!(owner.buffers.get(id).unwrap().1, [42, 0, 0, 0]);
    });
}

/// Even a failed comparison must invalidate the mirror without writing the replacement.
#[test]
fn compare_exchange_invalidates_mirror_on_both_outcomes() {
    let shape = Buffer::shared(8, None).unwrap();
    realm(&Policy::default(), shape, |v, array, id| {
        ready(v.buffers.bind_local_shared(v.host, v.budget, None, id)).unwrap();
        let mut external = [0; 8];
        let memory = climb_mirror::memory_id(0).unwrap();
        climb_buffer_bytes::transfer(
            v.buffers.bound_mirror(id, true, 8).unwrap(),
            memory,
            MirrorTransfer::Initialize(&external),
        )
        .unwrap();
        for (expected, replacement) in [(0.0, 0.0), (1.0, 7.0)] {
            let args = [
                array,
                Value::Number(1.0),
                Value::Number(expected),
                Value::Number(replacement),
            ];
            let step = start(v, Method::CompareExchange, &args);
            assert_eq!(completed(step), BuiltinStep::Return(Value::Number(0.0)));
            assert_eq!(v.buffers.get(id).unwrap().1, [0; 8]);
            // A sentinel distinguishes a copy from a skipped transfer even when bytes match.
            external.fill(u8::MAX);
            let bound = v.buffers.bound_mirror(id, true, 8).unwrap();
            let climb_buffer_bytes::Publication::Dirty(write) =
                climb_buffer_bytes::publication(bound, memory).unwrap()
            else {
                panic!("atomic write was not recorded")
            };
            write.copy_to(&mut external).unwrap();
            assert_eq!(external, [0; 8]);
        }
    });
}

/// Both normal and abrupt index replies belong to the saved operand's
/// integer table, even if a second table has the same payer and ID.
#[test]
fn index_reply_keeps_the_saved_integer() {
    with_element(
        &Policy::default(),
        Buffer::new(8, None).unwrap(),
        ElementType::BigInt64,
        |v, array, id| {
            let index = operand(v);
            let n = ready(v.integers.intern64(v.host, v.budget, 7, true)).unwrap();
            let step = start(v, Method::Store, &[array, index, Value::BigInt(n)]);
            let next = requested(v, step, index);
            let mut peer = BigInts::new();
            let rival = ready(peer.intern64(v.host, v.budget, 19, true)).unwrap();
            assert_eq!(n.index(), rival.index());
            assert_ne!(n, rival);
            std::mem::swap(v.integers, &mut peer);
            let before = v.budget.used(Resource::Fuel);
            let offset = Ok(Value::Number(0.0));
            for reply in [Err(Value::BigInt(n)), offset] {
                assert!(matches!(
                    ready(resume(v, None, next, reply)),
                    Err(Fault::InvalidState)
                ));
            }
            assert_eq!(v.budget.used(Resource::Fuel), before);
            assert_eq!(v.buffers.get(id).unwrap().1, [0; 8]);
            std::mem::swap(v.integers, &mut peer);
            let retry = ready(resume(v, None, next, offset)).unwrap();
            assert_eq!(completed(retry), BuiltinStep::Return(Value::BigInt(n)));
            assert_eq!(v.buffers.get(id).unwrap().1, 7_u64.to_le_bytes());
        },
    );
}
