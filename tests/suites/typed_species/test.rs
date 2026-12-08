//! Checks for construction by a typed-array factory.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bigint_store::BigInts;
use jillclimb_binary::ElementType;
use jillclimb_buffers::Buffers;
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind, Source};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Policy};
use jillclimb_typed_create::Creation;
use jillclimb_typed_species::construct;
use jillclimb_value::Value;
use jillclimb_view_access::Views;

/// From and of impose a minimum length and require live internal slots,
/// but they have no exemplar to constrain the element content type.
#[test]
fn explicit_constructor_result() {
    let mut budget = Budget::new(&Policy::default());
    let mut views = Views {
        host: &Local,
        heap: &mut ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap(),
        budget: &mut budget,
        buffers: &mut Buffers::new(),
        integers: &mut BigInts::new(),
    };
    let callee = views.heap.intrinsic(Intrinsic::Object).unwrap();
    let step = construct(&mut views, callee, Length::new(1).unwrap()).unwrap();
    let CallStep::Forward {
        new_target,
        args: Source::Values(Arguments::One(len)),
        resume,
        ..
    } = step
    else {
        panic!("{step:?}")
    };
    assert_eq!(new_target, Some(callee));
    assert_eq!(len, Value::Number(1.0));
    for (element, prototype) in [
        (ElementType::Int8, Intrinsic::Int8ArrayPrototype),
        (ElementType::BigUint64, Intrinsic::BigUint64ArrayPrototype),
    ] {
        for length in [0, 1, 2] {
            let plan = Creation::Allocate {
                prototype: views.heap.intrinsic(prototype).unwrap(),
                element,
                length,
                source: jillclimb_typed_create::Source::Zeros,
            };
            let id = ready(plan.finish(&mut views)).unwrap();
            let value = Value::Object(id);
            let result = ready(resume.resume(&mut views, Ok(value))).unwrap();
            let CallStep::Complete(actual) = result else {
                panic!("{result:?}")
            };
            let error = BuiltinStep::Error(ErrorKind::Type);
            if length == 0 {
                assert_eq!(actual, error);
            } else {
                assert_eq!(actual, BuiltinStep::Return(value));
            }
            let backing = views.indexed(id).unwrap().backing.id;
            views.buffers.detach(&Local, views.budget, backing).unwrap();
            let result = ready(resume.resume(&mut views, Ok(value))).unwrap();
            assert!(matches!(
                result,
                CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
            ));
        }
    }
}
