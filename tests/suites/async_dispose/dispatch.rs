//! Failure boundaries between the VM and asynchronous built-ins.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;

use jillclimb_async_dispose::invoke;
use jillclimb_bootstrap::initialize;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_disposal::{Action, List, Mode, Stack};
use jillclimb_heap::ObjectKind;
use jillclimb_host::{Local, run};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Fault, Policy, Resource};
use jillclimb_value::Value;

/// Construction must fail before marking a stack disposed or allocating
/// a Promise. A later call may dispose it but cannot skip its required await.
#[test]
fn asynchronous_call_only() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = run(initialize(&Local, &mut budget)).unwrap();
    let constructor = heap.intrinsic(Intrinsic::AsyncDisposableStack).unwrap();
    let prototype = heap
        .intrinsic(Intrinsic::AsyncDisposableStackPrototype)
        .unwrap();
    run(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
    let kind = ObjectKind::DisposableStack(Stack::Original(List::new(Mode::Async)));
    let id = heap
        .create_object(&Local, &mut budget, kind, Some(prototype))
        .unwrap();
    run(heap.add_resource(&Local, &mut budget, id, Action::Empty)).unwrap();
    let before = heap.kind(id).unwrap();
    let slots = heap.slot_count().unwrap();
    let bytes = budget.used(Resource::MemoryBytes);
    let mut call = Call {
        receiver: Value::Object(id),
        new_target: Some(constructor),
        args: &[],
    };
    let denied = run(invoke(&Local, &mut budget, &mut heap, call, None)).unwrap();
    assert!(matches!(
        denied.synchronous::<Infallible>().unwrap(),
        CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
    ));
    assert_eq!(heap.slot_count().unwrap(), slots);
    assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    assert_eq!(heap.kind(id).unwrap(), before);
    call.new_target = None;
    let cleanup = run(invoke(&Local, &mut budget, &mut heap, call, None)).unwrap();
    assert!(matches!(
        cleanup.synchronous::<Infallible>(),
        Err(Fault::InvalidState)
    ));
    assert!(
        heap.disposable_stack(id)
            .unwrap()
            .unwrap()
            .1
            .owner(id)
            .is_none()
    );
}
