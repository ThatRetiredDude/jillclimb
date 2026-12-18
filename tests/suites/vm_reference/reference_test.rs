//! Original binding targets across right-hand effects and guest calls.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, ErrorKind, ExecutionError, Limit, Policy, Program, Realm, Resource, Value,
    compile, export_cache, import_cache,
};
use jillclimb_host::{Local, run};

fn program(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("{source} failed to compile: {e}"))
}

/// Strict `PutValue` still throws on an unresolvable reference if RHS
/// evaluation creates a global property. Its creation remains observable.
#[test]
fn unresolvable_before_write() {
    let observe = program(include_str!("reference_cases/read_missing.js"));
    for source in [
        include_str!("reference_cases/unresolvable_before_write.js"),
        include_str!("reference_cases/unresolvable_before_write_2.js"),
        include_str!("reference_cases/unresolvable_before_write_3.js"),
        include_str!("reference_cases/unresolvable_before_write_4.js"),
    ] {
        let assignment = program(source);
        for policy in [Policy::default(), Policy::permissive()] {
            let realm = Realm::new(&Local, &policy);
            let Err(ExecutionError::Exception(error)) = run(realm.execute(&assignment)) else {
                panic!("expected unresolvable assignment: {source}");
            };
            assert_eq!(realm.error_kind(error).unwrap(), Some(ErrorKind::Reference));
            assert_eq!(run(realm.execute(&observe)).unwrap(), Value::Number(4.0));
        }
    }
}

/// Compound and logical writes retain their original base and perform
/// exactly one read. Nested assignments use distinct private register pairs.
#[test]
fn nested_targets() {
    let assignment = program(include_str!("reference_cases/nested_targets.raw.js"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            run(realm.execute(&assignment)).unwrap(),
            Value::Boolean(true)
        );
    }
}

/// Global accessors see the global object and exactly one setter
/// argument. The setter's return cannot replace the assignment result.
#[test]
fn global_accessors() {
    let assignment = program(include_str!("reference_cases/global_accessors.js"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            run(realm.execute(&assignment)).unwrap(),
            Value::Boolean(true)
        );
    }
}

/// A throwing setter ends the inner assignment before the outer write.
/// Strict accessors receive this realm's global binding object.
#[test]
fn abrupt_accessor_does_not_commit_outer_write() {
    for directive in ["", "'use strict';"] {
        let source = format!(
            include_str!("reference_cases/abrupt_accessor_does_not_commit_outer_write.js.in"),
            directive = directive
        );
        let test = program(&source);
        drop(source);
        for policy in [Policy::default(), Policy::permissive()] {
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&test)).unwrap(), Value::Boolean(true));
        }
    }
}

/// A cached program resolves names in the executing realm. Suspension
/// preserves an unresolvable strict base across a later script's effects.
#[test]
fn suspended_reference_is_realm_local() {
    let source = include_str!("reference_cases/suspended_reference_is_realm_local.js");
    let start = program(source);
    let import = run(import_cache(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
        &mut export_cache(&start),
    ))
    .unwrap();
    let existing = program(include_str!(
        "reference_cases/suspended_reference_is_realm_local_2.js"
    ));
    let resume = program(include_str!(
        "reference_cases/suspended_reference_is_realm_local_3.js"
    ));
    let observe = program(include_str!("reference_cases/read_missing.js"));
    for policy in [Policy::default(), Policy::permissive()] {
        for compiled in [&start, &import] {
            let left = Realm::new(&Local, &policy);
            let right = Realm::new(&Local, &policy);
            run(right.execute(&existing)).unwrap();
            for realm in [&left, &right] {
                assert_eq!(run(realm.execute(compiled)).unwrap(), Value::Number(1.0));
            }
            let Err(ExecutionError::Exception(error)) = run(left.execute(&resume)) else {
                panic!("reference was unresolvable at suspension");
            };
            assert_eq!(left.error_kind(error).unwrap(), Some(ErrorKind::Reference));
            assert_eq!(run(left.execute(&observe)).unwrap(), Value::Number(4.0));
            assert_eq!(run(right.execute(&resume)).unwrap(), Value::Number(2.0));
            assert_eq!(run(right.execute(&observe)).unwrap(), Value::Number(2.0));
        }
    }
}

