//! Template identities and descriptors created from public compiler output.
#![forbid(unsafe_code)]
#![cfg(test)]

use bytecode::{Instruction, Program, Target};
use heap::{Heap, Integrity, ObjectKind, TemplateSite};
use host::{Local, run};
use intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb::{CompileOptions, Policy, compile};
use policy::{Budget, Fault, Limit, Resource};
use programs::CodeId;
use property::Kind;
use template::get;
use value::{ObjectId, PropertyKey, Value};

fn setup(policy: &Policy) -> (Heap<Local>, Budget) {
    let mut budget = Budget::new(policy);
    let mut heap = Heap::new();
    let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 1;
    run(heap.reserve(&Local, &mut budget, slots, 0)).unwrap();
    heap.initialize_roots(&Local, &mut budget).unwrap();
    let prototype = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Array {
                length: 0,
                writable: true,
            },
            None,
        )
        .unwrap();
    heap.install_intrinsic(Intrinsic::ArrayPrototype, prototype)
        .unwrap();
    (heap, budget)
}

fn program(source: &str) -> (Program<Vec<u8>>, Vec<Target>) {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    let sites = (0..code.layout().instructions)
        .map(Target)
        .filter(|&target| matches!(code.instruction(target), Some(Instruction::Template { .. })))
        .collect();
    (code, sites)
}

fn own(heap: &Heap<Local>, budget: &mut Budget, object: ObjectId, name: &str) -> Value {
    let units: Vec<_> = name.encode_utf16().collect();
    let key = heap.find(&Local, budget, &units).unwrap().unwrap();
    let d = heap
        .own(&Local, budget, object, PropertyKey::String(key))
        .unwrap()
        .unwrap();
    assert!(!d.configurable);
    assert_eq!(d.enumerable, name != "raw");
    let Kind::Data {
        value,
        writable: false,
    } = d.kind
    else {
        panic!("expected immutable data");
    };
    value
}

/// Equal text at two sites or in distinct programs yields distinct arrays.
/// Both arrays inherit from this realm's Array.prototype and are frozen.
#[test]
fn identity_and_properties() {
    let (code, sites) = program(r"f`\uD800${0}\xZ`; f`\uD800${0}\xZ`");
    let [first, second] = sites[..] else {
        panic!("expected two sites")
    };
    let (mut heap, mut budget) = setup(&Policy::default());
    let cooked = run(get(&Local, &mut budget, &mut heap, &code, CodeId(0), first)).unwrap();
    let Value::Object(raw) = own(&heap, &mut budget, cooked, "raw") else {
        panic!("missing raw array")
    };
    assert_ne!(cooked, raw);
    for array in [cooked, raw] {
        assert_eq!(
            heap.kind(array).unwrap(),
            ObjectKind::Array {
                length: 2,
                writable: false
            }
        );
        assert_eq!(
            heap.prototype(array).unwrap(),
            Some(heap.intrinsic(Intrinsic::ArrayPrototype).unwrap())
        );
        assert!(
            heap.test_integrity(&Local, &mut budget, array, Integrity::Frozen)
                .unwrap()
        );
    }
    let Value::String(id) = own(&heap, &mut budget, cooked, "0") else {
        panic!("lost surrogate")
    };
    assert_eq!(heap.string(id).unwrap(), [0xd800]);
    assert_eq!(own(&heap, &mut budget, cooked, "1"), Value::Undefined);
    for (index, expected) in [("0", r"\uD800"), ("1", r"\xZ")] {
        let Value::String(id) = own(&heap, &mut budget, raw, index) else {
            panic!("expected raw text")
        };
        assert!(
            heap.string(id)
                .unwrap()
                .iter()
                .copied()
                .eq(expected.encode_utf16())
        );
    }
    let other = run(get(
        &Local,
        &mut budget,
        &mut heap,
        &code,
        CodeId(0),
        second,
    ))
    .unwrap();
    let separate = run(get(&Local, &mut budget, &mut heap, &code, CodeId(1), first)).unwrap();
    assert_ne!(other, cooked);
    assert_ne!(separate, cooked);
    assert_ne!(separate, other);
    assert_eq!(
        cooked,
        run(get(&Local, &mut budget, &mut heap, &code, CodeId(0), first)).unwrap()
    );
    assert!(matches!(
        run(get(
            &Local,
            &mut budget,
            &mut heap,
            &code,
            CodeId(0),
            Target(u32::MAX)
        )),
        Err(Fault::InvalidState)
    ));
}

/// The reserved capacity includes decimal property keys above index nine.
#[test]
fn decimal_indices() {
    let source = format!("tag`{}end`", "${0}".repeat(12));
    let (code, sites) = program(&source);
    let (mut heap, mut budget) = setup(&Policy::default());
    let cooked = run(get(
        &Local,
        &mut budget,
        &mut heap,
        &code,
        CodeId(0),
        sites[0],
    ))
    .unwrap();
    let Value::String(id) = own(&heap, &mut budget, cooked, "12") else {
        panic!("missing final part")
    };
    assert!(
        heap.string(id)
            .unwrap()
            .iter()
            .copied()
            .eq("end".encode_utf16())
    );
}

/// At every fuel boundary, a partially built pair leaves both the site and
/// its interned strings unpublished. Exactly the measured cost succeeds.
#[test]
fn fuel_rollback() {
    let (code, sites) = program("tag`new${0}value`");
    let target = sites[0];
    let site = TemplateSite {
        program: 0,
        target: target.0,
    };
    for mut policy in [Policy::default(), Policy::permissive()] {
        let (mut heap, mut budget) = setup(&policy);
        run(heap.reserve(&Local, &mut budget, 20, 30)).unwrap();
        let before = budget.used(Resource::Fuel);
        run(get(
            &Local,
            &mut budget,
            &mut heap,
            &code,
            CodeId(0),
            target,
        ))
        .unwrap();
        let total = budget.used(Resource::Fuel);
        for limit in before..=total {
            policy.set(Resource::Fuel, Limit::Finite(limit));
            let (mut heap, mut budget) = setup(&policy);
            run(heap.reserve(&Local, &mut budget, 20, 30)).unwrap();
            let result = run(get(
                &Local,
                &mut budget,
                &mut heap,
                &code,
                CodeId(0),
                target,
            ));
            let mut inspection = Budget::new(&Policy::default());
            let published = heap.template(&Local, &mut inspection, site).unwrap();
            if limit == total {
                assert_eq!(published, Some(result.unwrap()));
            } else {
                assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
                assert!(published.is_none());
                assert!(
                    heap.find(&Local, &mut inspection, &[110, 101, 119])
                        .unwrap()
                        .is_none()
                );
            }
        }
    }
}
