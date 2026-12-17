//! Explicit source-text module graphs through the public embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::convert::Infallible;
use std::sync::Mutex;

use jillclimb::{
    Budget, CacheError, Capability, CompileError, CompileOptions, ErrorKind, ExecutionError, Fault,
    Goal, JsonModule, JsonModuleError, JsonModuleSlot, Limit, ModuleError, ModuleKey, ModuleLoader,
    ModuleRequest, ModuleResolution, ModuleSlot, Policy, Program, Realm, Resource, Stop,
    TextModule, Value, compile, export_cache, import_cache, module_specifier,
};
use jillclimb_default_export::identity;
use jillclimb_host::{JsonScratch, Local, run};

use jillclimb_snapshot_examples::{Encoding, Output};

#[derive(Default)]
struct Loader {
    requests: Mutex<Vec<Request>>,
    shared: bool,
}

impl ModuleLoader for Loader {
    type Error = TryReserveError;
    type ModuleBuffer = Vec<ModuleSlot>;

    const STATIC_IMPORT_ATTRIBUTES: &[&str] = &["a", "z", "🐈"];

    fn identity(&self, key: ModuleKey) -> Option<jillclimb::ModuleIdentity> {
        self.shared
            .then_some(jillclimb::ModuleIdentity(u64::from(key.0)))
    }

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

/// Text has one default binding, initially undefined even through a cycle.
/// Cache reuse and both snapshot codecs preserve its units and aliases.
#[test]
fn text_module_cycles_and_reuse() {
    let text = "\";globalThis.executed=1;//\\\r\n\0🐈\u{2028}\u{2029}";
    let policy = Policy::default();
    let temporary = text.to_owned();
    let module = TextModule::new(&temporary);
    let identity: String = module.cache_source().collect();
    let direct = run(module.compile(&Local, &policy)).unwrap();
    drop(temporary);
    assert_eq!(direct.source(), Some(identity.as_str()));
    assert!(matches!(
        run(import_cache(
            &Local,
            text,
            TextModule::OPTIONS,
            &policy,
            &mut export_cache(&direct),
        )),
        Err(CacheError::Source)
    ));
    let cached = run(import_cache(
        &Local,
        &identity,
        TextModule::OPTIONS,
        &policy,
        &mut export_cache(&direct),
    ))
    .unwrap();
    let equivalent = run(compile(&Local, &identity, TextModule::OPTIONS, &policy)).unwrap();
    for program in [direct, cached, equivalent] {
        let mut sources = registry(&[
            "import '1'; export {default as value} from '2';
             import data from '2'; import * as ns from '2';
             globalThis.read = () => ns.default === data && data;
             globalThis.keys = Object.keys(ns).join();",
            "import {value} from '0'; globalThis.early = value === undefined;",
        ]);
        sources.push(program);
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let realm = Realm::new(&Local, &policy);
            run(realm.execute_module(ModuleKey(0), &sources, &Loader::default())).unwrap();
            let mut out = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut out).unwrap();
            let replay = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut out.input(),
            ))
            .unwrap();
            for instance in [&realm, &replay] {
                let Value::String(id) = script(
                    instance,
                    "early && !globalThis.executed && keys === 'default' && read()",
                ) else {
                    panic!("incorrect text module behavior")
                };
                instance
                    .with_string(id, |units| {
                        assert!(units.iter().copied().eq(text.encode_utf16()))
                    })
                    .unwrap();
            }
        }
    }
}

/// The literal, cache identity and both simultaneously live bytecode
/// buffers count against the caller's limits, including under permissive policy.
#[test]
fn text_module_limits() {
    for text in ["", "\"\n🌊"] {
        let module = TextModule::new(text);
        let reference = run(module.compile(&Local, &Policy::default())).unwrap();
        let source = reference.source().unwrap();
        for policy in [Policy::default(), Policy::permissive()] {
            for (resource, amount) in [
                (Resource::ParseWork, source.len()),
                (Resource::MemoryBytes, reference.byte_len() + source.len()),
                (Resource::VerifyWork, reference.verify_work()),
                (
                    Resource::CompileWork,
                    text.chars().count()
                        + source.chars().count()
                        + text.encode_utf16().count()
                        + 18,
                ),
            ] {
                let mut limited = policy.clone();
                for limit in [0, amount - 1] {
                    limited.set(resource, Limit::Finite(limit));
                    assert_eq!(
                        run(module.compile(&Local, &limited)).err(),
                        Some(Fault::Exhausted(resource))
                    );
                }
                limited.set(resource, Limit::Finite(amount));
                assert_eq!(
                    run(module.compile(&Local, &limited)).unwrap().source(),
                    Some(source)
                );
            }
        }
    }
}

/// A data-module key must fill exactly its reservation. A shortened
/// iterator cannot smuggle leftover provider bytes into cache identity.
#[test]
fn module_identity_rejects_partial_utf8() {
    for (text, size, ok) in [("🐈", 5, false), ("🐈", 3, false), ("🐈", 4, true)] {
        let mut budget = Budget::new(&Policy::default());
        let mut bytes = vec![b'x'; size];
        let outcome = identity(text.chars(), &Local, &mut budget, size, &mut bytes);
        if ok {
            assert_eq!(outcome, Ok(text));
        } else {
            assert_eq!(outcome, Err(Fault::Capacity));
        }
    }
}

