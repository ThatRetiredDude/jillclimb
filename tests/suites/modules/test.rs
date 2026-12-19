//! Module execution through the public compiler and realm.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    Atom, Capability, CompileOptions, ErrorKind, ExecutionError, Fault, Goal, Limit, Policy,
    Program, Realm, Resource, SnapshotError, SnapshotReader, SnapshotRecordError, SnapshotWriter,
    Value, compile,
};
use jillclimb_host::{Local, run};

use jillclimb_snapshot_examples::{Encoding, Output};

fn program(source: &str, goal: Goal) -> Program<Vec<u8>> {
    let options = CompileOptions {
        goal,
        strict: false,
    };
    run(compile(&Local, source, options, &Policy::default())).unwrap()
}

fn script(realm: &Realm<'_, Local>, source: &str) -> Value {
    run(realm.execute(&program(source, Goal::Script))).unwrap()
}

/// A module binds undefined this and hoists its functions and vars into a
/// fresh environment. Captured locals outlive the caller's compiled buffer.
#[test]
fn standalone() {
    let realm = Realm::new(&Local, &Policy::default());
    script(&realm, include_str!("cases/standalone.js"));
    let source = include_str!("cases/standalone_2.js");
    assert_eq!(
        run(realm.execute(&program(source, Goal::Module))).unwrap(),
        Value::Undefined
    );
    assert_eq!(
        script(&realm, include_str!("cases/standalone_3.js")),
        Value::Number(41.0)
    );
    assert_eq!(
        script(&realm, include_str!("cases/standalone_3.js")),
        Value::Number(42.0)
    );
    assert_eq!(
        script(&realm, include_str!("cases/standalone_4.js")),
        Value::Number(99.0)
    );
}

/// The temporal dead zone, const and strict stores apply during evaluation.
/// A guest exception does not retire the realm.
#[test]
fn lexical_errors() {
    let realm = Realm::new(&Local, &Policy::default());
    for (source, expected) in [
        (
            include_str!("cases/lexical_errors.js"),
            ErrorKind::Reference,
        ),
        (include_str!("cases/lexical_errors_2.js"), ErrorKind::Type),
        (
            include_str!("cases/lexical_errors_3.js"),
            ErrorKind::Reference,
        ),
    ] {
        let Err(ExecutionError::Exception(value)) =
            run(realm.execute(&program(source, Goal::Module)))
        else {
            panic!("expected guest error for {source}");
        };
        assert_eq!(realm.error_kind(value).unwrap(), Some(expected));
    }
    assert_eq!(
        script(&realm, include_str!("cases/lexical_errors_4.js")),
        Value::Number(9.0)
    );
}

/// Compiled requests grant no authority. Missing loaders are reported
/// before evaluation or module retention under either policy preset.
#[test]
fn deny_requests() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Modules, Limit::Finite(1));
        let realm = Realm::new(&Local, &policy);
        for source in [
            include_str!("cases/deny_requests.js"),
            include_str!("cases/deny_requests_2.js"),
        ] {
            let result = run(realm.execute(&program(source, Goal::Module)));
            assert!(matches!(
                result,
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::ModuleLoader
                )))
            ));
        }
        assert_eq!(
            run(realm.execute(&program(
                include_str!("cases/deny_requests_3.js"),
                Goal::Module
            )))
            .unwrap(),
            Value::Undefined
        );
    }
}

/// Reusing one immutable program creates fresh bindings, with retention
/// bounded cumulatively in each independent realm.
#[test]
fn module_limits() {
    let value = program(include_str!("cases/module_limits.js"), Goal::Module);
    for max in 0..=2 {
        let mut policy = Policy::permissive();
        policy.set(Resource::Modules, Limit::Finite(max));
        let realm = Realm::new(&Local, &policy);
        for _ in 0..max {
            assert_eq!(run(realm.execute(&value)).unwrap(), Value::Undefined);
        }
        assert!(matches!(
            run(realm.execute(&value)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Modules)))
        ));
    }
}

/// Local instantiation and calls work on the project's small native stack.
#[test]
fn bounded_stack() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(standalone)
        .unwrap()
        .join()
        .unwrap();
}