/// A call and compound assignment retain their original references
/// across yield. Only a fresh lookup observes the changed unscopables.
#[test]
fn suspended_references_keep_the_object_environment() {
    let code = program(include_str!(
        "reference_cases/suspended_references_keep_the_object_environment.js"
    ));
    for policy in [Policy::default(), Policy::permissive()] {
        assert_eq!(
            run(Realm::new(&Local, &policy).execute(&code)).unwrap(),
            Value::Boolean(true)
        );
    }
}

/// Nested name assignments retain the original sum but see a replacement
/// setter after yield. Failed writes and a loop continue run finally once.
#[test]
fn resume_nested_assignments() {
    let start = program(include_str!(
        "reference_cases/resume_nested_assignments.raw.js"
    ));
    let resume = program(include_str!(
        "reference_cases/resume_nested_assignments_2.js"
    ));
    for policy in [Policy::default(), Policy::permissive()] {
        for mode in [
            include_str!("reference_cases/resume_nested_assignments_3.js"),
            include_str!("reference_cases/resume_nested_assignments_4.js"),
        ] {
            let realm = Realm::new(&Local, &policy);
            run(realm.execute(&program(mode))).unwrap();
            assert_eq!(run(realm.execute(&start)).unwrap(), Value::Boolean(true));
            assert_eq!(run(realm.execute(&resume)).unwrap(), Value::Boolean(true));
        }
    }
}

/// Immutable writes report a fresh intrinsic `TypeError` without revealing
/// names or values, invoking guest code, or undoing right-hand effects.
#[test]
fn immutable_write_diagnostic() {
    let code = program(include_str!(
        "reference_cases/immutable_write_diagnostic.js"
    ));
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            for policy in [Policy::default(), Policy::permissive()] {
                let realm = Realm::new(&Local, &policy);
                assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// An uninitialized binding takes precedence. Only strict writes to a
/// function expression's own name reject the assignment.
#[test]
fn immutable_write_precedence() {
    let code = program(include_str!(
        "reference_cases/immutable_write_precedence.js"
    ));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    }
}

/// Nearby names can differ in just the low surrogate. Reusing their
/// spelling must preserve lexical shadowing, closures and the TDZ.
#[test]
fn captured_and_shadowed_spellings() {
    let source = include_str!("reference_cases/captured_and_shadowed_spellings.raw.js");
    for strict in [false, true] {
        let options = CompileOptions {
            strict,
            ..CompileOptions::default()
        };
        let code = run(compile(&Local, source, options, &Policy::default())).unwrap();
        for policy in [Policy::default(), Policy::permissive()] {
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
        }
    }
}

/// Repeated reads and writes of declared names fit a finite fuel budget.
/// A tighter allowance parks the loop outside guest catch handling.
#[test]
fn repeated_names_spend_fuel_without_reinterning() {
    for kind in ["let", "var"] {
        let code = program(&format!(
            include_str!("reference_cases/repeated_names_spend_fuel_without_reinterning.js.in"),
            kind = kind
        ));
        for mut policy in [Policy::default(), Policy::permissive()] {
            policy.set(Resource::Fuel, Limit::Finite(220_000));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&code)).unwrap(), Value::Number(523_776.0));
            policy.set(Resource::Fuel, Limit::Finite(1_024));
            let realm = Realm::new(&Local, &policy);
            assert!(jillclimb_host::poll(realm.execute(&code)).is_pending());
        }
    }
}

/// A captured global stays distinct from a same-suffix name and a shadow.
/// Reads invoke the current descriptor even after deletion and recreation.
#[test]
fn current_global_keys() {
    let source = include_str!("reference_cases/current_global_keys.raw.js");
    for directive in ["", "'use strict';"] {
        let code = program(&format!("{directive}{source}"));
        let realm = Realm::new(&Local, &Policy::default());
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    }
}

/// A direct read sees the latest value. An intervening object environment,
/// a mapped argument and the target of a compound assignment stay live.
#[test]
fn declarative_reads_across_effects() {
    let code = program(include_str!(
        "reference_cases/declarative_reads_across_effects.js"
    ));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    }
}

/// Alternating direct reads see preceding writes under a finite fuel
/// limit. Too little fuel parks the task in both presets.
#[test]
fn direct_reads_spend_fuel_once() {
    let code = program(include_str!(
        "reference_cases/direct_reads_spend_fuel_once.js"
    ));
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Fuel, Limit::Finite(100_000));
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Number(132_352.0));
        policy.set(Resource::Fuel, Limit::Finite(1_024));
        let realm = Realm::new(&Local, &policy);
        assert!(jillclimb_host::poll(realm.execute(&code)).is_pending());
    }
}