/// A JSON module has one live default binding. Its data cannot run guest
/// code, and each realm gets its own object even when the bytecode is shared.
#[test]
fn json_module_cycles_and_reuse() {
    let json = r#"{"__proto__":0,"a":[false,null,-0,1e9999,{"":"🐈\ud800"}],
                   "__proto__":{"marker":42},"b":true,"x":"\"; throw 1;//"}"#;
    let policy = Policy::default();
    let temporary = json.to_owned();
    let module = JsonModule::new(&temporary);
    let identity: String = module.cache_source().collect();
    let direct = run(module.compile(&Local, &JsonScratch, &policy)).unwrap();
    drop(temporary);
    assert_eq!(direct.source(), Some(identity.as_str()));
    assert!(matches!(
        run(import_cache(
            &Local,
            json,
            JsonModule::OPTIONS,
            &policy,
            &mut export_cache(&direct),
        )),
        Err(CacheError::Source)
    ));
    let cached = run(import_cache(
        &Local,
        &identity,
        JsonModule::OPTIONS,
        &policy,
        &mut export_cache(&direct),
    ))
    .unwrap();
    let check = r#"early && read() === data && names === 'default'
        && Object.getPrototypeOf(data) === Object.prototype
        && Object.keys(data).join() === '__proto__,a,b,x'
        && Object.hasOwn(data, '__proto__') && data.marker === undefined
        && data.__proto__.marker === 42 && data.b === true
        && data.x === '"; throw 1;//'
        && Array.isArray(data.a) && data.a.length === 5 && data.a[0] === false
        && data.a[1] === null && Object.is(data.a[2], -0) && data.a[3] === Infinity
        && data.a[4][''] === '\u{1f408}\ud800'"#;
    for program in [direct, cached] {
        let mut sources = registry(&[
            "import '1'; export {default as value} from '2';
             import value from '2'; import * as ns from '2';
             globalThis.data = value;
             globalThis.read = () => ns.default;
             globalThis.names = Object.keys(ns).join();",
            "import {value} from '0'; globalThis.early = value === undefined;
             JSON.parse = function () { throw 1; };
             Object.defineProperty(Object.prototype, 'b', {set() { throw 2; }});",
        ]);
        sources.push(program);
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let realm = Realm::new(&Local, &policy);
            run(realm.execute_module(ModuleKey(0), &sources, &Loader::default())).unwrap();
            assert_eq!(script(&realm, check), Value::Boolean(true));
            assert_eq!(
                script(&realm, "++data.__proto__.marker"),
                Value::Number(43.0)
            );
            let mut out = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut out).unwrap();
            let replay = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut out.input(),
            ))
            .unwrap();
            for instance in [&realm, &replay] {
                assert_eq!(
                    script(instance, "--read().__proto__.marker"),
                    Value::Number(42.0)
                );
                assert_eq!(script(instance, check), Value::Boolean(true));
            }
        }
    }
}

