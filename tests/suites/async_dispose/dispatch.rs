//! Failure boundaries between the VM and asynchronous built-ins.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;

use jillclimb_async_dispose::{Step, invoke};
use jillclimb_bootstrap::initialize;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, Request};
use jillclimb_disposal::{List, Mode, Stack};
use jillclimb_heap::{AwaitHandlers, ObjectKind, Registration, Resources};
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
    let Resources::Async(root) = heap.disposable_stack(id).unwrap().unwrap().resources() else {
        panic!("expected async list");
    };
    run(heap.add_resource(&Local, &mut budget, Registration::Empty(root))).unwrap();
    let before = heap.disposable_stack(id).unwrap();
    let slots = heap.slot_count().unwrap();
    let bytes = budget.used(Resource::MemoryBytes);
    let mut call = Call {
        receiver: Value::Object(id),
        new_target: Some(constructor),
        args: &[],
    };
    let denied = run(invoke(&Local, &mut budget, &mut heap, Request::Begin(call))).unwrap();
    assert!(matches!(
        denied.synchronous::<Infallible>().unwrap(),
        CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
    ));
    assert_eq!(heap.slot_count().unwrap(), slots);
    assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    assert_eq!(heap.disposable_stack(id).unwrap(), before);
    call.new_target = None;
    let cleanup = run(invoke(&Local, &mut budget, &mut heap, Request::Begin(call))).unwrap();
    assert!(matches!(
        cleanup.synchronous::<Infallible>(),
        Err(Fault::InvalidState)
    ));
    assert!(
        heap.disposable_stack(id)
            .unwrap()
            .unwrap()
            .owner()
            .is_none()
    );
}

