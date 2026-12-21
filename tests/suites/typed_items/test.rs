//! Native traversal and resumption with checked argument windows.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bigint_store::BigInts;
use jillclimb_binary::ElementType;
use jillclimb_buffers::{BufferId, Buffers};
use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, WorkStep};
use jillclimb_heap::{ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, TypedArrayMethod};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault, Policy, Resource};
use jillclimb_property::Descriptor;
use jillclimb_typed_array::Buffer;
use jillclimb_typed_factory::Method as Factory;
use jillclimb_typed_index::Index;
use jillclimb_typed_items::{Items, Source};
use jillclimb_typed_transform::Method;
use jillclimb_typed_visit::Method as Visit;
use jillclimb_value::{ObjectId, PropertyKey, Value};
use jillclimb_view_access::Views;

fn array(
    budget: &mut Budget,
    shape: Buffer,
) -> (OwnedHeap<Local>, Buffers<Local>, BufferId, ObjectId) {
    elements(budget, shape, ElementType::Uint8)
}

fn elements(
    budget: &mut Budget,
    shape: Buffer,
    element: ElementType,
) -> (OwnedHeap<Local>, Buffers<Local>, BufferId, ObjectId) {
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, budget)).unwrap();
    ready(heap.reserve(&Local, budget, 2, 0)).unwrap();
    let mut buffers = Buffers::new();
    let prepared = ready(buffers.prepare(&Local, budget, shape)).unwrap();
    let buffer = ready(heap.publish_buffer(prepared.ready(), None, None)).unwrap();
    let ObjectKind::ArrayBuffer(id) = heap.kind(buffer).unwrap() else {
        unreachable!()
    };

    let a = ready(heap.create_buffer_alias(
        &Local,
        budget,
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
    (heap, buffers, id, a)
}

/// A mapper sees a missing element after shrink. Its return is written
/// using the current bounds, even if the target aliases the source.
#[test]
fn mapped_alias_uses_live_bounds() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let shape = Buffer::new(2, Some(4)).unwrap();
        let (mut heap, mut buffers, id, a) = array(&mut budget, shape);
        let mapper = Some((heap.intrinsic(Intrinsic::Number).unwrap(), Value::Null));
        let mut views = Views {
            host: &Local,
            budget: &mut budget,
            heap: &mut heap,
            buffers: &mut buffers,
            integers: &mut BigInts::new(),
        };
        let len = Length::new(2).unwrap();
        let list = Items::new(a, 0, len, Source::List);
        assert!(matches!(
            ready(list.begin(&mut views, &[Value::Null], mapper)),
            Err(Fault::Capacity)
        ));
        let items = Items::new(a, 0, len, Source::Typed(a));
        let step = ready(items.begin(&mut views, &[], mapper)).unwrap();
        let CallStep::Call {
            callee,
            receiver,
            args: Arguments::Three(args),
            resume,
        } = step
        else {
            panic!("{step:?}");
        };
        assert_eq!(mapper, Some((callee, receiver)));
        assert_eq!(
            args,
            [Value::Number(0.0), Value::Number(0.0), Value::Object(a)]
        );
        ready(
            views
                .buffers
                .resize(&Local, views.budget, id, shape.resized(1).unwrap()),
        )
        .unwrap();
        let step = ready(resume.resume(&mut views, &[], Ok(Value::Number(7.0)))).unwrap();
        let CallStep::Call {
            callee: next,
            receiver: this,
            args: Arguments::Three(args),
            resume,
        } = step
        else {
            panic!("{step:?}");
        };
        assert_eq!(next, callee);
        assert_eq!(this, receiver);
        assert_eq!(
            args,
            [Value::Undefined, Value::Number(1.0), Value::Object(a)]
        );
        assert_eq!(
            ready(views.get(a, Index::At(0))).unwrap(),
            Some(Value::Number(7.0))
        );
        ready(views.buffers.resize(&Local, views.budget, id, shape)).unwrap();
        let done = ready(resume.resume(&mut views, &[], Ok(Value::Number(8.0)))).unwrap();
        assert!(
            matches!(done, CallStep::Complete(BuiltinStep::Return(Value::Object(target))) if target == a)
        );
        assert_eq!(
            ready(views.get(a, Index::At(1))).unwrap(),
            Some(Value::Number(8.0))
        );
    }
}

