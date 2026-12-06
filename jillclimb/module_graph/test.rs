//! Explicit source-text module graphs through the public embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::cell::RefCell;
use std::collections::TryReserveError;

use host::{Local, run};
use jillclimb::{
    Capability, CompileError, CompileOptions, ErrorKind, ExecutionError, Fault, Goal, Limit,
    ModuleError, ModuleKey, ModuleLoader, ModuleRequest, ModuleResolution, ModuleSlot, Policy,
    Program, Realm, Resource, Value, compile, module_specifier,
};

use snapshot_examples::{Encoding, Output};

#[derive(Default)]
struct Loader {
    requests: RefCell<Vec<Request>>,
}

impl ModuleLoader for Loader {
    type Error = TryReserveError;
    type ModuleBuffer = Vec<ModuleSlot>;

    async fn module_buffer(&self, count: usize) -> Result<Self::ModuleBuffer, Self::Error> {
        let mut slots = Vec::new();
        slots.try_reserve_exact(count)?;
        slots.resize(count, ModuleSlot::default());
        Ok(slots)
    }

    async fn resolve(
        &self,
        referrer: ModuleKey,
        request: ModuleRequest<'_>,
    ) -> Result<ModuleResolution, Self::Error> {
        let specifier = decode(request.specifier().unwrap());
        let mut attributes = Vec::new();
        for index in 0..request.attributes() {
            let (key, value) = request.attribute(index).unwrap();
            attributes.push((decode(key), decode(value)));
        }
        assert!(request.attribute(attributes.len()).is_none());
        let result = if let Ok(index) = specifier.parse::<u32>() {
            ModuleResolution::Module(ModuleKey(index))
        } else if specifier == "next" {
            ModuleResolution::Module(ModuleKey(referrer.0 + 1))
        } else if specifier == "broken" {
            let options = CompileOptions {
                goal: Goal::Module,
                strict: false,
            };
            let Err(CompileError::Syntax { .. }) =
                compile(&Local, "export const", options, &Policy::default()).await
            else {
                panic!("expected dependency syntax error")
            };
            ModuleResolution::Rejected(ErrorKind::Syntax)
        } else {
            ModuleResolution::Denied
        };
        self.requests.borrow_mut().push(Request {
            referrer,
            specifier,
            attributes,
        });
        Ok(result)
    }
}

#[derive(Debug, Eq, PartialEq)]
struct Request {
    referrer: ModuleKey,
    specifier: String,
    attributes: Vec<(String, String)>,
}

fn decode(units: impl Iterator<Item = u16>) -> String {
    char::decode_utf16(units).map(Result::unwrap).collect()
}

fn registry(sources: &[&str]) -> Vec<Program<Vec<u8>>> {
    let options = CompileOptions {
        goal: Goal::Module,
        strict: false,
    };
    sources
        .iter()
        .map(|text| {
            run(compile(&Local, text, options, &Policy::default()))
                .unwrap_or_else(|error| panic!("{text} failed: {error}"))
        })
        .collect()
}

fn script(realm: &Realm<'_, Local>, source: &str) -> Value {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    run(realm.execute(&program)).unwrap()
}

/// One dependency executes once even if distinct specifiers map to the
/// same key. Imports are immutable aliases of live, mutable source cells.
#[test]
fn live_imports() {
    let realm = Realm::new(&Local, &Policy::default());
    script(&realm, "let step, read, runs=0;");
    let sources = registry(&[
        "import start, { count, bump } from '1'; import { count as other } from '01';
         if (start !== 40 || runs !== 1) throw 1;
         bump(); if (count !== 41 || other !== 41) throw 2;
         let rejected=false; try { count=0; } catch(e) { rejected=true; }
         if (!rejected || count !== 41) throw 3;
         step=bump; read=()=>other;",
        "runs++; export let count=40; export default count; export function bump(){return ++count;}",
        "throw 999;",
    ]);
    let loader = Loader::default();
    assert_eq!(
        run(realm.execute_module(ModuleKey(0), &sources, &loader)).unwrap(),
        Value::Undefined
    );
    drop(sources);
    assert_eq!(script(&realm, "step()"), Value::Number(42.0));
    assert_eq!(script(&realm, "read()"), Value::Number(42.0));
    assert_eq!(loader.requests.borrow().len(), 2);
}