/// `import.meta` has no ambient properties, is extensible and shares identity
/// with later calls to closures from the same module instance.
#[test]
fn import_meta() {
    let source = include_str!("cases/import_meta.js");
    let module = program(source, Goal::Module);
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        script(&realm, include_str!("cases/import_meta_2.js"));
        run(realm.execute(&module)).unwrap();
        script(&realm, include_str!("cases/import_meta_3.js"));
        run(realm.execute(&module)).unwrap();
        assert_eq!(
            script(&realm, include_str!("cases/import_meta_4.js")),
            Value::Number(63.0)
        );
    }
}

/// Metadata may first materialize in a captured function after restore.
/// Subsequent snapshots retain guest-chosen prototypes and alias identity.
#[test]
fn metadata_snapshot() {
    let module = program(include_str!("cases/metadata_snapshot.js"), Goal::Module);
    let policy = Policy::default();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        script(&realm, include_str!("cases/metadata_snapshot_2.js"));
        run(realm.execute(&module)).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for instance in [&realm, &restored] {
            script(instance, include_str!("cases/metadata_snapshot_3.js"));
            let mut output = Output::new(encoding);
            let checkpoint = instance.snapshot(&mut output).unwrap();
            let again = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut output.input(),
            ))
            .unwrap();
            for current in [instance, &again] {
                assert_eq!(
                    script(current, include_str!("cases/metadata_snapshot_4.js")),
                    Value::Number(42.0)
                );
            }
        }
    }
}

/// A restored module cannot adopt another module's metadata, a bootstrap
/// object, a callable or a reference outside the heap.
#[test]
fn invalid_metadata() {
    let module = program(include_str!("cases/invalid_metadata.js"), Goal::Module);
    let policy = Policy::permissive();
    let realm = Realm::new(&Local, &policy);
    script(&realm, include_str!("cases/invalid_metadata_2.js"));
    run(realm.execute(&module)).unwrap();
    let capture = |s| {
        run(realm.execute_owned_object(&program(s, Goal::Script)))
            .unwrap()
            .unwrap()
    };
    let previous = capture(include_str!("cases/invalid_metadata_first.js"));
    run(realm.execute(&module)).unwrap();
    let current = capture(include_str!("cases/invalid_metadata_first.js"));
    let invalid = [
        previous,
        capture(include_str!("cases/invalid_metadata_global.js")),
        capture(include_str!("cases/invalid_metadata_access.js")),
    ];
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let current = current.get().unwrap().index();
        for target in invalid
            .iter()
            .map(|root| root.get().unwrap().index())
            .chain([u32::MAX])
        {
            let mut input = output.input();
            let mut broken = Output::new(encoding);
            let mut replaced = false;
            while let Some(mut atom) = input.read().unwrap() {
                if !replaced && atom == Atom::U32(current) {
                    atom = Atom::U32(target);
                    replaced = true;
                }
                broken.write(atom).unwrap();
            }
            assert!(replaced);
            let result = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut broken.input(),
            ));
            if target == u32::MAX {
                assert!(matches!(
                    result,
                    Err(SnapshotError::Record(SnapshotRecordError::Reference))
                ));
            } else {
                assert!(matches!(result, Err(SnapshotError::Invalid)));
            }
        }
    }
}

/// A module closure keeps its metadata when it escapes through direct eval.
/// Dynamically compiled text has the Script grammar, even in a module.
#[test]
fn metadata_dynamic() {
    let module = program(include_str!("cases/metadata_dynamic.js"), Goal::Module);
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Modules, Limit::Finite(2));
        let realm = Realm::new(&Local, &policy);
        script(&realm, include_str!("cases/metadata_snapshot_2.js"));
        run(realm.execute(&module)).unwrap();
        script(&realm, include_str!("cases/metadata_dynamic_2.js"));
        run(realm.execute(&module)).unwrap();
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut output = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut output).unwrap();
            let restored = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut output.input(),
            ))
            .unwrap();
            for instance in [&realm, &restored] {
                assert_eq!(
                    script(instance, include_str!("cases/metadata_dynamic_3.js")),
                    Value::Number(42.0)
                );
            }
            let mut stricter = policy.clone();
            stricter.set(Resource::Modules, Limit::Finite(1));
            assert!(matches!(
                run(Realm::restore(
                    &Local,
                    &stricter,
                    &checkpoint,
                    &mut output.input()
                )),
                Err(SnapshotError::Fault(Fault::Exhausted(Resource::Modules)))
            ));
        }
    }
}