/// Even with one payer and matching buffer and object numbers, normal and
/// abrupt returns must not spend fuel or write a peer's array. The original
/// traversal must still accept the result and invoke its second callback.
#[test]
fn resume_on_issuing_heap() {
    let mut budget = Budget::new(&Policy::default());
    let shape = Buffer::new(2, None).unwrap();
    let (mut heap, mut buffers, _, a) = array(&mut budget, shape);
    let (mut other, mut peer_buffers, _, b) = array(&mut budget, shape);
    assert_eq!(a, b);
    let callee = heap.intrinsic(Intrinsic::Number).unwrap();
    let this = Value::Boolean(true);
    let mut views = Views {
        host: &Local,
        budget: &mut budget,
        heap: &mut heap,
        buffers: &mut buffers,
        integers: &mut BigInts::new(),
    };
    let items = Items::new(a, 0, Length::new(2).unwrap(), Source::Typed(a));
    let CallStep::Call { resume, .. } =
        ready(items.begin(&mut views, &[], Some((callee, this)))).unwrap()
    else {
        panic!()
    };
    let call = Call {
        receiver: Value::Object(a),
        new_target: None,
        args: &[Value::Object(callee), this],
    };
    let WorkStep::Prepare {
        slots,
        resume: filter,
    } = ready(Method::Filter.begin(&mut views, call)).unwrap()
    else {
        panic!()
    };
    let mut work = vec![Value::Null; slots];
    let result = Value::Number(17.0);
    {
        let mut peer = Views {
            host: &Local,
            budget: views.budget,
            heap: &mut other,
            buffers: &mut peer_buffers,
            integers: &mut BigInts::new(),
        };
        let fuel = peer.budget.used(Resource::Fuel);
        for reply in [Ok(result), Err(result)] {
            assert!(matches!(
                ready(resume.resume(&mut peer, &[], reply)),
                Err(Fault::InvalidState)
            ));
            assert!(matches!(
                ready(filter.resume(&mut peer, &mut work, reply)),
                Err(Fault::InvalidState)
            ));
        }
        assert_eq!(peer.budget.used(Resource::Fuel), fuel);
        assert_eq!(
            ready(peer.get(b, Index::At(0))).unwrap(),
            Some(Value::Number(0.0))
        );
    }
    let CallStep::Call {
        callee: next,
        receiver,
        ..
    } = ready(resume.resume(&mut views, &[], Ok(result))).unwrap()
    else {
        panic!()
    };
    assert_eq!((next, receiver), (callee, this));
    assert_eq!(ready(views.get(a, Index::At(0))).unwrap(), Some(result));
    // The next predicate must see the issuing array's 17 even though
    // the peer has a valid array of zeros with the same object number.
    let find = Visit::select(TypedArrayMethod::FindLast).unwrap();
    let CallStep::Call { resume: visit, .. } = ready(find.begin(&mut views, call)).unwrap() else {
        panic!()
    };
    let again = Ok(Value::Boolean(false));
    {
        let mut peer = Views {
            host: &Local,
            budget: views.budget,
            heap: &mut other,
            buffers: &mut peer_buffers,
            integers: views.integers,
        };
        let fuel = peer.budget.used(Resource::Fuel);
        for reply in [again, Err(result)] {
            let step = ready(visit.resume(&mut peer, reply));
            assert!(matches!(step, Err(Fault::InvalidState)), "{step:?}");
        }
        assert_eq!(peer.budget.used(Resource::Fuel), fuel);
    }
    let CallStep::Call {
        args: Arguments::Three(args),
        ..
    } = ready(visit.resume(&mut views, again)).unwrap()
    else {
        panic!()
    };
    assert_eq!(args, [result, Value::Number(0.0), Value::Object(a)]);
    let WorkStep::Run(CallStep::Call {
        callee: next,
        receiver,
        args: Arguments::Three(args),
        ..
    }) = ready(filter.resume(&mut views, &mut work, Ok(Value::Undefined))).unwrap()
    else {
        panic!()
    };
    assert_eq!((next, receiver), (callee, this));
    assert_eq!(args, [result, Value::Number(0.0), Value::Object(a)]);
}

