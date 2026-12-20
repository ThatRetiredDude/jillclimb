//! Template identities and descriptors created from public compiler output.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::error::Error as _;

use jillclimb::{
    CompileError, CompileOptions, Goal, LiteralSyntax, Policy, Realm, SyntaxCause, ValueHandle,
    compile, parse,
};
use jillclimb_bytecode::{Instruction, Program, Target};
use jillclimb_heap::{Heap, Integrity, ObjectKind, OwnedHeap, TemplateSite};
use jillclimb_host::{Local, run};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Resource};
use jillclimb_programs::Programs;
use jillclimb_property::Kind;
use jillclimb_template::get;
use jillclimb_value::{ObjectId, PropertyKey, Value};

fn setup(policy: &Policy) -> (OwnedHeap<Local>, OwnedBudget) {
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
    (code.into_program(), sites)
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
    let (code, sites) = program(include_str!("cases/identity_and_properties.js"));
    let [first, second] = sites[..] else {
        panic!("expected two sites")
    };
    let (mut heap, mut budget) = setup(&Policy::default());
    let mut programs = Programs::new();
    let script = run(programs.retain(&Local, &mut budget, &code)).unwrap();
    programs.link_heap(&budget, &mut heap).unwrap();
    let cooked = run(get(
        &Local,
        &mut budget,
        &mut heap,
        &programs,
        script,
        first,
    ))
    .unwrap();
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
        &programs,
        script,
        second,
    ))
    .unwrap();
    let next = run(programs.retain(&Local, &mut budget, &code)).unwrap();
    let separate = run(get(&Local, &mut budget, &mut heap, &programs, next, first)).unwrap();
    assert_ne!(other, cooked);
    assert_ne!(separate, cooked);
    assert_ne!(separate, other);
    assert_eq!(
        cooked,
        run(get(
            &Local,
            &mut budget,
            &mut heap,
            &programs,
            script,
            first
        ))
        .unwrap()
    );
    assert!(matches!(
        run(get(
            &Local,
            &mut budget,
            &mut heap,
            &programs,
            script,
            Target(u32::MAX)
        )),
        Err(Fault::InvalidState)
    ));
}

