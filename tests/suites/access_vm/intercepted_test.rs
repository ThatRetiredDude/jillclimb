//! Protected property operations across the VM's guest frame boundary.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_access_vm::{Action, begin, resolved, resume_resolved};
use jillclimb_bigint_store::BigInts;
use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::Descriptor;
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

fn proxy(heap: &mut Heap<Local>, budget: &mut Budget) -> (ObjectId, ObjectId) {
    ready(heap.reserve(&Local, budget, 8, 0)).unwrap();
    let target = heap
        .create_object(&Local, budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.create_revocable_proxy(
        &Local,
        budget,
        ProxyKind::Object,
        ProxySlots {
            target,
            handler: target,
        },
        None,
    )
    .unwrap()
}

fn complete<R>(step: CallStep<R>) -> BuiltinStep
where
    R: Copy + core::fmt::Debug,
{
    let CallStep::Complete(done) = step else {
        panic!("unexpected {step:?}")
    };
    done
}

fn requested<R>(heap: &Heap<Local>, step: CallStep<R>, method: Intrinsic, expected: &[Value]) -> R
where
    R: Copy + core::fmt::Debug,
{
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = step
    else {
        panic!("unexpected {step:?}")
    };
    assert_eq!(callee, heap.intrinsic(method).unwrap());
    assert_eq!(receiver, Value::Undefined);
    assert_eq!(args.as_ref(), expected);
    resume
}

/// Public Reflect mutations cannot redirect a proxy operation. A false
/// trap result observes strictness and a successful set returns the RHS.
#[test]
fn protected_methods() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let (id, revoke) = proxy(&mut heap, &mut budget);
    let target = Value::Object(id);
    let child = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(id))
        .unwrap();
    let receiver = Value::Object(child);
    let symbol = heap.well_known(WellKnownSymbol::Species).unwrap();
    let key = PropertyKey::Symbol(symbol);
    let name = Value::Symbol(symbol);
    let value = Value::Number(7.0);
    let reflect = heap.intrinsic(Intrinsic::Reflect).unwrap();
    for method in ["get", "set", "deleteProperty"] {
        let key = heap
            .find(
                &Local,
                &mut budget,
                &method.encode_utf16().collect::<Vec<_>>(),
            )
            .unwrap()
            .unwrap();
        assert!(
            heap.define(
                &Local,
                &mut budget,
                reflect,
                PropertyKey::String(key),
                Descriptor::data(Value::Null).into()
            )
            .unwrap()
        );
    }
    let step = ready(resolved(
        &Local,
        &mut budget,
        &mut heap,
        receiver,
        key,
        Action::Get,
    ))
    .unwrap();
    let read = requested(
        &heap,
        step,
        Intrinsic::ReflectGet,
        &[target, name, receiver],
    );
    assert_eq!(
        complete(
            ready(resume_resolved(
                &Local,
                &mut budget,
                &mut heap,
                read,
                Ok(value)
            ))
            .unwrap()
        ),
        BuiltinStep::Return(value)
    );
    for strict in [false, true] {
        let write = Action::Set { value, strict };
        let step = ready(resolved(
            &Local,
            &mut budget,
            &mut heap,
            receiver,
            key,
            write,
        ))
        .unwrap();
        let write = requested(
            &heap,
            step,
            Intrinsic::ReflectSet,
            &[target, name, value, receiver],
        );
        let delete = Action::Delete { strict };
        let step = ready(resolved(
            &Local,
            &mut budget,
            &mut heap,
            receiver,
            key,
            delete,
        ))
        .unwrap();
        assert_eq!(complete(step), BuiltinStep::Return(Value::Boolean(true)));
        let step = ready(resolved(
            &Local,
            &mut budget,
            &mut heap,
            target,
            key,
            delete,
        ))
        .unwrap();
        let delete = requested(
            &heap,
            step,
            Intrinsic::ReflectDeleteProperty,
            &[target, name],
        );
        for accepted in [false, true] {
            let boolean = Value::Boolean(accepted);
            for (resume, result) in [(write, value), (delete, boolean)] {
                let expected = if !accepted && strict {
                    TYPE_ERROR
                } else {
                    BuiltinStep::Return(result)
                };
                let step = ready(resume_resolved(
                    &Local,
                    &mut budget,
                    &mut heap,
                    resume,
                    Ok(boolean),
                ))
                .unwrap();
                assert_eq!(complete(step), expected);
            }
        }
        for resume in [read, write, delete] {
            let before = budget.used(Resource::Fuel);
            let wrong = ready(resume_resolved(
                &Local,
                &mut budget,
                &mut Heap::new(),
                resume,
                Ok(Value::Boolean(true)),
            ));
            assert!(matches!(wrong, Err(Fault::InvalidState)));
            assert_eq!(budget.used(Resource::Fuel), before);
            let step = ready(resume_resolved(
                &Local,
                &mut budget,
                &mut heap,
                resume,
                Err(name),
            ))
            .unwrap();
            assert_eq!(complete(step), BuiltinStep::Throw(name));
        }
        assert!(matches!(
            ready(resume_resolved(
                &Local,
                &mut budget,
                &mut heap,
                write,
                Ok(Value::Null)
            )),
            Err(Fault::InvalidState)
        ));
    }
    heap.revoke_proxy(&Local, &mut budget, revoke).unwrap();
    assert!(
        heap.define(
            &Local,
            &mut budget,
            child,
            key,
            Descriptor::data(value).into()
        )
        .unwrap()
    );
    let step = ready(resolved(
        &Local,
        &mut budget,
        &mut heap,
        receiver,
        key,
        Action::Get,
    ))
    .unwrap();
    assert_eq!(complete(step), BuiltinStep::Return(value));
    let step = ready(resolved(
        &Local,
        &mut budget,
        &mut heap,
        receiver,
        key,
        Action::GetFrom(id),
    ))
    .unwrap();
    let BuiltinStep::Throw(Value::Object(error)) = complete(step) else {
        panic!("missing revocation error")
    };
    assert_eq!(
        heap.prototype(error).unwrap(),
        Some(heap.intrinsic(Intrinsic::TypeErrorPrototype).unwrap())
    );
}