/// A constructor may run before the first mapped item. Its return selects
/// the destination, not the function or receiver for a later callback.
#[test]
fn factory_mapping() {
    let mut budget = Budget::new(&Policy::default());
    let (mut heap, mut buffers, _, a) = array(&mut budget, Buffer::new(2, None).unwrap());
    ready(heap.reserve(&Local, &mut budget, 6, 7)).unwrap();
    let source = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    for (name, value) in [("length", 1.0), ("0", 4.0)] {
        let key = PropertyKey::String(heap.intern_str(&Local, &mut budget, name).unwrap());
        assert!(
            heap.define(
                &Local,
                &mut budget,
                source,
                key,
                Descriptor::data(Value::Number(value)).into()
            )
            .unwrap()
        );
    }
    let constructor = heap.intrinsic(Intrinsic::Uint8Array).unwrap();
    let mapper = heap.intrinsic(Intrinsic::Number).unwrap();
    let this = Value::Boolean(true);
    let call = Call {
        receiver: Value::Object(constructor),
        new_target: None,
        args: &[Value::Object(source), Value::Object(mapper), this],
    };
    let mut views = Views {
        host: &Local,
        budget: &mut budget,
        heap: &mut heap,
        buffers: &mut buffers,
        integers: &mut BigInts::new(),
    };

    let WorkStep::Run(CallStep::Forward { resume, .. }) =
        ready(Factory::From.begin(&mut views, call, |_, _, id| Ok(id == constructor))).unwrap()
    else {
        panic!()
    };
    let other = views.heap.intrinsic(Intrinsic::Boolean).unwrap();
    let replacement = [Value::Null, Value::Object(other), Value::Null];
    let WorkStep::Run(CallStep::Call {
        callee,
        receiver,
        args: Arguments::Two(args),
        resume: item,
    }) = ready(resume.resume(&mut views, &replacement, &mut [], Ok(Value::Object(a)))).unwrap()
    else {
        panic!()
    };
    assert_eq!(args, [Value::Number(4.0), Value::Number(0.0)]);
    assert_eq!((callee, receiver), (mapper, this));

    let mut peer = Budget::new(&Policy::default());
    let (mut other, mut storage, _, alias) = array(&mut peer, Buffer::new(2, None).unwrap());
    assert_eq!(alias, a);
    let fuel = peer.used(Resource::Fuel);
    let mut wrong = Views {
        host: &Local,
        budget: &mut peer,
        heap: &mut other,
        buffers: &mut storage,
        integers: &mut BigInts::new(),
    };
    let result = Ok(Value::Number(23.0));
    assert!(matches!(
        ready(item.resume(&mut wrong, &[], &mut [], result)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(peer.used(Resource::Fuel), fuel);
    assert!(
        matches!(ready(item.resume(&mut views, &[], &mut [], result)), Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Return(Value::Object(id))))) if id == a)
    );
}

/// A static factory retains IDs across construction, and a filter
/// across its predicate. Neither may publish a peer table's integer.
#[test]
fn constructor_and_predicate_keep_their_integers() {
    let mut budget = Budget::new(&Policy::default());
    let shape = Buffer::new(8, None).unwrap();
    let (mut heap, mut buffers, id, a) = elements(&mut budget, shape, ElementType::BigInt64);
    let constructor = heap.intrinsic(Intrinsic::BigInt64Array).unwrap();
    let mapper = heap.intrinsic(Intrinsic::Number).unwrap();
    let mut views = Views {
        host: &Local,
        budget: &mut budget,
        heap: &mut heap,
        buffers: &mut buffers,
        integers: &mut BigInts::new(),
    };
    let mut other = BigInts::new();
    let integer = ready(views.integers.intern64(views.host, views.budget, 7, true)).unwrap();
    let rival = ready(other.intern64(views.host, views.budget, 19, true)).unwrap();
    assert_eq!(integer.index(), rival.index());
    assert_ne!(integer, rival);
    let args = &[Value::BigInt(integer)];
    let call = Call {
        receiver: Value::Object(constructor),
        new_target: None,
        args,
    };
    let WorkStep::Run(CallStep::Forward { resume, .. }) =
        ready(Factory::Of.begin(&mut views, call, |_, _, target| Ok(target == constructor)))
            .unwrap()
    else {
        panic!()
    };
    let result = Value::Object(a);
    core::mem::swap(views.integers, &mut other);
    let fuel = views.budget.used(Resource::Fuel);
    for reply in [Ok(result), Err(result)] {
        assert!(matches!(
            ready(resume.resume(&mut views, args, &mut [], reply)),
            Err(Fault::InvalidState)
        ));
    }
    assert_eq!(views.budget.used(Resource::Fuel), fuel);
    assert_eq!(views.buffers.get(id).unwrap().1[0], 0);
    core::mem::swap(views.integers, &mut other);
    ready(resume.resume(&mut views, args, &mut [], Ok(result))).unwrap();
    assert_eq!(views.buffers.get(id).unwrap().1[0], 7);

    let call = Call {
        receiver: result,
        new_target: None,
        args: &[Value::Object(mapper)],
    };
    let WorkStep::Prepare { resume, .. } = ready(Method::Filter.begin(&mut views, call)).unwrap()
    else {
        panic!()
    };
    let mut scratch = [Value::Undefined];
    let WorkStep::Run(CallStep::Call { resume, .. }) =
        ready(resume.resume(&mut views, &mut scratch, Ok(Value::Undefined))).unwrap()
    else {
        panic!()
    };
    // A successful find returns the saved integer, whose ID names 19
    // instead of 7 when the payer switches integer tables.
    let find = Visit::select(TypedArrayMethod::Find).unwrap();
    let CallStep::Call { resume: visit, .. } = ready(find.begin(&mut views, call)).unwrap() else {
        panic!()
    };
    core::mem::swap(views.integers, &mut other);
    let fuel = views.budget.used(Resource::Fuel);
    for reply in [Ok(Value::Boolean(true)), Err(result)] {
        let step = ready(visit.resume(&mut views, reply));
        assert!(matches!(step, Err(Fault::InvalidState)), "{step:?}");
        assert!(matches!(
            ready(resume.resume(&mut views, &mut scratch, reply)),
            Err(Fault::InvalidState)
        ));
    }
    assert_eq!(views.budget.used(Resource::Fuel), fuel);
    assert_eq!(scratch, [Value::Undefined]);
    core::mem::swap(views.integers, &mut other);
    let CallStep::Complete(BuiltinStep::Return(value)) =
        ready(visit.resume(&mut views, Ok(Value::Boolean(true)))).unwrap()
    else {
        panic!()
    };
    assert_eq!(value, Value::BigInt(integer));
    let WorkStep::Run(CallStep::Complete(BuiltinStep::Return(Value::Object(copy)))) =
        ready(resume.resume(&mut views, &mut scratch, Ok(Value::Boolean(true)))).unwrap()
    else {
        panic!()
    };
    let copy = views.indexed(copy).unwrap().backing.id;
    assert_eq!(views.buffers.get(copy).unwrap().1[0], 7);
}

