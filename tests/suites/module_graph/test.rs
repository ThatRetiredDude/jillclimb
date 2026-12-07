//! Explicit source-text module graphs through the public embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::sync::Mutex;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Capability, CompileError, CompileOptions, ErrorKind, ExecutionError, Fault, Goal, Limit,
    ModuleError, ModuleKey, ModuleLoader, ModuleRequest, ModuleResolution, ModuleSlot, Policy,
    Program, Realm, Resource, Value, compile, module_specifier,
};

use jillclimb_snapshot_examples::{Encoding, Output};

#[derive(Default)]
struct Loader {
    requests: Mutex<Vec<Request>>,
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
        self.requests.lock().unwrap().push(Request {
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
    assert_eq!(loader.requests.lock().unwrap().len(), 2);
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
    let requests = loader.requests.lock().unwrap();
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
    let requests = loader.requests.lock().unwrap();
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
            Err(jillclimb_interpreter::SnapshotError::Fault(
                Fault::Exhausted(Resource::Modules)
            ))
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

/// Namespace identities survive cycles and indirect imports. Imported
/// namespace names are immutable and do not leak into the global scope.
#[test]
fn namespace_cycles() {
    let modules = registry(&[
        "import * as a from '1'; import {self as b} from '1'; import * as c from '2';
         if (a.self !== a || a.other !== c || c.a !== a || b !== a) throw 1;
         if (Object.getPrototypeOf(a) !== null || Object.isExtensible(a)) throw 2;
         if (a[Symbol.toStringTag] !== 'Module') throw 3;
         let keys=Reflect.ownKeys(a);
         if (keys.length !== 3 || keys[0] !== 'other' || keys[1] !== 'self' ||
             keys[2] !== Symbol.toStringTag) throw 4;
         let failed=false; try { a=b; } catch(e) { failed=true; }
         if (!failed) throw 5;
         saved=a;",
        "export * as self from '1'; export * as other from '2';",
        "import * as aa from '1'; export {aa as a};",
    ]);
    let realm = Realm::new(&Local, &Policy::default());
    let loader = Loader::default();
    script(&realm, "let saved;");
    run(realm.execute_module(ModuleKey(0), &modules, &loader)).unwrap();
    script(&realm, "let prior=saved;");
    run(realm.execute_module(ModuleKey(0), &modules, &loader)).unwrap();
    assert_eq!(
        script(
            &realm,
            "saved!==prior && prior.other.a===prior && typeof a==='undefined'"
        ),
        Value::Boolean(true)
    );
}

/// Star exports hide default and ambiguous names. Two paths to the
/// same namespace resolve to a single key and the same object.
#[test]
fn namespace_stars() {
    let modules = registry(&[
        "import * as ns from '1'; import * as target from '4';
         if (ns.same !== target || 'clash' in ns || 'default' in ns) throw 1;
         if (Object.keys(ns).length !== 1 || Reflect.ownKeys(target).length !== 1) throw 2;",
        "export * from '2'; export * from '3';",
        "export * as same from '4'; export * as clash from '4'; export * as default from '4';",
        "import * as t from '4'; export {t as same}; export * as clash from '3';",
        "",
    ]);
    let realm = Realm::new(&Local, &Policy::default());
    run(realm.execute_module(ModuleKey(0), &modules, &Loader::default())).unwrap();
}

/// Namespaces and direct imports of an indirect binding must track
/// subsequent mutation through the original closure. Default expressions
/// capture a value and assignment to a namespace never writes the cell.
#[test]
fn live_namespaces() {
    let modules = registry(&[
        "import initial, {x, inc} from '2'; import {bag} from '1';
         import * as direct from '2'; import * as reexport from '1';
         if (bag !== direct || reexport.bag !== direct || direct.x !== x) throw 1;
         if (inc()!==41 || reexport.x!==41 || direct.x!==41 || x!==41 || initial!==40) throw 2;
         if (Reflect.set(bag,'x',41) || Reflect.set(bag,'no',1)) throw 3;
         if (!Reflect.defineProperty(bag,'x',{ value: 41 })) throw 4;
         if (Reflect.defineProperty(bag,'x',{ value: 42 }) ||
             Reflect.defineProperty(bag,'x',{ writable: false })) throw 5;
         let d=Object.getOwnPropertyDescriptor(bag,'x');
         if (!d.writable || !d.enumerable || d.configurable || d.value !== 41) throw 6;
         saved=bag; update=inc; read=()=>x;",
        "export * as bag from '2'; export * from '2';",
        "export let x=40; export function inc(){return ++x} export default x;",
    ]);
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        script(&realm, "let saved, update, read;");
        run(realm.execute_module(ModuleKey(0), &modules, &Loader::default())).unwrap();
        assert_eq!(
            script(&realm, "update(); saved.x+read()"),
            Value::Number(84.0)
        );
        assert_eq!(script(&realm, "saved.x=-1; saved.x"), Value::Number(42.0));
    }
}

fn check_self_import(body: &str) {
    let prelude = "import * as ns from '0';
         function fails(fn,kind) {
            try { fn() } catch (e) { if(e instanceof kind) return; throw e }
            throw 1
         }";
    let source = format!("{prelude}\n{body}");
    let modules = registry(&[&source]);
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        run(realm.execute_module(ModuleKey(0), &modules, &Loader::default())).unwrap();
    }
}

/// A hoisted writable export settles the frozen check before a later
/// uninitialized export. Seal still needs the later binding.
#[test]
fn namespace_integrity() {
    check_self_import(
        "let symbols=Object.getOwnPropertySymbols(ns), names=Object.getOwnPropertyNames(ns);
         if (symbols.length!==1 || symbols[0]!==Symbol.toStringTag) throw 2;
         if (names.length!==2 || names[0]!=='a' || names[1]!=='b') throw 3;
         if (Object.isFrozen(ns)) throw 4;
         fails(()=>Object.freeze(ns),TypeError);
         fails(()=>Object.isSealed(ns),ReferenceError);
         fails(()=>Object.seal(ns),ReferenceError);
         fails(()=>Object.hasOwn(ns,'b'),ReferenceError);
         fails(()=>Object.values(ns),ReferenceError);
         fails(()=>Object.getOwnPropertyDescriptors(ns),ReferenceError);
         export var a;
         export let b=3;
         if (!Object.isSealed(ns) || Object.seal(ns)!==ns || Object.isFrozen(ns)) throw 5;
         let d=Object.getOwnPropertyDescriptors(ns);
         b=5;
         if (!d.b.writable || d.b.value!==3 || Object.values(ns)[1]!==5) throw 6;",
    );
}

/// An uninitialized return export overrides a normal iterator close.
/// A predicate throw still takes precedence, and later closes see the live binding.
#[test]
fn iterator_close_reads_live_export() {
    check_self_import(
        "export function next() { if (++steps>4) throw 1; return { value: 7 } }
         export { close as return };
         const reason={}, some=Iterator.prototype.some;
         let received, calls=0, steps=0;
         fails(()=>some.call(ns, ()=>true), ReferenceError);
         try { some.call(ns, ()=>{ throw reason }) } catch(e) { received=e }
         if (received!==reason) throw 2;
         let close=function(){ if (this!==ns) throw 3; calls++; return {} };
         if (!some.call(ns, v=>v===7) || calls!==1) throw 4;
         close=0;
         fails(()=>some.call(ns, ()=>true), TypeError);
         if (steps!==4 || calls!==1) throw 5;",
    );
}

/// Enumeration reads export descriptors through proxies and prototypes.
/// Each visit sees the current binding and skips inherited shadows.
#[test]
fn namespace_iteration() {
    check_self_import(
        "let child=Object.create(ns);
         fails(()=>{for (let k in ns) throw 2}, ReferenceError);
         fails(()=>{for (let k in new Proxy(ns,{})) throw 3}, ReferenceError);
         fails(()=>{for (let k in child) throw 4}, ReferenceError);
         export let value=3;
         let seen='';
         for (let k in ns) { value++; seen+=k+ns[k] }
         if(seen!=='value4') throw 5;
         Object.defineProperty(child,'value',{ value:7 });
         for (let k in child) throw 6;",
    );
}

/// Assignment and rest/spread read live exports in key order. An
/// uninitialized export throws without undoing earlier assignments.
#[test]
fn copy_namespace() {
    check_self_import(
        "let target={}, later={ after: 5 };
         fails(()=>Object.assign(target,ns,later), ReferenceError);
         if (!Object.hasOwn(target,'a') || Object.hasOwn(target,'b') ||
             Object.hasOwn(target,'after')) throw 2;
         fails(()=>({...ns}), ReferenceError);
         fails(()=>{let {a, ...rest}=ns}, ReferenceError);
         export var a=2;
         export let b=4;
         let output={set a(v){ b+=v }};
         Object.assign(output,ns,later);
         if (output.b!==6 || output.after!==5) throw 3;
         let { a:first,...rest }=ns;
         if (first!==2 || rest.b!==6 || Object.hasOwn(rest,'a') ||
             Object.hasOwn(rest,Symbol.toStringTag)) throw 4;",
    );
}

/// Field conversion happens before a namespace definition. A proxy trap
/// must check its target even if the guest requests only symbol names.
#[test]
fn namespace_descriptors() {
    check_self_import(
        "let seen='', dest={}, fields={get value(){seen+='v';return 4}};
         fails(()=>Object.defineProperty(ns,'value',fields),ReferenceError);
         fails(()=>Object.defineProperties(ns,{value:fields, bad:null}),TypeError);
         fails(()=>Object.defineProperty(dest,'x',ns),ReferenceError);
         fails(()=>Object.defineProperties(dest,ns),ReferenceError);
         if (seen!=='vv' || Object.keys(dest).length!==0) throw 2;
         let forwarded=new Proxy(ns,{}), checked=new Proxy(ns,{
            ownKeys(t){seen+='k';return Reflect.ownKeys(t)},
            getOwnPropertyDescriptor(){seen+='d'}
         });
         if (Object.getOwnPropertyNames(forwarded)[0]!=='value') throw 3;
         fails(()=>Object.getOwnPropertySymbols(checked),ReferenceError);
         fails(()=>Object.hasOwn(checked,'value'),ReferenceError);
         if (seen!=='vvkd') throw 4;
         export let value=4;
         if (Object.defineProperty(dest,'x',ns)!==dest || dest.x!==4) throw 5;
         if (Object.defineProperties(ns,{value:fields})!==ns) throw 6;
         value=8;
         fails(()=>Object.defineProperties(ns,{value:fields}),TypeError);
         if (dest.x!==4 || ns.value!==8 || seen!=='vvkdvv') throw 7;",
    );
}

/// Membership and key-only iteration do not read uninitialized exports.
/// Function and var bindings are available before their statements execute.
#[test]
fn namespace_tdz() {
    let modules = registry(
        &["import * as ns from '0'; import {later as alias} from '0';
         if (!('later' in ns) || !('later' in Object.create(ns))) throw 1;
         if (Reflect.ownKeys(ns).length!==4 || ns.before!==undefined || ns.f()!==42) throw 2;
         try { ns.later; throw 3; } catch(e) { if (!(e instanceof ReferenceError)) throw e; }
         try { alias; throw 4; } catch(e) { if (!(e instanceof ReferenceError)) throw e; }
         try { Object.keys(ns); throw 5; } catch(e) { if (!(e instanceof ReferenceError)) throw e; }
         try { ns.later=2; throw 6; } catch(e) { if (!(e instanceof TypeError)) throw e; }
         try { alias=2; throw 7; } catch(e) { if (!(e instanceof TypeError)) throw e; }
         export var before=1;
         export function f(){return 42}
         export const later=41;
         if (ns.before+ns.later!==42 || alias!==41) throw 8;"],
    );
    let realm = Realm::new(&Local, &Policy::default());
    run(realm.execute_module(ModuleKey(0), &modules, &Loader::default())).unwrap();
}

/// Arbitrary exported names sort by UTF-16 including integer, empty,
/// prototype-like and supplementary keys from direct and star exports.
#[test]
fn namespace_order() {
    let modules = registry(&[
        r#"import * as ns from '1';
         let k=Object.keys(ns);
         if (k.length!==6 || k[0]!=='' || k[1]!=='10' || k[2]!=='2' ||
             k[3]!=='__proto__' || k[4]!=='\u{10000}' || k[5]!=='\ue000') throw 1;
         if (ns.__proto__!==42 || ns[2]!==42 || ns['']!==42) throw 2;"#,
        "export * from '2'; export {value as '2', value as '10'} from '3';",
        r#"const value=42; export {value as '\ue000', value as '__proto__', value as '', value as '\u{10000}'};"#,
        "export let value=42;",
    ]);
    let realm = Realm::new(&Local, &Policy::default());
    run(realm.execute_module(ModuleKey(0), &modules, &Loader::default())).unwrap();
}
