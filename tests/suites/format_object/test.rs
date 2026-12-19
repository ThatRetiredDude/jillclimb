#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_date_style::{Mode, Options, Settings};
use jillclimb_format_object::bound;
use jillclimb_heap::{ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::Kind;
use jillclimb_value::{ObjectId, PropertyKey, Value};

fn formatters(budget: &mut Budget) -> (OwnedHeap<Local>, [ObjectId; 3]) {
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, budget)).unwrap();
    ready(heap.reserve(&Local, budget, 4, 2)).unwrap();
    let locale = heap.intern_str(&Local, budget, "en").unwrap();
    let date = ObjectKind::DateTimeFormat {
        locale,
        options: Options::resolve(Settings::default(), Mode::Constructor).unwrap(),
        bound: None,
    };
    let number = ObjectKind::NumberFormat {
        locale,
        options: jillclimb_number_style::Options::default(),
        bound: None,
    };
    let collator = ObjectKind::Collator {
        options: Default::default(),
        bound: None,
    };
    let ids = [date, number, collator]
        .map(|kind| heap.create_object(&Local, budget, kind, None).unwrap());
    (heap, ids)
}

/// Each formatter caches one non-constructable function, with the expected
/// original prototype, length, name and property attributes.
#[test]
fn identity_and_attributes() {
    let mut budget = Budget::new(&Policy::default());
    let (mut heap, ids) = formatters(&mut budget);
    let functions = ids.map(|id| {
        let function = ready(bound(&Local, &mut budget, &mut heap, id)).unwrap();
        assert_eq!(
            ready(bound(&Local, &mut budget, &mut heap, id)).unwrap(),
            function
        );
        assert_eq!(heap.kind(function).unwrap(), ObjectKind::FormatFunction(id));
        assert!(heap.kind(function).unwrap().is_callable());
        assert!(!heap.kind(id).unwrap().is_callable());
        assert_eq!(
            heap.prototype(function).unwrap(),
            Some(heap.intrinsic(Intrinsic::FunctionPrototype).unwrap())
        );
        let empty = heap.find(&Local, &mut budget, &[]).unwrap().unwrap();
        for (name, expected) in [
            (
                "length",
                Value::Number(if id == ids[2] { 2.0 } else { 1.0 }),
            ),
            ("name", Value::String(empty)),
        ] {
            let name = heap
                .find(
                    &Local,
                    &mut budget,
                    &name.encode_utf16().collect::<Vec<_>>(),
                )
                .unwrap()
                .unwrap();
            let property = heap
                .own(&Local, &mut budget, function, PropertyKey::String(name))
                .unwrap()
                .unwrap();
            assert!(property.configurable && !property.enumerable);
            assert!(matches!(property.kind,Kind::Data{writable:false,value} if value==expected));
        }
        function
    });
    assert_ne!(functions[0], functions[1]);
    for (owner, function) in ids.into_iter().zip(functions) {
        let callable = ObjectKind::FormatFunction(ids[1]);
        for kind in [callable, heap.kind(owner).unwrap()] {
            assert!(matches!(
                heap.create_object(&Local, &mut budget, kind, None),
                Err(Fault::InvalidState)
            ));
        }
        assert!(matches!(
            heap.replace_kind(&Local, &mut budget, function, callable),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            heap.batch()
                .commit_kind(&Local, &mut budget, owner, ObjectKind::Ordinary),
            Err(Fault::InvalidState)
        ));
        assert_eq!(
            ready(bound(&Local, &mut budget, &mut heap, owner)).unwrap(),
            function
        );
    }
}

/// Exhaustion between constructing the function and installing its
/// properties cannot publish an incomplete callable or cache entry.
#[test]
fn atomic_install() {
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let (mut heap, [id, ..]) = formatters(&mut budget);
    let original = heap.kind(id).unwrap();
    ready(heap.reserve(&Local, &mut budget, 6, 10)).unwrap();
    let Limit::Finite(limit) = policy.limit(Resource::Fuel) else {
        panic!("expected finite default");
    };
    let burn = limit - budget.used(Resource::Fuel) - 2;
    budget.charge(&Local, Resource::Fuel, burn).unwrap();
    assert!(matches!(
        ready(bound(&Local, &mut budget, &mut heap, id)),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    assert_eq!(heap.kind(id).unwrap(), original);
}