/// A detached predicate is not a GC root. Relocating 19n over its saved
/// 7n must invalidate the reply; a fresh traversal still reads the array.
#[test]
fn compaction_retires_detached_predicates() {
    use jillclimb_gc::{Gc, GcSlot};

    let mut budget = Budget::new(&Policy::default());
    let shape = Buffer::new(8, None).unwrap();
    let (mut heap, mut buffers, _, a) = elements(&mut budget, shape, ElementType::BigInt64);
    let callee = heap.intrinsic(Intrinsic::Number).unwrap();
    let mut views = Views {
        host: &Local,
        budget: &mut budget,
        heap: &mut heap,
        buffers: &mut buffers,
        integers: &mut BigInts::new(),
    };
    let first = ready(views.integers.intern64(&Local, views.budget, 7, true)).unwrap();
    let last = ready(views.integers.intern64(&Local, views.budget, 19, true)).unwrap();
    views.set(a, Index::At(0), Value::BigInt(first)).unwrap();
    let call = Call {
        receiver: Value::Object(a),
        new_target: None,
        args: &[Value::Object(callee)],
    };
    let find = Visit::select(TypedArrayMethod::Find).unwrap();
    let CallStep::Call { resume, .. } = ready(find.begin(&mut views, call)).unwrap() else {
        panic!()
    };
    let mut scratch = [GcSlot::default(); 3];
    let mut gc = Gc::new(&mut scratch, [0, 0, 0, 0, 0, 3, 0, 0], &|| false).unwrap();
    let trace = views.integers.gc_roots(&mut gc).unwrap();
    gc.bigint(last).unwrap();
    while gc.pop().unwrap().is_some() {}
    gc.plan().unwrap();
    trace.compact(&mut gc, views.budget).unwrap();
    let rival = ready(views.integers.intern64(&Local, views.budget, 19, true)).unwrap();
    assert_eq!(first.index(), rival.index());
    assert_ne!(first, rival);
    let reply = Ok(Value::Boolean(true));
    let fuel = views.budget.used(Resource::Fuel);
    let result = ready(resume.resume(&mut views, reply));
    assert!(matches!(result, Err(Fault::InvalidState)), "{result:?}");
    assert_eq!(views.budget.used(Resource::Fuel), fuel);
    let CallStep::Call { resume, .. } = ready(find.begin(&mut views, call)).unwrap() else {
        panic!()
    };
    let CallStep::Complete(BuiltinStep::Return(value)) =
        ready(resume.resume(&mut views, reply)).unwrap()
    else {
        panic!()
    };
    let seven = ready(views.integers.intern64(&Local, views.budget, 7, true)).unwrap();
    assert_ne!(seven, first);
    assert_eq!(value, Value::BigInt(seven));
}
