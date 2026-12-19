#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{BuiltinStep, Call, CallStep, WorkStep};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_policy::{Budget, Fault, Policy, Resource};
use jillclimb_value::Value;

/// Require the requested extent and exact parent indices after
/// growth. Returning to a parent clears the used register triple.
#[test]
fn cursor_windows() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let BuiltinStep::Return(Value::Object(a)) = ready(jillclimb_array_species::array_create(
            &Local,
            &mut budget,
            &mut heap,
            1,
            None,
        ))
        .unwrap() else {
            panic!("array")
        };
        assert!(
            ready(jillclimb_array_write::define(
                &Local,
                &mut budget,
                &mut heap,
                a,
                0,
                Value::Object(a)
            ))
            .unwrap()
        );
        let call = Call {
            receiver: Value::Object(a),
            new_target: None,
            args: &[Value::Number(2.0)],
        };
        let WorkStep::Prepare {
            slots,
            resume: first,
        } = ready(jillclimb_array_flat::begin(
            &Local,
            &mut budget,
            &mut heap,
            jillclimb_array_flat::Method::Flat,
            call,
        ))
        .unwrap()
        else {
            panic!("initial window")
        };
        assert_eq!(slots, 3);
        // A work window is writable only by its own heap and budget.
        let mut foreign = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let mut other = Budget::new(&policy);
        let mut window = [Value::Null; 3];
        for (payer, owner) in [(&mut budget, &mut foreign), (&mut other, &mut heap)] {
            let fuel = payer.used(Resource::Fuel);
            let reply = ready(jillclimb_array_flat::resume(
                &Local,
                payer,
                owner,
                &mut window,
                first,
                Ok(Value::Undefined),
            ));
            assert!(matches!(reply, Err(Fault::InvalidState)), "{reply:?}");
            assert_eq!(window, [Value::Null; 3]);
            assert_eq!(payer.used(Resource::Fuel), fuel);
        }
        let mut next = |window: &mut [Value], resume, value| {
            ready(jillclimb_array_flat::resume(
                &Local,
                &mut budget,
                &mut heap,
                window,
                resume,
                Ok(value),
            ))
        };
        for count in [0, slots - 1, slots + 1] {
            assert!(matches!(
                next(&mut vec![Value::Undefined; count], first, Value::Undefined),
                Err(Fault::Capacity)
            ));
        }
        let mut window = [Value::Undefined; 6];
        assert!(matches!(
            next(&mut window[..3], first, Value::Null),
            Err(Fault::InvalidState)
        ));
        let WorkStep::Prepare {
            slots,
            resume: second,
        } = next(&mut window[..3], first, Value::Undefined).unwrap()
        else {
            panic!("grown window")
        };
        assert_eq!(slots, 6);
        assert_eq!(
            window[..3],
            [Value::Object(a), Value::Number(1.0), Value::Number(1.0)]
        );
        for bad in [
            Value::Undefined,
            Value::Number(f64::NAN),
            Value::Number(0.0),
            Value::Number(0.5),
            Value::Number(2.0),
        ] {
            let mut corrupt = window;
            corrupt[2] = bad;
            assert!(matches!(
                next(&mut corrupt, second, Value::Undefined),
                Err(Fault::InvalidState)
            ));
        }
        let result = next(&mut window, second, Value::Undefined).unwrap();
        assert!(matches!(
            result,
            WorkStep::Run(CallStep::Complete(BuiltinStep::Return(Value::Object(_))))
        ));
        assert_eq!(window, [Value::Undefined; 6]);
    }
}