/// The reserved capacity includes decimal property keys above index nine.
#[test]
fn decimal_indices() {
    let source = format!(
        include_str!("cases/decimal_indices.js.in"),
        "${0}".repeat(12)
    );
    let (code, sites) = program(&source);
    let (mut heap, mut budget) = setup(&Policy::default());
    let mut programs = Programs::new();
    let script = run(programs.retain(&Local, &mut budget, &code)).unwrap();
    programs.link_heap(&budget, &mut heap).unwrap();
    let cooked = run(get(
        &Local,
        &mut budget,
        &mut heap,
        &programs,
        script,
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
    let (code, sites) = program(include_str!("cases/fuel_rollback.js"));
    let target = sites[0];
    let site = TemplateSite {
        program: 0,
        target: target.0,
    };
    for mut policy in [Policy::default(), Policy::permissive()] {
        let (mut heap, mut budget) = setup(&policy);
        let mut programs = Programs::new();
        let script = run(programs.retain(&Local, &mut budget, &code)).unwrap();
        programs.link_heap(&budget, &mut heap).unwrap();
        run(heap.reserve(&Local, &mut budget, 20, 30)).unwrap();
        let before = budget.used(Resource::Fuel);
        run(get(
            &Local,
            &mut budget,
            &mut heap,
            &programs,
            script,
            target,
        ))
        .unwrap();
        let total = budget.used(Resource::Fuel);
        for limit in before..=total {
            policy.set(Resource::Fuel, Limit::Finite(limit));
            let (mut heap, mut budget) = setup(&policy);
            let mut programs = Programs::new();
            let script = run(programs.retain(&Local, &mut budget, &code)).unwrap();
            programs.link_heap(&budget, &mut heap).unwrap();
            run(heap.reserve(&Local, &mut budget, 20, 30)).unwrap();
            let slots = heap.slot_count().unwrap();
            let result = run(get(
                &Local,
                &mut budget,
                &mut heap,
                &programs,
                script,
                target,
            ));
            if limit == total {
                let mut inspection = budget.host_setup();
                let published = run(heap.template(&Local, inspection.budget(), site)).unwrap();
                assert_eq!(published, Some(result.unwrap()));
            } else {
                assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
                // Site registration and each new string need a fresh slot.
                assert_eq!(heap.slot_count().unwrap(), slots);
                assert!(!heap.has_work());
                assert!(matches!(
                    run(heap.template(&Local, &mut budget, site)),
                    Err(Fault::Exhausted(Resource::Fuel))
                ));
            }
        }
    }
}

/// Guest calls receive the saved method base and unconverted substitutions
/// in evaluation order. Distinct sites have distinct frozen arrays.
#[test]
fn tagged_execution() {
    let policy = Policy::default();
    for source in [
        include_str!("cases/tagged_execution.js"),
        include_str!("cases/tagged_execution_2.js"),
        include_str!("cases/tagged_execution_3.js"),
        include_str!("cases/tagged_execution_4.js"),
        include_str!("cases/tagged_execution_5.js"),
        include_str!("cases/tagged_execution_6.js"),
        include_str!("cases/tagged_execution_7.js"),
    ] {
        let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        for _ in 0..2 {
            let result = run(Realm::new(&Local, &policy).execute(&code));
            assert!(
                matches!(result, Ok(Value::Boolean(true))),
                "{source}: {result:?}"
            );
        }
    }
}

/// The identity belongs to retained code, even after the original program
/// is dropped and another script has been evaluated in the same realm.
#[test]
fn retained_site() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let source = include_str!("cases/retained_site.js");
    let mut functions = Vec::new();
    for _ in 0..2 {
        let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let Some(f) = run(realm.execute_object(&code)).unwrap() else {
            panic!("expected closure");
        };
        functions.push(f);
    }
    let call = |f| run(realm.call(f, ValueHandle::Undefined, &[])).unwrap();
    let first = call(functions[0]);
    assert!(first.object().is_some());
    assert_ne!(first, call(functions[1]));
    assert_eq!(first, call(functions[0]));
}

/// Only a rejected token carries a scanner cause. Both entry points retain
/// the original error and UTF-8 offset after the source has been discarded.
#[test]
fn literal_causes() {
    for policy in [Policy::default(), Policy::permissive()] {
        for goal in [Goal::Script, Goal::Module] {
            let options = CompileOptions {
                goal,
                strict: false,
            };
            for (prefix, token, expected) in [
                (
                    "/*🪐*/ ",
                    r"'private\u{110000}",
                    Some(LiteralSyntax::Escape),
                ),
                (
                    "/*🪐*/ ",
                    r"`private\u{110000}",
                    Some(LiteralSyntax::Unterminated),
                ),
                ("`🪐${1", "}private", Some(LiteralSyntax::Unterminated)),
                ("/*🪐*/ ", r"`private\u{110000}`", None),
                ("/*🪐*/ ", "#", None),
                ("/*🪐*/ ", "0x", None),
            ] {
                let source = format!("{prefix}{token}");
                let parsed = run(parse(&Local, &source, options, &policy)).err().unwrap();
                let compiled = run(compile(&Local, &source, options, &policy))
                    .err()
                    .unwrap();
                drop(source);
                for err in [parsed, compiled] {
                    let CompileError::Syntax { offset, cause } = err else {
                        panic!("{err}")
                    };
                    assert_eq!(offset, prefix.len());
                    assert_eq!(cause, expected.map(SyntaxCause::Literal));
                    let detail = match expected {
                        None => "",
                        Some(LiteralSyntax::Escape) => ": invalid string escape",
                        Some(LiteralSyntax::Unterminated) => ": unterminated string or template",
                        Some(LiteralSyntax::Delimiter) => {
                            ": expected a string or template delimiter"
                        }
                    };
                    assert_eq!(
                        err.to_string(),
                        format!("JavaScript syntax error at byte {offset}{detail}")
                    );
                    assert!(!format!("{err:?}").contains("private"));
                    if let Some(cause) = cause {
                        let leaf = err.source().unwrap();
                        assert_eq!(leaf.downcast_ref::<LiteralSyntax>(), expected.as_ref());
                        assert_eq!(
                            cause.source().unwrap().downcast_ref::<LiteralSyntax>(),
                            expected.as_ref()
                        );
                        assert_eq!(cause.to_string(), leaf.to_string());
                        assert!(leaf.source().is_none());
                    } else {
                        assert!(err.source().is_none());
                    }
                }
            }
        }
    }
}

/// Eval raises an ordinary guest `SyntaxError` for a failed scan.
/// A complete tagged template with the same escape delivers its raw units.
#[test]
fn guest_literal_errors() {
    let source = include_str!("cases/guest_literal_errors.js");
    let policy = Policy::default();
    let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(
        run(Realm::new(&Local, &policy).execute(&code)).unwrap(),
        Value::Boolean(true)
    );
}

/// Neither a second payer nor another table sharing the payer can claim a site,
/// even before its first access.
#[test]
fn same_site_in_foreign_code() {
    let (left, sites) = program(include_str!("cases/same_site_in_foreign_code.js"));
    let (peer, targets) = program(include_str!("cases/same_site_in_foreign_code_2.js"));
    assert_eq!(sites, targets);
    let target = sites[0];
    let (mut heap, mut budget) = setup(&Policy::default());
    let mut programs = Programs::new();
    let id = run(programs.retain(&Local, &mut budget, &left)).unwrap();
    let mut other = Budget::new(&Policy::default());
    let mut foreign = Programs::new();
    assert_eq!(run(foreign.retain(&Local, &mut other, &peer)).unwrap(), id);
    let mut second = Programs::new();
    assert_eq!(run(second.retain(&Local, &mut budget, &peer)).unwrap(), id);
    let before = budget.used(Resource::Fuel);
    assert!(matches!(
        run(get(&Local, &mut budget, &mut heap, &second, id, target)),
        Err(Fault::InvalidState)
    ));
    programs.link_heap(&budget, &mut heap).unwrap();
    assert_eq!(
        second.link_heap(&budget, &mut heap),
        Err(Fault::InvalidState)
    );
    assert!(matches!(
        run(get(&Local, &mut budget, &mut heap, &second, id, target)),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        run(get(&Local, &mut budget, &mut heap, &foreign, id, target)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::Fuel), before);
    let cooked = run(get(&Local, &mut budget, &mut heap, &programs, id, target)).unwrap();
    let fuel = budget.used(Resource::Fuel);
    assert!(matches!(
        run(get(&Local, &mut budget, &mut heap, &second, id, target)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::Fuel), fuel);
    assert_eq!(
        run(get(&Local, &mut budget, &mut heap, &programs, id, target)),
        Ok(cooked)
    );
    let before = other.used(Resource::Fuel);
    assert!(matches!(
        run(get(&Local, &mut other, &mut heap, &foreign, id, target)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(other.used(Resource::Fuel), before);
    let Value::String(text) = own(&heap, &mut budget, cooked, "0") else {
        panic!("missing template text")
    };
    assert_eq!(
        String::from_utf16(heap.string(text).unwrap()).unwrap(),
        "left"
    );
}
