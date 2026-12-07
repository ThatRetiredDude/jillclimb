//! Module execution through the public compiler and realm.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Atom, Capability, CompileOptions, ErrorKind, ExecutionError, Fault, Goal, Limit, Policy,
    Program, Realm, Resource, SnapshotError, SnapshotReader, SnapshotRecordError, SnapshotWriter,
    Value, compile,
};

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
    script(&realm, "let value=99; let saved;");
    let source = "
        if (this !== undefined || (() => this)() !== undefined) throw 1;
        saved = step;
        if (value !== undefined) throw 2;
        { var value = 40; } var value;
        export function step() { return ++value; }
        export { value as current };
        123;
    ";
    assert_eq!(
        run(realm.execute(&program(source, Goal::Module))).unwrap(),
        Value::Undefined
    );
    assert_eq!(script(&realm, "saved()"), Value::Number(41.0));
    assert_eq!(script(&realm, "saved()"), Value::Number(42.0));
    assert_eq!(script(&realm, "value"), Value::Number(99.0));
}

/// The temporal dead zone, const and strict stores apply during evaluation.
/// A guest exception does not retire the realm.
#[test]
fn lexical_errors() {
    let realm = Realm::new(&Local, &Policy::default());
    for (source, expected) in [
        ("typeof value; export let value=1;", ErrorKind::Reference),
        ("export const value=1; value=2;", ErrorKind::Type),
        ("absent=1; export default 0;", ErrorKind::Reference),
    ] {
        let Err(ExecutionError::Exception(value)) =
            run(realm.execute(&program(source, Goal::Module)))
        else {
            panic!("expected guest error for {source}");
        };
        assert_eq!(realm.error_kind(value).unwrap(), Some(expected));
    }
    assert_eq!(script(&realm, "4+5"), Value::Number(9.0));
}

/// Compiled requests grant no authority. Missing loaders are reported
/// before evaluation or module retention under either policy preset.
#[test]
fn deny_requests() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Modules, Limit::Finite(1));
        let realm = Realm::new(&Local, &policy);
        for source in ["throw 1; import 'x';", "export * from './dep';"] {
            let result = run(realm.execute(&program(source, Goal::Module)));
            assert!(matches!(
                result,
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::ModuleLoader
                )))
            ));
        }
        assert_eq!(
            run(realm.execute(&program("export default 42;", Goal::Module))).unwrap(),
            Value::Undefined
        );
    }
}

/// Reusing one immutable program creates fresh bindings, with retention
/// bounded cumulatively in each independent realm.
#[test]
fn module_limits() {
    let value = program("export const answer = 42;", Goal::Module);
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
    let source = "
        export function current() { return import.meta; }
        if (first === import.meta || current() !== import.meta) throw 1;
        if (Object.getPrototypeOf(import.meta) !== null) throw 2;
        if (!Object.isExtensible(import.meta)) throw 3;
        if (Reflect.ownKeys(import.meta).length !== 0) throw 4;
        first=import.meta; getMeta=current; import.meta.answer = 42;
    ";
    let module = program(source, Goal::Module);
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        script(&realm, "let first, getMeta;");
        run(realm.execute(&module)).unwrap();
        script(&realm, "let old=getMeta; first.answer=21;");
        run(realm.execute(&module)).unwrap();
        assert_eq!(
            script(&realm, "old().answer + getMeta().answer"),
            Value::Number(63.0)
        );
    }
}

/// Metadata may first materialize in a captured function after restore.
/// Subsequent snapshots retain guest-chosen prototypes and alias identity.
#[test]
fn metadata_snapshot() {
    let module = program("access=()=>import.meta;", Goal::Module);
    let policy = Policy::default();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        script(&realm, "let access, saved;");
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
            script(
                instance,
                "saved=access(); Object.setPrototypeOf(saved,{ inherited: 41 }); saved.own=1;",
            );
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
                    script(
                        current,
                        "saved===access() && access().inherited+access().own"
                    ),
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
    let module = program("access=()=>import.meta; first=import.meta;", Goal::Module);
    let policy = Policy::permissive();
    let realm = Realm::new(&Local, &policy);
    script(&realm, "let access, first;");
    run(realm.execute(&module)).unwrap();
    let index = |s| {
        let Value::Object(id) = script(&realm, s) else {
            panic!("expected object")
        };
        id.index()
    };
    let previous = index("first");
    run(realm.execute(&module)).unwrap();
    let current = index("first");
    let invalid = [previous, index("globalThis"), index("access"), u32::MAX];
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        for target in invalid {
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
    let module = program(
        r#"
        export const value = 42;
        function current() { return import.meta; }
        access = eval('() => current()');
        if (eval("this") !== undefined) throw 1;
        try { eval('import.meta'); throw 2; }
        catch(e) { if (!(e instanceof SyntaxError)) throw e }
        try { Function('return import.meta'); throw 3; }
        catch(e) { if (!(e instanceof SyntaxError)) throw e }
        saved = current();
        saved.value = value;
        "#,
        Goal::Module,
    );
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Modules, Limit::Finite(2));
        let realm = Realm::new(&Local, &policy);
        script(&realm, "let access, saved;");
        run(realm.execute(&module)).unwrap();
        script(&realm, "let before = access; saved.value = -1;");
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
                    script(
                        instance,
                        "before() !== saved && before().value === -1 && access() === saved && saved.value"
                    ),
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