/// Parsing checks the whole JSON grammar during loading. Diagnostics count
/// UTF-16 units and never expose the source string.
#[test]
fn json_module_syntax() {
    for (text, unit) in [
        ("", 0),
        ("[1,]", 3),
        ("01", 1),
        ("true null", 5),
        (r#"{"🐈": }"#, 7),
        (r#""\x41""#, 2),
        ("export default null;", 0),
    ] {
        let error = run(JsonModule::new(text).compile(&Local, &JsonScratch, &Policy::default()))
            .err()
            .unwrap();
        assert_eq!(error, JsonModuleError::Syntax { unit }, "{text:?}");
        assert_eq!(
            error.to_string(),
            format!("invalid JSON module at code unit {unit}")
        );
        assert!(std::error::Error::source(&error).is_none());
    }
}

/// A short parse buffer and a representation overflow remain distinct
/// terminal faults. Supplying the exact record count permits a clean retry.
#[test]
fn json_module_preserves_parser_storage_errors() {
    let input: Vec<_> = "[1]".encode_utf16().collect();
    let mut slots = [JsonModuleSlot::default(); 2];
    let short = jillclimb_json::parse(&input, &mut slots[..1], || Ok::<_, Stop>(())).unwrap_err();
    let fault = JsonModuleError::<Infallible>::from(short);
    assert_eq!(fault, JsonModuleError::Fault(Fault::Capacity));
    assert_eq!(
        jillclimb_json::parse(&input, &mut slots, || Ok::<_, Stop>(())).unwrap(),
        2
    );
    let overflow = JsonModuleError::<Infallible>::from(jillclimb_json::ParseError::Overflow);
    assert_eq!(overflow, JsonModuleError::Fault(Fault::Overflow));
    assert_ne!(fault, overflow);
}

/// Every live reservation and work pass is metered. Re-enabling just one
/// limit also constrains a permissive compilation.
#[test]
fn json_module_limits() {
    let module = JsonModule::new("null");
    let reference = run(module.compile(&Local, &JsonScratch, &Policy::default())).unwrap();
    let source = reference.source().unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        for (resource, amount) in [
            (Resource::ParseWork, source.len() + 16),
            (Resource::CompileWork, 1 + source.len() + 18),
            (
                Resource::MemoryBytes,
                16 + size_of::<JsonModuleSlot>() + source.len() + reference.byte_len(),
            ),
            (Resource::VerifyWork, reference.verify_work()),
        ] {
            let mut limited = policy.clone();
            for limit in [0, amount - 1] {
                limited.set(resource, Limit::Finite(limit));
                let error = run(module.compile(&Local, &JsonScratch, &limited))
                    .err()
                    .unwrap();
                assert_eq!(error, JsonModuleError::Fault(Fault::Exhausted(resource)));
                assert_eq!(
                    std::error::Error::source(&error).unwrap().to_string(),
                    error.to_string()
                );
            }
            limited.set(resource, Limit::Finite(amount));
            assert_eq!(
                run(module.compile(&Local, &JsonScratch, &limited))
                    .unwrap()
                    .source(),
                Some(source)
            );
        }
    }
}

/// Sibling values share two temporary registers. Nested containers preserve
/// all their active parents without using a native call stack.
#[test]
fn json_module_registers_follow_depth() {
    let width = 512;
    let depth = 128;
    let flat = format!("[{}0]", "1,".repeat(width - 1));
    let nested = format!("{}7{}", "[".repeat(depth), "]".repeat(depth));
    let policy = Policy::default();
    let mut sources = registry(&["import a from '1'; import b from '2';
         globalThis.width = a.length;
         let x = b, n = 0; while (Array.isArray(x)) { n++; x = x[0]; }
         globalThis.depth = x === 7 && n;"]);
    for (json, registers) in [(&flat, 3), (&nested, depth + 2)] {
        let program = run(JsonModule::new(json).compile(&Local, &JsonScratch, &policy)).unwrap();
        assert_eq!(
            usize::try_from(program.layout().registers).unwrap(),
            registers
        );
        sources.push(program);
    }
    let realm = Realm::new(&Local, &policy);
    run(realm.execute_module(ModuleKey(0), &sources, &Loader::default())).unwrap();
    assert_eq!(script(&realm, "width"), Value::Number(512.0));
    assert_eq!(script(&realm, "depth"), Value::Number(128.0));
}

/// Module awaits use FIFO jobs, preserve lexical cells and import.meta,
/// and complete through a separate reaction after the final body effect.
#[test]
fn asynchronous_root() {
    let sources = registry(&[
        "import { value, bump } from '1';
         globalThis.first = import.meta;
         globalThis.read = () => value;
         { let x = await value; if (x !== 40 || first !== import.meta) throw 1;
           bump(); if (await value !== 41) throw 2; bump(); }
         ({ get then() { throw 'not a returned thenable'; } });",
        "export let value = 40; export function bump() { ++value; }
         export async function later() { await 0; }",
        "await 99; throw 3;",
    ]);
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let Value::Object(promise) =
            run(realm.execute_module(ModuleKey(0), &sources, &Loader::default())).unwrap()
        else {
            panic!("missing evaluation promise");
        };
        for count in [40.0, 41.0, 42.0] {
            assert_eq!(realm.promise_result(promise).unwrap(), None);
            assert_eq!(script(&realm, "read()"), Value::Number(count));
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert_eq!(
            realm.promise_result(promise).unwrap(),
            Some(Value::Undefined)
        );
        assert!(!run(realm.run_next_job()).unwrap());
    }
}

/// Even an unreachable await marks its module asynchronous. Uncaught
/// throws and rejected awaits preserve the original exception identity.
#[test]
fn asynchronous_root_rejection() {
    for source in [
        "if(false) await 1; throw marker;",
        "await Promise.reject(marker); throw 42;",
        "try { await { then(resolve, reject) { reject(1) } }; }
         finally { await 0; throw marker; }",
    ] {
        let programs = registry(&[source]);
        for policy in [Policy::default(), Policy::permissive()] {
            let realm = Realm::new(&Local, &policy);
            let marker = script(&realm, "globalThis.marker = {};");
            let Value::Object(promise) = run(realm.execute(&programs[0])).unwrap() else {
                panic!("missing evaluation promise");
            };
            assert_eq!(realm.promise_result(promise).unwrap(), None);
            for _ in 0..8 {
                if !run(realm.run_next_job()).unwrap() {
                    break;
                }
            }
            assert!(matches!(
                realm.promise_result(promise),
                Err(ExecutionError::Exception(value)) if value == marker
            ));
            assert!(!run(realm.run_next_job()).unwrap());
        }
    }
}

/// A throwing promise constructor getter fails inside the awaiting try
/// statement, before a continuation is parked. Only module completion
/// needs a job.
#[test]
fn await_catches_constructor_error() {
    let programs = registry(&["
        const p = Promise.resolve();
        const reason = {};
        Object.defineProperty(p, 'constructor', {get() { throw reason; }});
        try { await p; } catch (error) { globalThis.caught = error === reason; }
    "]);
    let realm = Realm::new(&Local, &Policy::default());
    let Value::Object(result) = run(realm.execute(&programs[0])).unwrap() else {
        panic!("missing module promise");
    };
    assert_eq!(script(&realm, "caught"), Value::Boolean(true));
    assert_eq!(realm.promise_result(result).unwrap(), None);
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(
        realm.promise_result(result).unwrap(),
        Some(Value::Undefined)
    );
    assert!(!run(realm.run_next_job()).unwrap());
}

/// An empty job queue is not evidence of evaluation completion. Observation
/// never reads a guest method or advances a parked evaluation.
#[test]
fn pending_module_and_explicit_resume() {
    let programs =
        registry(&["globalThis.answer = await new Promise(r => { globalThis.wake = r });"]);
    let realm = Realm::new(&Local, &Policy::default());
    let Value::Object(promise) = run(realm.execute(&programs[0])).unwrap() else {
        panic!("missing evaluation promise");
    };
    assert!(!run(realm.run_next_job()).unwrap());
    assert_eq!(realm.promise_result(promise).unwrap(), None);
    script(
        &realm,
        "Promise.prototype.then = () => { throw 1 }; wake(42)",
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(script(&realm, "answer"), Value::Number(42.0));
    assert_eq!(realm.promise_result(promise).unwrap(), None);
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(
        realm.promise_result(promise).unwrap(),
        Some(Value::Undefined)
    );
    let Value::Object(other) = script(&realm, "({ get then() { throw 2 } })") else {
        panic!("missing ordinary object");
    };
    assert!(matches!(
        realm.promise_result(other),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
}

/// An earlier synchronous throw prevents an asynchronous sibling's body.
/// Job exhaustion remains outside guest exception handling.
#[test]
fn asynchronous_graph_admission() {
    let deps = registry(&[
        "import '1'; import '2';",
        "throw 42;",
        "globalThis.ran=1;await 1;",
    ]);
    let root = registry(&["try { await 1; } catch (e) {}"]);
    for mut policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert!(matches!(
            run(realm.execute_module(ModuleKey(0), &deps, &Loader::default())),
            Err(ModuleError::Execution(ExecutionError::Exception(
                Value::Number(42.0)
            )))
        ));
        assert_eq!(script(&realm, "globalThis.ran"), Value::Undefined);
        policy.set(Resource::Jobs, Limit::Finite(0));
        let realm = Realm::new(&Local, &policy);
        assert!(matches!(
            run(realm.execute(&root[0])),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Jobs)))
        ));
    }
}

/// A top-level continuation can await repeatedly on a bounded native
/// stack. Its final completion job survives either snapshot encoding.
#[test]
fn queued_module_completion() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let programs = registry(&["for (let i=0; i<128; ++i) await 0;"]);
            for policy in [Policy::default(), Policy::permissive()] {
                let realm = Realm::new(&Local, &policy);
                let Value::Object(promise) = run(realm.execute(&programs[0])).unwrap() else {
                    panic!("missing evaluation promise");
                };
                for _ in 0..128 {
                    assert!(run(realm.run_next_job()).unwrap());
                }
                assert_eq!(realm.promise_result(promise).unwrap(), None);
                for encoding in [Encoding::Fixed, Encoding::Varint] {
                    let mut output = Output::new(encoding);
                    let checkpoint = realm.snapshot(&mut output).unwrap();
                    let copy = run(Realm::restore(
                        &Local,
                        &policy,
                        &checkpoint,
                        &mut output.input(),
                    ))
                    .unwrap();
                    assert_eq!(copy.promise_result(promise).unwrap(), None);
                    assert!(run(copy.run_next_job()).unwrap());
                    assert!(!run(copy.run_next_job()).unwrap());
                    assert_eq!(
                        copy.promise_result(promise).unwrap(),
                        Some(Value::Undefined)
                    );
                }
                assert!(run(realm.run_next_job()).unwrap());
                assert_eq!(
                    realm.promise_result(promise).unwrap(),
                    Some(Value::Undefined)
                );
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Parked modules keep their namespace, private iteration cursor, import
/// metadata and live lexical cells at every idle cut through both codecs.
#[test]
fn restored_module_awaits() {
    let sources = registry(&[
        "import * as ns from '1';
         globalThis.read = () => ns.n;
         let meta = import.meta, keys = '';
         for (let key in {a:1, b:2}) {
           keys += await key;
           ns.bump();
         }
         try { await Promise.reject(meta); }
         catch(e) { if (e !== import.meta || keys !== 'ab') throw 1; }
         if (read() !== 42) throw 2;",
        "export let n=40; export function bump(){n++}",
    ]);
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let realm = Realm::new(&Local, &policy);
            let Value::Object(promise) =
                run(realm.execute_module(ModuleKey(0), &sources, &Loader::default())).unwrap()
            else {
                panic!("missing evaluation promise");
            };
            for n in [40.0, 41.0, 42.0, 42.0] {
                let mut out = Output::new(encoding);
                let checkpoint = realm.snapshot(&mut out).unwrap();
                let copy = run(Realm::restore(
                    &Local,
                    &policy,
                    &checkpoint,
                    &mut out.input(),
                ))
                .unwrap();
                for instance in [&realm, &copy] {
                    assert_eq!(instance.promise_result(promise).unwrap(), None);
                    assert_eq!(script(instance, "read()"), Value::Number(n));
                    assert!(run(instance.run_next_job()).unwrap());
                }
                let mut original = Output::new(encoding);
                let mut restored = Output::new(encoding);
                let first = realm.snapshot(&mut original).unwrap();
                let second = copy.snapshot(&mut restored).unwrap();
                assert_eq!(original.bytes(), restored.bytes());
                for &resource in Resource::ALL {
                    assert_eq!(
                        first.budget().used(resource),
                        second.budget().used(resource)
                    );
                }
            }
            assert_eq!(
                realm.promise_result(promise).unwrap(),
                Some(Value::Undefined)
            );
            assert!(!run(realm.run_next_job()).unwrap());
        }
    }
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
        let error = result.unwrap_err();
        assert_eq!(error.to_string(), "module linking failed with SyntaxError");
        assert!(std::error::Error::source(&error).is_none());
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
    let error = result.as_ref().unwrap_err();
    assert_eq!(error.to_string(), "uncaught JavaScript exception");
    assert!(std::error::Error::source(error).unwrap().source().is_none());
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

/// Static keys match exactly after decoding. An unknown key prevents
/// resolver access, and a known key still requires a grant.
#[test]
fn static_attribute_keys_precede_resolution() {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let loader = Loader::default();
        script(&realm, "let effects = 0;");
        for key in ["", "A", "az", r"a\0", r"\ud83d", "🐉"] {
            let root = format!("export * from '1' with {{ z:'ok', '{key}':'' }}; effects++;");
            let sources = registry(&[&root, "effects++;"]);
            assert!(matches!(
                run(realm.execute_module(ModuleKey(0), &sources, &loader)),
                Err(ModuleError::Link(ErrorKind::Syntax))
            ));
        }
        assert!(loader.requests.lock().unwrap().is_empty());
        let denied = registry(&["import 'denied' with { a: 'ok' }; effects++;"]);
        assert!(matches!(
            run(realm.execute_module(ModuleKey(0), &denied, &loader)),
            Err(ModuleError::Execution(ExecutionError::Fault(
                Fault::MissingCapability(Capability::ModuleLoader)
            )))
        ));
        assert_eq!(script(&realm, "effects"), Value::Number(0.0));
        let valid = registry(&[
            r"import '1' with { '\ud83d\udc08': 'ok' }; effects *= 2;",
            "effects += 21;",
        ]);
        run(realm.execute_module(ModuleKey(0), &valid, &loader)).unwrap();
        assert_eq!(script(&realm, "effects"), Value::Number(42.0));
        let requests = loader.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].attributes, [("🐈".to_owned(), "ok".to_owned())]);
    }
}

/// Fuel spent comparing keys remains charged after a link error. A
/// shorter allowance must stop outside guest exception handling.
#[test]
fn static_attribute_check_obeys_fuel() {
    let sources = registry(&["import '1' with { '🐉': '' };", ""]);
    let loader = Loader::default();
    let realm = Realm::new(&Local, &Policy::default());
    assert!(matches!(
        run(realm.execute_module(ModuleKey(0), &sources, &loader)),
        Err(ModuleError::Link(ErrorKind::Syntax))
    ));
    let saved = realm.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
    let spent = saved.budget().used(Resource::Fuel);
    assert!(spent > 0);
    for mut policy in [Policy::default(), Policy::permissive()] {
        for fuel in [spent - 1, spent] {
            policy.set(Resource::Fuel, Limit::Finite(fuel));
            let realm = Realm::new(&Local, &policy);
            let task = realm.execute_module(ModuleKey(0), &sources, &loader);
            if fuel == spent {
                assert!(matches!(
                    run(task),
                    Err(ModuleError::Link(ErrorKind::Syntax))
                ));
            } else {
                assert!(jillclimb_host::poll(task).is_pending());
            }
        }
    }
    assert!(loader.requests.lock().unwrap().is_empty());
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

/// A module that throws can leave its namespace reachable. An uninitialized
/// lexical export must still throw after restore, unlike a hoisted var.
#[test]
fn namespace_after_abrupt_evaluation() {
    let modules = registry(&["import * as self from '0'; saved=self;
         export function read() { return late }
         throw 42;
         export var early;
         export const late=1;"]);
    let inspect = "(() => {
        let errors=0;
        try { saved.late } catch(e) { if(e instanceof ReferenceError) errors++ }
        try { saved.read() } catch(e) { if(e instanceof ReferenceError) errors++ }
        return errors===2 && 'late' in saved && 'early' in saved && saved.early===undefined;
    })()";
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        script(&realm, "let saved;");
        assert!(matches!(
            run(realm.execute_module(ModuleKey(0), &modules, &Loader::default())),
            Err(ModuleError::Execution(ExecutionError::Exception(
                Value::Number(42.0)
            )))
        ));
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut data = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut data).unwrap();
            let replay = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut data.input(),
            ))
            .unwrap();
            for current in [&realm, &replay] {
                assert_eq!(script(current, inspect), Value::Boolean(true));
            }
        }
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

