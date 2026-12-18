//! Argument extraction from dense arrays and arrays with observable reads.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use jillclimb::{CompileOptions, Realm, compile};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_host::{Local, run};
use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_property::Descriptor;
use jillclimb_value::{PropertyKey, Value};

struct Probe(AtomicUsize);

impl Host for Probe {
    type Error = <Local as Host>::Error;

    fn cancelled(&self) -> bool {
        self.0
            .fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1))
            .is_err()
    }
}

impl HeapHost for Probe {
    type HeapSlots = <Local as HeapHost>::HeapSlots;
    type StringUnits = <Local as HeapHost>::StringUnits;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
        Local.heap_slots(count).await
    }

    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        Local.string_units(count).await
    }
}

fn check(script: &str) {
    let program = run(compile(
        &Local,
        script,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Appending and forwarding a block of code points fits the default fuel
/// quota. Reusing a truncated array cannot expose any previous value.
#[test]
fn code_point_blocks() {
    check(include_str!("cases/code_point_blocks.js"));
}

/// The captured length survives a shrinking getter. Later Get operations see
/// the changed prototype and inherited setters still receive the array.
#[test]
fn ordered_effects() {
    check(include_str!("cases/ordered_effects.js"));
}

/// Partial shrink stops at the highest fixed index. Freezing length rejects
/// new indices without hiding noncanonical names or symbols.
#[test]
fn fixed_indices() {
    check(include_str!("cases/fixed_indices.js"));
}

/// Validate and charge before copying. Every cancellation point leaves
/// guest storage intact, even when fuel is unlimited.
#[test]
fn copy_boundaries() {
    let host = Probe(AtomicUsize::new(usize::MAX));
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    run(heap.reserve(&host, &mut budget, 16, 16)).unwrap();
    let array = heap
        .create_object(
            &host,
            &mut budget,
            ObjectKind::Array {
                length: 0,
                writable: true,
            },
            None,
        )
        .unwrap();
    let values = [Value::Object(array), Value::Undefined, Value::Number(-0.0)];
    for (index, value) in values.iter().enumerate() {
        let key = heap
            .intern_str(&host, &mut budget, &index.to_string())
            .unwrap();
        assert!(
            heap.define(
                &host,
                &mut budget,
                array,
                PropertyKey::String(key),
                Descriptor::data(*value).into()
            )
            .unwrap()
        );
    }
    let mut window = [Value::Null; 3];
    let start = host.0.load(Relaxed);
    let before = budget.used(Resource::Fuel);
    assert!(
        heap.try_copy_dense_array(&host, &mut budget, array, &mut window)
            .unwrap()
    );
    let polls = start - host.0.load(Relaxed);
    let cost = budget.used(Resource::Fuel) - before;
    assert_eq!(cost, 1 + 2 * values.len());
    for preset in [Policy::default(), Policy::permissive()] {
        for permitted in 0..polls {
            host.0.store(permitted, Relaxed);
            let mut meter = Budget::new(&preset);
            assert!(matches!(
                heap.try_copy_dense_array(&host, &mut meter, array, &mut window),
                Err(Fault::Cancelled)
            ));
        }
        host.0.store(usize::MAX, Relaxed);
        let mut limits = preset;
        for fuel in 0..=cost {
            limits.set(Resource::Fuel, Limit::Finite(fuel));
            let mut meter = Budget::new(&limits);
            window.fill(Value::Null);
            let result = heap.try_copy_dense_array(&host, &mut meter, array, &mut window);
            if fuel < cost {
                assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
                assert_eq!(window, [Value::Null; 3]);
            } else {
                assert!(result.unwrap());
                for (actual, expected) in window.iter().zip(values) {
                    assert!(actual.same_value(expected));
                }
            }
        }
    }
    let key = heap.intern_str(&host, &mut budget, "0").unwrap();
    assert!(
        heap.delete(&host, &mut budget, array, PropertyKey::String(key))
            .unwrap()
    );
    window.fill(Value::Null);
    assert!(
        !heap
            .try_copy_dense_array(&host, &mut budget, array, &mut window)
            .unwrap()
    );
    assert_eq!(window, [Value::Null; 3]);
}