/// A cycle observes hoisted functions before their module runs. Dependencies
/// execute in source order, once each, regardless of cycles or repeated edges.
#[test]
fn cyclic_order() {
    let realm = Realm::new(&Local, &Policy::default());
    script(&realm, "let order=0;");
    let sources = registry(&[
        "import {value} from '1'; import '2'; import '3';
         export function root(){return 4;} order=order*10+value;",
        "import {root} from '0'; import '2'; export const value=root(); order=order*10+2;",
        "import '0'; order=order*10+1;",
        "order=order*10+3;",
    ]);
    let loader = Loader::default();
    run(realm.execute_module(ModuleKey(0), &sources, &loader)).unwrap();
    assert_eq!(script(&realm, "order"), Value::Number(1234.0));
    let requests = loader.requests.borrow();
    let observed: Vec<_> = requests
        .iter()
        .map(|r| (r.referrer.0, r.specifier.as_str()))
        .collect();
    assert_eq!(
        observed,
        [(0, "1"), (1, "0"), (1, "2"), (2, "0"), (0, "2"), (0, "3")]
    );
}

/// Multiple paths to the same binding agree. An explicit export takes
/// precedence over any conflicting star, including across renamed cycles.
#[test]
fn star_identity() {
    let sources = registry(&[
        "import {x,picked} from '1'; if (x !== 7 || picked !== 9) throw 1;",
        "export * from '2'; export * from '3'; export {picked} from '5';",
        "import {original as temp} from '4'; export {temp as x}; export const picked=1;",
        "export {original as x} from '4'; export const picked=2;",
        "export * from '1'; export var original=7; var original;",
        "export const picked=9;",
    ]);
    let realm = Realm::new(&Local, &Policy::default());
    run(realm.execute_module(ModuleKey(0), &sources, &Loader::default())).unwrap();
}

/// Linking rejects missing names, star ambiguity, implicit star defaults,
/// and circular forwarding before any guest effect or persistent retention.
#[test]
fn invalid_exports() {
    let mut policy = Policy::default();
    policy.set(Resource::Modules, Limit::Finite(4));
    let realm = Realm::new(&Local, &policy);
    script(&realm, "let side=0;");
    let loader = Loader::default();
    for texts in [
        vec!["import {no} from '1';", "side=1;"],
        vec!["side=1; export {no} from '1';", "export const yep=3;"],
        vec![
            "import value from '1';",
            "export * from '2';",
            "export default 2;",
        ],
        vec![
            "import {a} from '1';",
            "export * from '2'; export * from '3';",
            "side=1; export const a=1;",
            "export const a=1;",
        ],
        vec!["export {b as a} from '1';", "export {a as b} from '0';"],
        vec!["import 'broken';"],
    ] {
        let result = run(realm.execute_module(ModuleKey(0), &registry(&texts), &loader));
        assert!(
            matches!(result, Err(ModuleError::Link(ErrorKind::Syntax))),
            "{result:?}"
        );
        assert_eq!(script(&realm, "side"), Value::Number(0.0));
    }
    let ok = registry(&[
        "import '1';",
        "export * from '2'; export * from '3';",
        "side=1; export const a=1;",
        "export const a=1;",
    ]);
    run(realm.execute_module(ModuleKey(0), &ok, &loader)).unwrap();
    assert_eq!(script(&realm, "side"), Value::Number(1.0));
}

/// Cyclic reads of a lexical binding before initialization throw at
/// evaluation time. Later bodies do not execute after a guest exception.
#[test]
fn temporal_dead_zone() {
    let realm = Realm::new(&Local, &Policy::default());
    script(&realm, "let side=0;");
    let sources = registry(&[
        "import '1'; export let value=1; side=2;",
        "import { value } from '0'; side=1; typeof value;",
    ]);
    let result = run(realm.execute_module(ModuleKey(0), &sources, &Loader::default()));
    let Err(ModuleError::Execution(ExecutionError::Exception(value))) = result else {
        panic!("{result:?}");
    };
    assert_eq!(realm.error_kind(value).unwrap(), Some(ErrorKind::Reference));
    assert_eq!(script(&realm, "side"), Value::Number(1.0));
}

/// Equivalent UTF-16 requests invoke the loader only once. Different
/// attribute values remain distinct and use sorted key order.
#[test]
fn attributes() {
    let realm = Realm::new(&Local, &Policy::default());
    let sources = registry(&[
        r#"import "1" with { z: "first", a: "A" };
           import "\x31" with { a: "A", "\u007a": "first" };
           import "1" with { z: "other", a: "A" };"#,
        "",
    ]);
    let root = &sources[0];
    let names: Vec<_> = (0..root.sections().module_entries)
        .filter_map(|i| module_specifier(root, i).map(decode))
        .collect();
    assert_eq!(names, ["1", "1", "1"]);
    let loader = Loader::default();
    run(realm.execute_module(ModuleKey(0), &sources, &loader)).unwrap();
    let requests = loader.requests.borrow();
    assert_eq!(requests.len(), 2);
    for (request, value) in requests.iter().zip(["first", "other"]) {
        assert_eq!(
            request.attributes,
            [
                ("a".to_owned(), "A".to_owned()),
                ("z".to_owned(), value.to_owned())
            ]
        );
    }
}