/// An empty async entry still awaits after the last cleanup cursor.
/// Its rejection cannot select another heap's identically numbered reject function.
#[test]
fn final_await_keeps_its_heap() {
    let pending = || {
        let mut budget = Budget::new(&Policy::default());
        let mut heap = run(initialize(&Local, &mut budget)).unwrap();
        run(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
        let kind = ObjectKind::DisposableStack(Stack::Original(List::new(Mode::Async)));
        let id = heap.create_object(&Local, &mut budget, kind, None).unwrap();
        let Resources::Async(root) = heap.disposable_stack(id).unwrap().unwrap().resources() else {
            panic!("expected async list");
        };
        run(heap.add_resource(&Local, &mut budget, Registration::Empty(root))).unwrap();
        let call = Call {
            receiver: Value::Object(id),
            new_target: None,
            args: &[],
        };
        let Step::Await(Value::Undefined, resume) =
            run(invoke(&Local, &mut budget, &mut heap, Request::Begin(call))).unwrap()
        else {
            panic!("expected await")
        };
        (heap, budget, resume)
    };
    let (mut heap, mut budget, mut resume) = pending();
    let (mut peer, mut other, foreign) = pending();
    let callbacks = heap.await_callbacks(resume.callbacks()).unwrap();
    assert_eq!(
        callbacks,
        peer.await_callbacks(foreign.callbacks()).unwrap()
    );
    assert!(matches!(
        peer.await_callbacks(resume.callbacks()),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        resume.take_output(&peer),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        resume.take_output(&heap).unwrap(),
        Value::Object(_)
    ));
    assert_eq!(resume.take_output(&heap).unwrap(), Value::Undefined);
    // The VM already holds the writable await pair when it sees the
    // parked frame. Refusing a foreign pair must leave both handlers live.
    let sent = Value::Undefined;
    let source = run(jillclimb_promise_objects::completed(
        &Local,
        &mut other,
        &mut peer,
        Ok(()),
    ))
    .unwrap();
    run(peer.reserve(&Local, &mut other, 9, 10)).unwrap();
    let slots = peer.slot_count().unwrap();
    assert!(matches!(
        jillclimb_promise_objects::Functions::new(&Local, &mut other, &mut peer)
            .unwrap()
            .await_pair(source, Some(resume.callbacks())),
        Err(Fault::InvalidState)
    ));
    assert_eq!(peer.slot_count().unwrap(), slots);
    let (owner, _) = jillclimb_promise_objects::Functions::new(&Local, &mut other, &mut peer)
        .unwrap()
        .await_pair(source, Some(foreign.callbacks()))
        .unwrap();
    let pair = AwaitHandlers::resume(&Local, &mut other, &mut peer, owner, sent).unwrap();
    assert!(matches!(
        pair.complete(&mut other, Some(resume.callbacks())),
        Err(Fault::InvalidState)
    ));
    let pair = AwaitHandlers::resume(&Local, &mut other, &mut peer, owner, sent).unwrap();
    assert!(
        !pair
            .complete(&mut other, Some(foreign.callbacks()))
            .unwrap()
    );
    let reply = || Request::Resume(resume, Err(Value::Number(7.0)));
    let fuel = other.used(Resource::Fuel);
    let bytes = other.used(Resource::MemoryBytes);
    // The right heap with the wrong payer cannot settle an async rejection either.
    let wrong = run(invoke(&Local, &mut other, &mut heap, reply()));
    assert!(matches!(wrong, Err(Fault::InvalidState)), "{wrong:?}");
    let wrong = run(invoke(&Local, &mut other, &mut peer, reply()));
    assert!(matches!(wrong, Err(Fault::InvalidState)), "{wrong:?}");
    assert_eq!(other.used(Resource::Fuel), fuel);
    assert_eq!(other.used(Resource::MemoryBytes), bytes);
    let ours = run(invoke(&Local, &mut budget, &mut heap, reply())).unwrap();
    let Step::Settle(owner, Err(value)) = ours else {
        panic!("missing rejection");
    };
    assert_eq!(value, Value::Number(7.0));
    assert!(matches!(owner.settlement(&peer), Err(Fault::InvalidState)));
    let (cap, initial) = owner.settlement(&heap).unwrap();
    assert_eq!(cap.callbacks, callbacks);
    assert_eq!(initial, None);
    let theirs = run(invoke(
        &Local,
        &mut other,
        &mut peer,
        Request::Resume(foreign, Ok(Value::Undefined)),
    ))
    .unwrap();
    let Step::Settle(owner, Ok(Value::Undefined)) = theirs else {
        panic!("missing fulfillment");
    };
    assert!(matches!(owner.settlement(&heap), Err(Fault::InvalidState)));
    let (cap, initial) = owner.settlement(&peer).unwrap();
    assert_eq!(cap.callbacks, callbacks);
    assert_eq!(initial, Some(cap.promise));
}

/// The final synchronous reply still owns the previous error after the last cursor.
#[test]
fn terminal_sync_disposal_keeps_its_heap() {
    use jillclimb_disposable_builtin::{begin, resume};
    use jillclimb_heap::Capture;
    use jillclimb_intrinsic::DisposableMethod;
    use jillclimb_value::ObjectId;

    let pending = || {
        let mut budget = Budget::new(&Policy::default());
        let mut heap = run(initialize(&Local, &mut budget)).unwrap();
        run(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
        let kind = ObjectKind::DisposableStack(Stack::Original(List::new(Mode::Sync)));
        let id = heap.create_object(&Local, &mut budget, kind, None).unwrap();
        let resources = heap.disposable_stack(id).unwrap().unwrap().resources();
        let callback = heap.intrinsic(Intrinsic::DisposableStack).unwrap();
        for _ in 0..2 {
            run(heap.add_resource(
                &Local,
                &mut budget,
                resources.register(Capture::Defer(callback)),
            ))
            .unwrap();
        }
        let call = Call {
            receiver: Value::Object(id),
            new_target: None,
            args: &[],
        };
        let CallStep::Call { resume: first, .. } = run(begin(
            &Local,
            &mut budget,
            &mut heap,
            DisposableMethod::Dispose,
            call,
        ))
        .unwrap() else {
            panic!("expected first disposer")
        };
        // Refuse a different payer before charging for the next cleanup.
        let mut unbound = Budget::new(&Policy::default());
        let next = run(resume(
            &Local,
            &mut unbound,
            &mut heap,
            first,
            Err(Value::Object(id)),
        ));
        assert!(matches!(next, Err(Fault::InvalidState)), "{next:?}");
        assert_eq!(unbound.used(Resource::Fuel), 0);
        let CallStep::Call { resume: last, .. } = run(resume(
            &Local,
            &mut budget,
            &mut heap,
            first,
            Err(Value::Object(id)),
        ))
        .unwrap() else {
            panic!("expected final disposer")
        };
        (budget, heap, last, id)
    };
    let (mut budget, mut heap, last, id) = pending();
    let (mut other_budget, mut other, _, same) = pending();
    assert_eq!(id, same);
    let slots = other.slot_count().unwrap();
    let bytes = other_budget.used(Resource::MemoryBytes);
    let fuel = other_budget.used(Resource::Fuel);
    for reply in [Err(Value::Undefined), Ok(Value::Undefined)] {
        let result = run(resume(&Local, &mut other_budget, &mut other, last, reply));
        assert!(matches!(result, Err(Fault::InvalidState)));
    }
    assert_eq!(other.slot_count().unwrap(), slots);
    assert_eq!(other_budget.used(Resource::MemoryBytes), bytes);
    assert_eq!(other_budget.used(Resource::Fuel), fuel);
    let invalid = Value::Object(ObjectId::new(u32::MAX));
    assert!(matches!(
        run(resume(&Local, &mut budget, &mut heap, last, Err(invalid))),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        run(resume(&Local, &mut budget, &mut heap, last, Ok(Value::Undefined))).unwrap(),
        CallStep::Complete(BuiltinStep::Throw(Value::Object(error))) if error == id
    ));
}

/// A suspended iterator lookup owns its receiver even when another heap
/// has the same getter, object and pending promise at identical indices.
#[test]
fn iterator_lookup_keeps_the_receiver() {
    use jillclimb_async_iterator_dispose::invoke;
    use jillclimb_property::{Descriptor, Kind};
    use jillclimb_value::PropertyKey;
    let pending = || {
        let mut budget = Budget::new(&Policy::default());
        let mut heap = run(initialize(&Local, &mut budget)).unwrap();
        let getter = heap.intrinsic(Intrinsic::DisposableStack).unwrap();
        run(heap.reserve(&Local, &mut budget, 3, 6)).unwrap();
        let id = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let key = heap.intern_str(&Local, &mut budget, "return").unwrap();
        let descriptor = Descriptor {
            enumerable: true,
            configurable: true,
            kind: Kind::Accessor {
                get: Some(getter),
                set: None,
            },
        };
        assert!(
            heap.define(
                &Local,
                &mut budget,
                id,
                PropertyKey::String(key),
                descriptor.into()
            )
            .unwrap()
        );
        let call = Call {
            receiver: Value::Object(id),
            new_target: None,
            args: &[],
        };
        let lookup = run(invoke(&Local, &mut budget, &mut heap, Request::Begin(call))).unwrap();
        let CallStep::Call { resume, .. } = lookup.synchronous::<Infallible>().unwrap() else {
            panic!("missing return getter");
        };
        (heap, budget, id, getter, resume)
    };
    let (mut heap, mut budget, id, getter, lookup) = pending();
    let (mut peer, mut other, peer_id, peer_getter, foreign) = pending();
    assert_eq!((id, getter), (peer_id, peer_getter));
    let fuel = other.used(Resource::Fuel);
    let bytes = other.used(Resource::MemoryBytes);
    let reply = |state| Request::Resume(state, Ok(Value::Object(getter)));
    assert!(matches!(
        run(invoke(&Local, &mut other, &mut peer, reply(lookup))),
        Err(Fault::InvalidState)
    ));
    assert_eq!(other.used(Resource::Fuel), fuel);
    assert_eq!(other.used(Resource::MemoryBytes), bytes);
    for (heap, budget, lookup) in [
        (&mut heap, &mut budget, lookup),
        (&mut peer, &mut other, foreign),
    ] {
        let step = run(invoke(&Local, budget, heap, reply(lookup))).unwrap();
        assert!(matches!(step.synchronous::<Infallible>().unwrap(),
            CallStep::Call {receiver, callee, ..} if receiver == Value::Object(id) && callee == getter));
    }
}