/// Only a converted `BigInt` key escapes when a primitive inherits a
/// proxy. Every interrupted attempt discards both name and wrapper.
#[test]
fn staged_primitive_receiver() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let (id, revoke) = proxy(&mut heap, &mut budget);
        let proto = heap.intrinsic(Intrinsic::NumberPrototype).unwrap();
        assert!(
            heap.set_prototype(&Local, &mut budget, proto, Some(id))
                .unwrap()
        );
        let mut integers = BigInts::new();
        let key =
            Value::BigInt(ready(integers.intern64(&Local, &mut budget, 123_456, false)).unwrap());
        let before = heap.slot_count().unwrap();
        let receiver = Value::Number(81.0);
        let mut finished = false;
        for fuel in 0..4096 {
            policy.set(Resource::Fuel, Limit::Finite(fuel));
            let mut constrained = Budget::new(&policy);
            let mut heap =
                ready(heap.duplicate(&Local, constrained.host_setup().budget())).unwrap();
            // The fresh instance owns both the heap and its input integer.
            let mut integers = BigInts::new();
            let key = Value::BigInt(
                ready(integers.intern64(&Local, constrained.host_setup().budget(), 123_456, false))
                    .unwrap(),
            );
            let result = ready(begin(
                &Local,
                &mut constrained,
                &mut heap,
                &mut integers,
                receiver,
                key,
                Action::Get,
            ));
            let name = heap.find_index(&Local, &mut budget, 123_456).unwrap();
            match result {
                Err(Fault::Exhausted(Resource::Fuel)) => {
                    assert_eq!(heap.slot_count().unwrap(), before);
                    assert!(name.is_none());
                }
                Ok(step) => {
                    assert_eq!(heap.slot_count().unwrap(), before + 1);
                    requested(
                        &heap,
                        step,
                        Intrinsic::ReflectGet,
                        &[Value::Object(id), Value::String(name.unwrap()), receiver],
                    );
                    finished = true;
                    break;
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        assert!(finished);
        // Publish the same key on the continuing payer before revocation.
        let _ = ready(begin(
            &Local,
            &mut budget,
            &mut heap,
            &mut integers,
            receiver,
            key,
            Action::Get,
        ))
        .unwrap();
        heap.revoke_proxy(&Local, &mut budget, revoke).unwrap();
        let invalid = Value::Number(998_877.0);
        let step = ready(begin(
            &Local,
            &mut budget,
            &mut heap,
            &mut integers,
            receiver,
            invalid,
            Action::Get,
        ))
        .unwrap();
        let BuiltinStep::Throw(Value::Object(error)) = complete(step) else {
            panic!("missing revocation error")
        };
        assert_eq!(
            heap.prototype(error).unwrap(),
            Some(heap.intrinsic(Intrinsic::TypeErrorPrototype).unwrap())
        );
        assert!(
            heap.find_index(&Local, &mut budget, 998_877)
                .unwrap()
                .is_none()
        );
        // Only the earlier published name and the fresh error, message
        // text and message property survive. The wrapper was discarded.
        assert_eq!(heap.slot_count().unwrap(), before + 4);
    }
}

/// A super reference can have a proxy on either side. Preserve its
/// actual receiver and select the original base even after revocation.
#[test]
fn distinct_receiver_traps() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let (id, revoke) = proxy(&mut heap, &mut budget);
        let base = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let symbol = heap.well_known(WellKnownSymbol::ToPrimitive).unwrap();
        let key = PropertyKey::Symbol(symbol);
        let name = Value::Symbol(symbol);
        let value = Value::Number(-0.0);
        for receiver in [Value::Null, Value::Undefined, Value::Object(base)] {
            let step = ready(resolved(
                &Local,
                &mut budget,
                &mut heap,
                receiver,
                key,
                Action::GetFrom(id),
            ))
            .unwrap();
            requested(
                &heap,
                step,
                Intrinsic::ReflectGet,
                &[Value::Object(id), name, receiver],
            );
            let action = Action::SetFrom {
                base: id,
                value,
                strict: true,
            };
            let step = ready(resolved(
                &Local,
                &mut budget,
                &mut heap,
                receiver,
                key,
                action,
            ))
            .unwrap();
            let token = requested(
                &heap,
                step,
                Intrinsic::ReflectSet,
                &[Value::Object(id), name, value, receiver],
            );
            let BuiltinStep::Return(actual) = complete(
                ready(resume_resolved(
                    &Local,
                    &mut budget,
                    &mut heap,
                    token,
                    Ok(Value::Boolean(true)),
                ))
                .unwrap(),
            ) else {
                panic!()
            };
            assert!(actual.same_value(value));
        }
        let receiver = Value::Object(id);
        let action = Action::SetFrom {
            base,
            value,
            strict: true,
        };
        heap.revoke_proxy(&Local, &mut budget, revoke).unwrap();
        // A setter on the base could accept a revoked receiver.
        let step = ready(resolved(
            &Local,
            &mut budget,
            &mut heap,
            receiver,
            key,
            action,
        ))
        .unwrap();
        requested(
            &heap,
            step,
            Intrinsic::ReflectSet,
            &[Value::Object(base), name, value, receiver],
        );
    }
}