/// A namespace read can fail before collection or between inputs.
/// Close only acquired iterators and preserve the original `ReferenceError`.
#[test]
fn zip_reads_live_exports_in_acquisition_order() {
    check_self_import(
        "let seen='';
         export let a={
             get next(){ seen+='n'; return () => ({ done: true }) },
             return(){ seen+='r'; throw 2 }
         };
         fails(()=>Iterator.zip([a],ns),ReferenceError);
         if (seen!=='') throw 3;
         fails(()=>Iterator.zipKeyed(ns),ReferenceError);
         if (seen!=='nr') throw 4;
         export let mode=[7];
         a=[8];
         const both=Iterator.zipKeyed(ns), row=both.next().value;
         if (row.a!==8 || row.mode!==7 || !both.next().done) throw 5;
         mode='strict';
         const unequal=Iterator.zip([[1],[]],ns);
         mode='longest';
         fails(()=>unequal.next(),TypeError);
         if (!unequal.next().done || seen!=='nr') throw 6;",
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

/// A bound arrow can inherit "prototype" from a namespace. The lookup
/// must observe both the temporal dead zone and subsequent live updates.
#[test]
fn namespace_instanceof() {
    check_self_import(
        "const target = () => {}, outer = target.bind(null), item = {};
         Object.setPrototypeOf(target, ns);
         export const first = 0;
         fails(() => item instanceof outer, ReferenceError);
         export let prototype = Object.prototype;
         if (!(item instanceof outer)) throw 2;
         prototype = {};
         if (item instanceof outer) throw 3;",
    );
}

/// A namespace in the global prototype chain rejects sloppy block
/// function writes, even for names it does not export.
#[test]
fn namespace_rejects_block_function_writes() {
    let modules = registry(&["import * as ns from '0';
         export const alias = 42;
         globalThis.alias = globalThis.extra = 0;
         Object.setPrototypeOf(globalThis, ns);"]);
    let realm = Realm::new(&Local, &Policy::default());
    run(realm.execute_module(ModuleKey(0), &modules, &Loader::default())).unwrap();
    assert_eq!(
        script(
            &realm,
            "if (!delete globalThis.alias || !delete globalThis.extra) throw 1;
             { function alias(){} function extra(){} }
             !Object.hasOwn(globalThis, 'alias') && !Object.hasOwn(globalThis, 'extra')
                 && globalThis.alias === 42",
        ),
        Value::Boolean(true)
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

/// A static resolver and both policy presets leave dynamic authority
/// disabled. The loader sees an exact UTF-16 request without normalization.
#[test]
fn static_resolver_does_not_authorize_import_calls() {
    let loader = Loader::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let source = r"import('\ud800')";
        let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let request = jillclimb::DynamicRequest::new(code.borrowed().unwrap(), &[0xd800]);
        assert_eq!(request.referrer_id(), None);
        assert_eq!(request.referrer().source(), Some(source));
        assert_eq!(request.specifier(), &[0xd800]);
        assert!(matches!(
            run(loader.resolve_dynamic(request)).unwrap(),
            ModuleResolution::Denied
        ));
        assert!(!jillclimb::ImportPermission::granted(
            jillclimb::ImportHost::imports(&Local)
        ));
    }
    assert!(loader.requests.lock().unwrap().is_empty());
}

/// Repeated graphs retain different cells for the same program, while
/// namespace, named import, and closure reads within a graph must agree.
#[test]
fn namespace_jobs_and_reciprocal_owners() {
    use Atom::{U8, U32, U64};
    use jillclimb::{Atom, SnapshotError, SnapshotReader, SnapshotRecordError, SnapshotWriter};
    let sources = registry(&[
        "import * as b from '1'; import {live, set} from '2';
         saved=b; read=()=>live; const index=++count;
         Promise.resolve(index).then(n=>{ set(73+n); if (b.value!==live) throw 1;
         trace=trace*10+n; });",
        "export {live as value, fixed} from '2'; export * as base from '2';",
        "export let live=73; export const fixed={}; export function set(n) { live=n; }",
    ]);
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let realm = Realm::new(&Local, &policy);
            script(&realm, "let count=0, trace=0, saved, read;");
            run(realm.execute_module(ModuleKey(0), &sources, &Loader::default())).unwrap();
            script(&realm, "let old=saved, oldRead=read;");
            run(realm.execute_module(ModuleKey(0), &sources, &Loader::default())).unwrap();
            let mut output = Output::new(encoding);
            let cp = realm.snapshot(&mut output).unwrap();
            assert_eq!(cp.budget().used(Resource::Modules), 6);
            let mut input = output.input();
            let mut atoms = Vec::new();
            while let Some(value) = input.read().unwrap() {
                atoms.push(value);
            }
            let mut ids = Vec::new();
            let mut owners = Vec::new();
            for (i, row) in atoms.windows(5).enumerate() {
                if let [U8(16), U32(owner), U8(1), U8(4), U64(bits)] = row
                    && *bits == 73.0f64.to_bits()
                {
                    owners.push((i + 1, *owner));
                }
                if let [U8(17), U32(_), U32(_), U8(0), U32(cell)] = row {
                    ids.push(*cell);
                }
            }
            assert_eq!(owners.len(), 2);
            let links = atoms
                .windows(4)
                .enumerate()
                .filter_map(|(i, row)| {
                    if let [U8(11 | 12), U32(_), U32(_), U32(cell)] = row
                        && ids.contains(cell)
                    {
                        Some((i + 3, *cell))
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>();
            assert_eq!(links.len(), 6);
            for fields in [owners, links] {
                for index in 0..fields.len() {
                    let (pos, key) = fields[index];
                    for bad in [0, fields[(index + 1) % fields.len()].1, u32::MAX] {
                        let mut invalid = Output::new(encoding);
                        atoms[pos] = U32(bad);
                        for &atom in &atoms {
                            invalid.write(atom).unwrap();
                        }
                        let result =
                            run(Realm::restore(&Local, &policy, &cp, &mut invalid.input()));
                        // Zero cannot represent an owner or export. A different
                        // nonzero ID must fail the reciprocal reference check.
                        let error = result.err().unwrap();
                        if bad == 0 {
                            assert!(matches!(error, SnapshotError::Invalid), "{pos} {error:?}");
                        } else {
                            assert!(
                                matches!(
                                    error,
                                    SnapshotError::Record(SnapshotRecordError::Reference)
                                ),
                                "site {pos} {key} -> {bad} {error:?}"
                            );
                        }
                        atoms[pos] = U32(key);
                    }
                }
            }
            let replay = run(Realm::restore(&Local, &policy, &cp, &mut output.input())).unwrap();
            for r in [&realm, &replay] {
                assert_eq!(
                    script(
                        r,
                        "saved!==old && old.base!==saved.base && saved.fixed===saved.base.fixed
                             && saved.fixed!==old.fixed"
                    ),
                    Value::Boolean(true)
                );
                assert!(run(r.run_next_job()).unwrap());
                assert_eq!(
                    script(
                        r,
                        "oldRead()===74 && old.value===74 && read()===73 && trace===1"
                    ),
                    Value::Boolean(true)
                );
                assert!(run(r.run_next_job()).unwrap());
                assert!(!run(r.run_next_job()).unwrap());
                assert_eq!(
                    script(
                        r,
                        "old.base.live===74 && saved.base.live===75 && read()===75 && trace===12"
                    ),
                    Value::Boolean(true)
                );
            }
            let mut live = Output::new(encoding);
            let before = realm.snapshot(&mut live).unwrap();
            let mut resumed = Output::new(encoding);
            let after = replay.snapshot(&mut resumed).unwrap();
            assert_eq!(live.bytes(), resumed.bytes());
            for &r in Resource::ALL {
                assert_eq!(before.budget().used(r), after.budget().used(r));
            }
        }
    }
}

/// Completing an earlier sibling during a cyclic load publishes no guest
/// effects if a later dependency is missing. A retry uses fresh postorder.
#[test]
fn retry_after_an_earlier_cycle_closed() {
    let sources = registry(&[
        r"import {a} from '1'; import {b} from '2'; import '\x31';
          order += 'R'; result = a+b;",
        "export {a} from '3'; order += 'A';",
        "export {b} from '4'; order += 'B';",
        "import '0'; export const a=20; order += 'C';",
        "import '1'; export const b=22; order += 'D';",
    ]);
    let edges = [(0, "1"), (1, "3"), (3, "0"), (0, "2"), (2, "4"), (4, "1")];
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Modules, Limit::Finite(sources.len()));
        let realm = Realm::new(&Local, &policy);
        script(&realm, "let order='', result=-1;");
        let mut original = Output::new(Encoding::Fixed);
        let before = realm.snapshot(&mut original).unwrap();
        let loader = Loader::default();
        assert!(matches!(
            run(std::pin::pin!(realm.execute_module(
                ModuleKey(0),
                &sources[..4],
                &loader
            ))),
            Err(ModuleError::Execution(ExecutionError::Fault(
                Fault::InvalidState
            )))
        ));
        let mut current = Output::new(Encoding::Fixed);
        let after = realm.snapshot(&mut current).unwrap();
        assert_eq!(current.bytes(), original.bytes());
        assert!(after.budget().used(Resource::Fuel) > before.budget().used(Resource::Fuel));
        for &resource in Resource::ALL {
            if resource.is_live() {
                assert_eq!(
                    before.budget().used(resource),
                    after.budget().used(resource),
                    "{resource:?}"
                );
            }
        }
        run(std::pin::pin!(realm.execute_module(
            ModuleKey(0),
            &sources,
            &loader
        )))
        .unwrap();
        assert_eq!(
            script(&realm, "order === 'CADBR' && result === 42"),
            Value::Boolean(true)
        );
        let requests = loader.requests.lock().unwrap();
        let observed = requests
            .iter()
            .map(|r| (r.referrer.0, r.specifier.as_str()));
        assert!(observed.eq(edges[..5].iter().chain(&edges).copied()));
    }
}

/// A sibling runs before the paused child, while both parents wait.
/// Restoring after each ready job preserves DFS order, fuel and the
/// exact reason when the first asynchronous dependency rejects.
#[test]
fn asynchronous_parents_survive_each_job() {
    let programs = registry(&[
        "import '1'; import '3'; log+='R';",
        "import '2'; log+='P'; await 0; log+='p';",
        "log+='A'; await 0; if (fail) throw token; log+='a';",
        "log+='B';",
    ]);
    for codec in [Encoding::Fixed, Encoding::Varint] {
        for fail in [true, false] {
            let policy = Policy::default();
            let live = Realm::new(&Local, &policy);
            let token = script(
                &live,
                &format!("globalThis.fail={fail}; globalThis.log=''; globalThis.token={{}}"),
            );
            let Value::Object(id) =
                run(live.execute_module(ModuleKey(0), &programs, &Loader::default())).unwrap()
            else {
                panic!("missing graph promise")
            };
            assert_eq!(live.promise_result(id).unwrap(), None);
            assert_eq!(script(&live, "log==='AB'"), Value::Boolean(true));
            let mut out = Output::new(codec);
            let saved = live.snapshot(&mut out).unwrap();
            let mut copy = run(Realm::restore(&Local, &policy, &saved, &mut out.input())).unwrap();
            for _ in 0..8 {
                let advanced = run(live.run_next_job()).unwrap();
                assert_eq!(run(copy.run_next_job()).unwrap(), advanced);
                let mut before = Output::new(codec);
                let direct = live.snapshot(&mut before).unwrap();
                let mut out = Output::new(codec);
                let saved = copy.snapshot(&mut out).unwrap();
                assert_eq!(
                    direct.budget().used(Resource::Fuel),
                    saved.budget().used(Resource::Fuel)
                );
                assert_eq!(before.bytes(), out.bytes());
                copy = run(Realm::restore(&Local, &policy, &saved, &mut out.input())).unwrap();
                if !advanced {
                    break;
                }
            }
            for r in [&live, &copy] {
                if fail {
                    assert!(
                        matches!(r.promise_result(id),Err(ExecutionError::Exception(v)) if v==token)
                    );
                    assert_eq!(script(r, "log==='AB'"), Value::Boolean(true));
                } else {
                    assert_eq!(r.promise_result(id).unwrap(), Some(Value::Undefined));
                    assert_eq!(script(r, "log==='ABaPpR'"), Value::Boolean(true));
                }
            }
        }
    }
}

/// A failed cycle excludes ancestors from later jobs. Bodies that were
/// already running or became ready in the same job keep their effects.
/// V8 produces these three traces, including the nested synchronous throw.
#[test]
fn failed_cycles_keep_only_started_or_ready_bodies() {
    let later = [
        "import '1'; import '2'; trace+='A';",
        "trace+='B'; await 0; throw token;",
        "import '0'; import '3'; trace+='C';",
        "trace+='D'; await 0; await 0; trace+='d';",
    ];
    let nested = [
        "import '1'; trace+='A';",
        "import '2'; import '4'; trace+='B';",
        "import '1'; import '3'; trace+='C';",
        "trace+='D'; await 0; trace+='d';",
        "trace+='E'; throw token;",
    ];
    let together = [
        "import '1'; import '2'; trace+='A';",
        "import '3'; trace+='B'; throw token;",
        "import '0'; import '3'; trace+='C';",
        "trace+='D'; await 0; trace+='d';",
    ];
    for (modules, expected, synchronous) in [
        (later.as_slice(), "BDd", false),
        (nested.as_slice(), "DEd", true),
        (together.as_slice(), "DdBC", false),
    ] {
        let policy = Policy::default();
        let programs = registry(modules);
        let mut realm = Realm::new(&Local, &policy);
        let token = script(&realm, "globalThis.trace=''; globalThis.token={}");
        let evaluation =
            match run(realm.execute_module(ModuleKey(0), &programs, &Loader::default())) {
                Err(ModuleError::Execution(ExecutionError::Exception(v)))
                    if synchronous && v == token =>
                {
                    None
                }
                Ok(Value::Object(id)) if !synchronous => Some(id),
                other => panic!("unexpected evaluation {other:?}"),
            };
        loop {
            let mut out = Output::new(Encoding::Varint);
            let saved = realm.snapshot(&mut out).unwrap();
            realm = run(Realm::restore(&Local, &policy, &saved, &mut out.input())).unwrap();
            if !run(realm.run_next_job()).unwrap() {
                break;
            }
        }
        if let Some(id) = evaluation {
            assert!(
                matches!(realm.promise_result(id), Err(ExecutionError::Exception(v)) if v == token)
            );
        }
        assert_eq!(
            script(&realm, &format!("trace === '{expected}'")),
            Value::Boolean(true)
        );
    }
}

/// A failed walk can link a cycle without starting it. Entering at the
/// other member reverses its evaluation order and changes its root.
#[test]
fn reenter_unvisited_cycle() {
    let modules = registry(&[
        "import '1'; import '2'; log += 'R';",
        "log += 'X'; throw marker;",
        "import '3'; log += 'A'; await 0; log += 'a';",
        "import '2'; log += 'B';",
    ]);
    let loader = Loader {
        shared: true,
        ..Loader::default()
    };
    let policy = Policy::default();
    for codec in [Encoding::Fixed, Encoding::Varint] {
        let live = Realm::new(&Local, &policy);
        let marker = script(&live, "globalThis.log=''; globalThis.marker={}");
        for _ in 0..2 {
            assert!(matches!(
                run(live.execute_module(ModuleKey(0), &modules, &loader)),
                Err(ModuleError::Execution(ExecutionError::Exception(e))) if e == marker
            ));
            assert_eq!(script(&live, "log==='X'"), Value::Boolean(true));
        }
        let mut out = Output::new(codec);
        let saved = live.snapshot(&mut out).unwrap();
        let copy = run(Realm::restore(&Local, &policy, &saved, &mut out.input())).unwrap();
        for realm in [&live, &copy] {
            let top = run(realm.execute_module(ModuleKey(3), &modules, &loader)).unwrap();
            let Value::Object(p) = top else {
                panic!("expected graph promise")
            };
            assert_eq!(script(realm, "log==='XA'"), Value::Boolean(true));
            // Both entry points return the same pending top-level capability.
            assert_eq!(
                run(realm.execute_module(ModuleKey(2), &modules, &loader)).unwrap(),
                top
            );
            let mut out = Output::new(codec);
            let saved = realm.snapshot(&mut out).unwrap();
            let pending = run(Realm::restore(&Local, &policy, &saved, &mut out.input())).unwrap();
            for r in [realm, &pending] {
                // Resuming the child queues its completion reaction.
                assert!(run(r.run_next_job()).unwrap());
                assert_eq!(script(r, "log==='XAa'"), Value::Boolean(true));
                assert_eq!(r.promise_result(p).unwrap(), None);
                assert!(run(r.run_next_job()).unwrap());
                assert!(!run(r.run_next_job()).unwrap());
                assert_eq!(r.promise_result(p).unwrap(), Some(Value::Undefined));
                assert_eq!(script(r, "log==='XAaB'"), Value::Boolean(true));
            }
        }
    }
}

/// An importer outside a cycle waits for its root even when the requested
/// member finished synchronously. Guest reactions run once in FIFO order
/// after the waiting bodies, including across a checkpoint.
#[test]
fn external_import_waits_for_cycle() {
    let modules = registry(&[
        "import '1'; import '3'; log+='0';",
        "import '2'; await 0; log+='1';",
        "import '1'; log+='2';",
        "import '2'; log+='3';",
    ]);
    let policy = Policy::default();
    let live = Realm::new(&Local, &policy);
    let Value::Object(attach) = script(
        &live,
        "globalThis.log=''; p=>{p.then(()=>log+='a'); p.then(()=>log+='b');}",
    ) else {
        panic!("missing reaction installer")
    };
    let p = run(live.execute_module(ModuleKey(0), &modules, &Loader::default())).unwrap();
    run(live.call(attach, Value::Undefined, &[p])).unwrap();
    let mut out = Output::new(Encoding::Varint);
    let saved = live.snapshot(&mut out).unwrap();
    let copy = run(Realm::restore(&Local, &policy, &saved, &mut out.input())).unwrap();
    for realm in [&live, &copy] {
        assert_eq!(script(realm, "log==='2'"), Value::Boolean(true));
        while run(realm.run_next_job()).unwrap() {}
        assert_eq!(script(realm, "log==='2130ab'"), Value::Boolean(true));
    }
}

/// A failed cycle never starts a blocked body. A later rejection
/// still travels along its own dependency edges. Evaluate returns the
/// root promise, but an external static request sees the member's error.
#[test]
fn competing_cycle_rejections() {
    let modules = registry(&[
        "import '1'; import '2'; log += 'X';",
        "import '0'; await 0; log += 'A'; throw first;",
        "import '3'; log += 'Y';",
        "import '0'; await 0; await 0; log += 'B'; throw second;",
        "import '2'; log += 'Z';",
    ]);
    let loader = Loader {
        shared: true,
        ..Loader::default()
    };
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let first = script(&realm, "globalThis.log=''; globalThis.first={}");
    let second = script(&realm, "globalThis.second={}");
    let top = run(realm.execute_module(ModuleKey(0), &modules, &loader)).unwrap();
    let Value::Object(p) = top else {
        panic!("expected cycle promise")
    };
    for _ in 0..8 {
        let mut out = Output::new(Encoding::Varint);
        let saved = realm.snapshot(&mut out).unwrap();
        let copy = run(Realm::restore(&Local, &policy, &saved, &mut out.input())).unwrap();
        while run(copy.run_next_job()).unwrap() {}
        assert_eq!(
            run(copy.execute_module(ModuleKey(2), &modules, &loader)).unwrap(),
            top
        );
        assert!(matches!(copy.promise_result(p), Err(ExecutionError::Exception(e)) if e == first));
        assert!(matches!(
            run(copy.execute_module(ModuleKey(4), &modules, &loader)),
            Err(ModuleError::Execution(ExecutionError::Exception(e))) if e == second
        ));
        assert_eq!(script(&copy, "log==='AB'"), Value::Boolean(true));
        if !run(realm.run_next_job()).unwrap() {
            return;
        }
    }
    panic!("cycle did not settle");
}

/// A pending graph must retain its request rows, cycle roots and promise
/// states. A private dependency cannot become an orphan. Shared identities
/// and recorded completions must agree with the evaluation order.
#[test]
fn pending_graph_rejects_inconsistent_records() {
    for shared in [false, true] {
        check_pending_records(&Loader {
            shared,
            ..Loader::default()
        });
    }
}

fn check_pending_records(loader: &Loader) {
    use jillclimb::{
        Atom::{self, U8, U32, U64},
        SnapshotError, SnapshotReader, SnapshotWriter,
    };
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let modules = registry(&["import '1';", "await 0;"]);
    run(realm.execute_module(ModuleKey(0), &modules, loader)).unwrap();
    for codec in [Encoding::Fixed, Encoding::Varint] {
        let mut out = Output::new(codec);
        let saved = realm.snapshot(&mut out).unwrap();
        let mut input = out.input();
        let mut atoms = Vec::new();
        while let Some(atom) = input.read().unwrap() {
            atoms.push(atom);
        }
        let start = atoms.windows(11).position(|row| matches!(row,
            [U64(3), U64(_), U8(10), U32(a), U32(b), U8(1), U32(c), U32(d), U8(5), U32(_), U32(target)]
                if a == b && c == d && a == target && a < c
        )).expect("running child, waiting parent and request");
        let reject = |changes: &[(usize, Atom)]| {
            let mut changed = Output::new(codec);
            for (i, &atom) in atoms.iter().enumerate() {
                let value = changes
                    .iter()
                    .find(|(at, _)| *at == i)
                    .map_or(atom, |&(_, value)| value);
                changed.write(value).unwrap();
            }
            let restored = run(Realm::restore(
                &Local,
                &policy,
                &saved,
                &mut changed.input(),
            ));
            assert!(
                matches!(restored, Err(SnapshotError::Invalid)),
                "{changes:?}"
            );
        };
        // Every ID is still unique, but the parent must follow its dependency.
        reject(&[
            (start + 11, atoms[start + 12]),
            (start + 12, atoms[start + 11]),
        ]);
        if loader.shared {
            let root = atoms
                .windows(4)
                .position(|row| matches!(row, [U8(3), U64(0), U32(_), U8(1)]))
                .expect("shared root identity, namespace and completion");
            reject(&[(root + 1, U64(1))]); // duplicate identity
            reject(&[(root + 3, U8(3))]); // invalid completion tag
            reject(&[(root + 3, U8(0))]); // valid tag, inconsistent with a waiting root
        }
        for (field, replacement) in [
            (1, U64(2)),             // short storage
            (2, U8(5)),              // edge with no owner
            (2, U8(254)),            // unknown state
            (2, U8(9)),              // waiting leaf
            (2, U8(11)),             // completed leaf with an unsettled promise
            (4, U32(u32::MAX)),      // missing cycle root
            (5, U8(0)),              // unstarted parent with a pending promise
            (5, U8(2)),              // running parent without top-level await
            (5, U8(9)),              // dependency with no importer
            (6, atoms[start + 3]),   // duplicate code
            (7, atoms[start + 3]),   // cycle root precedes its member
            (9, U32(u32::MAX)),      // missing bytecode request
            (10, U32(u32::MAX)),     // missing target
            (10, atoms[start + 6]),  // self-edge orphans the real child
            (11, U32(u32::MAX)),     // unknown evaluation ID
            (12, atoms[start + 11]), // duplicate visit
        ] {
            reject(&[(start + field, replacement)]);
        }
        let copy = run(Realm::restore(&Local, &policy, &saved, &mut out.input())).unwrap();
        assert!(run(copy.run_next_job()).unwrap());
    }
}
