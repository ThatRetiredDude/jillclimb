//! Indexed writes to live module namespace properties.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_array_write::{Action, begin};
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, NamespaceTarget, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, ReflectMethod};
use jillclimb_policy::{Budget, Policy};
use jillclimb_value::{ObjectId, Value};

fn write(
    heap: &mut Heap<Local>,
    budget: &mut Budget,
    object: ObjectId,
    index: usize,
    action: Action,
) -> Option<ErrorKind> {
    let step = ready(begin(&Local, budget, heap, object, index, action)).unwrap()?;
    if let CallStep::Complete(BuiltinStep::Error(kind)) = step {
        return Some(kind);
    }
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = step
    else {
        panic!("unexpected {step:?}")
    };
    assert_eq!(
        callee,
        heap.intrinsic(Intrinsic::ReflectDefineProperty).unwrap()
    );
    let call = Call {
        receiver,
        new_target: None,
        args: args.as_ref(),
    };
    let step = ready(jillclimb_reflect_builtin::call(
        &Local,
        budget,
        heap,
        ReflectMethod::DefineProperty,
        call,
    ))
    .unwrap();
    match step {
        CallStep::Complete(BuiltinStep::Error(kind)) => Some(kind),
        CallStep::Complete(BuiltinStep::Return(value)) => {
            (!resume.accepted::<()>(value).unwrap()).then_some(ErrorKind::Type)
        }
        other => panic!("unexpected {other:?}"),
    }
}

/// A namespace definition reads a live export, which can be uninitialized.
/// Deletion only tests export presence. Assignment rejects absent names too.
#[test]
fn live_exports() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let ns = ready(heap.create_namespace(&Local, &mut budget, 0)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 5, 4)).unwrap();
        let name = heap.intern_index(&Local, &mut budget, 1).unwrap();
        let mut batch = heap.batch();
        let cell = batch.create_export(&Local, &mut budget, 1, None).unwrap();
        batch.commit();
        heap.prepend_export(&Local, &mut budget, ns, name, NamespaceTarget::Cell(cell))
            .unwrap();
        let child = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(ns))
            .unwrap();
        let value = Value::Number(2.0);
        for init in [false, true] {
            let defined = if init {
                heap.edit_export(cell, 1)
                    .unwrap()
                    .set(&Local, &mut budget, value)
                    .unwrap();
                ErrorKind::Type
            } else {
                ErrorKind::Reference
            };
            for (object, index, action, expected) in [
                (ns, 1, Action::Define(value), Some(defined)),
                (ns, 2, Action::Define(value), Some(ErrorKind::Type)),
                (ns, 1, Action::Delete, Some(ErrorKind::Type)),
                (ns, 2, Action::Delete, None),
                (ns, 1, Action::Set(value), Some(ErrorKind::Type)),
                (child, 1, Action::Set(value), Some(ErrorKind::Type)),
                (child, 2, Action::Set(value), Some(ErrorKind::Type)),
                (child, 1, Action::Define(value), None),
                (child, 1, Action::Set(value), None),
                (child, 1, Action::Delete, None),
            ] {
                assert_eq!(
                    write(&mut heap, &mut budget, object, index, action),
                    expected
                );
            }
        }
    }
}