/// A super assignment whose receiver is a namespace first honors the
/// original base. Reading an uninitialized receiver export can throw.
#[test]
fn namespace_receiver() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let ns = ready(heap.create_namespace(&Local, &mut budget, 0)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 4, 1)).unwrap();
        let name = heap.intern_index(&Local, &mut budget, 1).unwrap();
        let mut batch = heap.batch();
        let cell = batch.create_export(&Local, &mut budget, 1, None).unwrap();
        batch.commit();
        heap.prepend_export(
            &Local,
            &mut budget,
            ns,
            name,
            jillclimb_heap::NamespaceTarget::Cell(cell),
        )
        .unwrap();
        let base = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let receiver = Value::Object(ns);
        let value = Value::Number(9.0);
        let action = Action::SetFrom {
            base,
            value,
            strict: true,
        };
        let step = ready(resolved(
            &Local,
            &mut budget,
            &mut heap,
            receiver,
            PropertyKey::String(name),
            action,
        ))
        .unwrap();
        let next = requested(
            &heap,
            step,
            Intrinsic::ReflectSet,
            &[Value::Object(base), Value::String(name), value, receiver],
        );
        let result = ready(resume_resolved(
            &Local,
            &mut budget,
            &mut heap,
            next,
            Err(receiver),
        ))
        .unwrap();
        assert_eq!(complete(result), BuiltinStep::Throw(receiver));
    }
}
