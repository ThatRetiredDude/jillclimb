//! Native traversal and resumption with checked argument windows.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bigint_store::BigInts;
use jillclimb_binary::ElementType;
use jillclimb_buffers::Buffers;
use jillclimb_call::{Arguments, BuiltinStep, CallStep};
use jillclimb_heap::ObjectKind;
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault, Policy};
use jillclimb_typed_array::{Buffer, TypedArray};
use jillclimb_typed_index::Index;
use jillclimb_typed_items::{Items, Source};
use jillclimb_value::Value;
use jillclimb_view_access::Views;

/// A mapper sees a missing element after shrink. Its return is written
/// using the current bounds, even if the target aliases the source.
#[test]
fn mapped_alias_uses_live_bounds() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 2, 0)).unwrap();
        let mut buffers = Buffers::new();
        let shape = Buffer::new(2, Some(4)).unwrap();
        let id = ready(buffers.prepare(&Local, &mut budget, shape))
            .unwrap()
            .commit()
            .unwrap();
        let buffer = heap
            .create_object(&Local, &mut budget, ObjectKind::ArrayBuffer(id), None)
            .unwrap();
        let view = TypedArray::new(ElementType::Uint8, shape, 0, None).unwrap();
        let a = heap
            .create_object(
                &Local,
                &mut budget,
                ObjectKind::TypedArray { buffer, view },
                None,
            )
            .unwrap();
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
        let step = ready(resume.resume(&mut views, &[], mapper, Ok(Value::Number(7.0)))).unwrap();
        let CallStep::Call {
            args: Arguments::Three(args),
            resume,
            ..
        } = step
        else {
            panic!("{step:?}");
        };
        assert_eq!(
            args,
            [Value::Undefined, Value::Number(1.0), Value::Object(a)]
        );
        assert_eq!(
            ready(views.get(a, Index::At(0))).unwrap(),
            Some(Value::Number(7.0))
        );
        ready(views.buffers.resize(&Local, views.budget, id, shape)).unwrap();
        let done = ready(resume.resume(&mut views, &[], mapper, Ok(Value::Number(8.0)))).unwrap();
        assert!(
            matches!(done, CallStep::Complete(BuiltinStep::Return(Value::Object(target))) if target == a)
        );
        assert_eq!(
            ready(views.get(a, Index::At(1))).unwrap(),
            Some(Value::Number(8.0))
        );
    }
}