/// Neither the registry nor a program grants permission for unknown names.
#[test]
fn explicit_authority() {
    let realm = Realm::new(&Local, &Policy::permissive());
    let loader = Loader::default();
    let unknown = registry(&["import 'missing';"]);
    assert!(matches!(
        run(realm.execute_module(ModuleKey(0), &unknown, &loader)),
        Err(ModuleError::Execution(ExecutionError::Fault(
            Fault::MissingCapability(Capability::ModuleLoader)
        )))
    ));
    let mut wrong = registry(&["import '1';"]);
    wrong.push(
        run(compile(
            &Local,
            "42",
            CompileOptions::default(),
            &Policy::default(),
        ))
        .unwrap(),
    );
    assert!(matches!(
        run(realm.execute_module(ModuleKey(0), &wrong, &loader)),
        Err(ModuleError::Execution(ExecutionError::Fault(
            Fault::InvalidState
        )))
    ));
    assert!(matches!(
        run(realm.execute_module(ModuleKey(7), &wrong, &loader)),
        Err(ModuleError::Execution(ExecutionError::Fault(
            Fault::InvalidState
        )))
    ));
    assert_eq!(script(&realm, "2"), Value::Number(2.0));
}

/// Fresh graphs cannot redirect old aliases. Two restored encodings
/// preserve an imported cell shared by a closure and a queued callback.
#[test]
fn snapshot_aliases() {
    let sources = registry(&[
        "import {x, step} from '1'; read=()=>x; next=step;",
        "export let x=40; export function step(){return ++x;}",
    ]);
    let loader = Loader::default();
    let policy = Policy::default();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        script(&realm, "let read,next;");
        run(realm.execute_module(ModuleKey(0), &sources, &loader)).unwrap();
        script(
            &realm,
            "let oldRead=read,oldNext=next; Promise.resolve(0).then(oldNext);",
        );
        run(realm.execute_module(ModuleKey(0), &sources, &loader)).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        assert_eq!(checkpoint.budget().used(Resource::Modules), 4);
        let mut ceiling = Policy::permissive();
        ceiling.set(Resource::Modules, Limit::Finite(3));
        assert!(matches!(
            run(Realm::restore(
                &Local,
                &ceiling,
                &checkpoint,
                &mut output.input()
            )),
            Err(jillclimb::SnapshotError::Fault(Fault::Exhausted(
                Resource::Modules
            )))
        ));
        ceiling.set(Resource::Modules, Limit::Finite(4));
        let restored = run(Realm::restore(
            &Local,
            &ceiling,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for realm in [&realm, &restored] {
            assert_eq!(script(realm, "oldRead()"), Value::Number(40.0));
            assert!(run(realm.run_next_job()).unwrap());
            assert_eq!(script(realm, "oldRead()"), Value::Number(41.0));
            assert_eq!(script(realm, "oldNext()"), Value::Number(42.0));
            assert_eq!(script(realm, "read()"), Value::Number(40.0));
            assert_eq!(script(realm, "next()"), Value::Number(41.0));
            assert_eq!(script(realm, "oldRead()"), Value::Number(42.0));
            assert!(matches!(
                run(realm.execute(&sources[0])),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::ModuleLoader
                )))
            ));
        }
        let mut before = Output::new(encoding);
        let mut after = Output::new(encoding);
        let original = realm.snapshot(&mut before).unwrap();
        let copy = restored.snapshot(&mut after).unwrap();
        assert_eq!(before.bytes(), after.bytes());
        for &resource in Resource::ALL {
            assert_eq!(
                original.budget().used(resource),
                copy.budget().used(resource)
            );
        }
    }
}

/// Star traversal and execution are iterative. A workload beyond the
/// default module quota completes under a permissive policy on 128 KiB.
#[test]
fn deep_graph() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let input = registry(&[
                "import { n } from 'next'; if (n !== 42) throw 1;",
                "export * from 'next';",
                "export const n=42;",
            ]);
            let mut sources = vec![input[0].borrowed().unwrap()];
            for _ in 0..1024 {
                sources.push(input[1].borrowed().unwrap());
            }
            sources.push(input[2].borrowed().unwrap());
            let mut policy = Policy::permissive();
            policy.set(Resource::Modules, Limit::Finite(sources.len() - 1));
            for denied in [Policy::default(), policy] {
                let realm = Realm::new(&Local, &denied);
                assert!(matches!(
                    run(realm.execute_module(ModuleKey(0), &sources, &Loader::default())),
                    Err(ModuleError::Execution(ExecutionError::Fault(
                        Fault::Exhausted(Resource::Modules)
                    )))
                ));
            }
            let realm = Realm::new(&Local, &Policy::permissive());
            run(realm.execute_module(ModuleKey(0), &sources, &Loader::default())).unwrap();
        })
        .unwrap()
        .join()
        .unwrap();
}
