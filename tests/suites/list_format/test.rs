#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_heap::ObjectKind;
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_list_format::{Output, render};
use jillclimb_list_style::Format;
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_value::{StringId, Value};

/// A late invalid handle must fail before constructing any output, and
/// every fuel cutoff must leave the original list and published heap intact.
#[test]
fn interrupted_render() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 100, 1024)).unwrap();
        let lone = heap.intern(&Local, &mut budget, &[0xd800]).unwrap();
        let empty = heap.intern(&Local, &mut budget, &[]).unwrap();
        let items = [
            Value::String(lone),
            Value::String(empty),
            Value::String(lone),
        ];
        let format = Format::default();
        for output in [Output::Text, Output::Parts] {
            let slots = heap.slot_count().unwrap();
            for invalid in [Value::Undefined, Value::String(StringId::new(slots))] {
                let values = [items[0], items[1], invalid];
                assert!(matches!(
                    ready(render(
                        &Local,
                        &mut budget,
                        &mut heap,
                        format,
                        output,
                        &values
                    )),
                    Err(Fault::InvalidState)
                ));
                assert_eq!(heap.slot_count().unwrap(), slots);
            }
            let mut spent = 0;
            let (heap, result) = loop {
                policy.set(Resource::Fuel, Limit::Finite(spent));
                let mut trial = Budget::new(&policy);
                let mut heap = ready(heap.duplicate(&Local, trial.host_setup().budget())).unwrap();
                match ready(render(
                    &Local, &mut trial, &mut heap, format, output, &items,
                )) {
                    Ok(value) => {
                        assert_eq!(trial.used(Resource::Fuel), spent);
                        break (heap, value);
                    }
                    Err(Fault::Exhausted(Resource::Fuel)) => {
                        assert_eq!(heap.slot_count().unwrap(), slots);
                        assert_eq!(heap.string(lone).unwrap(), [0xd800]);
                        assert!(heap.string(empty).unwrap().is_empty());
                        spent += 1;
                        assert!(spent < 8192);
                    }
                    Err(error) => panic!("unexpected fault {error:?}"),
                }
            };
            match output {
                Output::Text => {
                    let Value::String(id) = result else {
                        panic!("{result:?}")
                    };
                    let mut expected = vec![0xd800];
                    expected.extend(", , and ".encode_utf16());
                    expected.push(0xd800);
                    assert_eq!(heap.string(id).unwrap(), expected);
                }
                Output::Parts => {
                    let Value::Object(id) = result else {
                        panic!("{result:?}")
                    };
                    assert_eq!(
                        heap.kind(id).unwrap(),
                        ObjectKind::Array {
                            length: 5,
                            writable: true
                        }
                    );
                }
            }
        }
    }
}
