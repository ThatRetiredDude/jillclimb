//! Explicit source-text module graphs through the public embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::convert::Infallible;
use std::pin::pin;
use std::sync::Mutex;

use jillclimb::{
    Budget, CacheError, Capability, CompileError, CompileOptions, ErrorKind, ExecutionError, Fault,
    Goal, JsonModule, JsonModuleError, JsonModuleSlot, Limit, LinkFailure, LinkReason, ModuleError,
    ModuleKey, ModuleLoader, ModuleRequest, ModuleResolution, ModuleSlot, Policy, Program, Realm,
    Resource, Stop, TextModule, Value, ValueHandle, compile, export_cache, import_cache,
    module_specifier,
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
            let Err(CompileError::Syntax { .. }) = compile(
                &Local,
                include_str!("cases/resolve.raw.js"),
                options,
                &Policy::default(),
            )
            .await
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
    script_value(realm, source).raw()
}

fn script_value(realm: &Realm<'_, Local>, source: &str) -> ValueHandle {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    run(realm.execute_value(&program)).unwrap()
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
            include_str!("cases/text_module_cycles_and_reuse.js"),
            include_str!("cases/text_module_cycles_and_reuse_2.js"),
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
                let ValueHandle::String(id) = script_value(
                    instance,
                    include_str!("cases/text_module_cycles_and_reuse_3.js"),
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
    let check = include_str!("cases/json_module_cycles_and_reuse.js");
    for program in [direct, cached] {
        let mut sources = registry(&[
            include_str!("cases/json_module_cycles_and_reuse_2.js"),
            include_str!("cases/json_module_cycles_and_reuse_3.js"),
        ]);
        sources.push(program);
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let realm = Realm::new(&Local, &policy);
            run(realm.execute_module(ModuleKey(0), &sources, &Loader::default())).unwrap();
            assert_eq!(script(&realm, check), Value::Boolean(true));
            assert_eq!(
                script(
                    &realm,
                    include_str!("cases/json_module_cycles_and_reuse_4.js")
                ),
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
                    script(
                        instance,
                        include_str!("cases/json_module_cycles_and_reuse_5.js")
                    ),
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
    let mut sources = registry(&[include_str!("cases/json_module_registers_follow_depth.js")]);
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
    assert_eq!(
        script(
            &realm,
            include_str!("cases/json_module_registers_follow_depth_2.js")
        ),
        Value::Number(512.0)
    );
    assert_eq!(
        script(
            &realm,
            include_str!("cases/json_module_registers_follow_depth_3.js")
        ),
        Value::Number(128.0)
    );
}

/// Module awaits use FIFO jobs, preserve lexical cells and import.meta,
/// and complete through a separate reaction after the final body effect.
#[test]
fn asynchronous_root() {
    let sources = registry(&[
        include_str!("cases/asynchronous_root.js"),
        include_str!("cases/asynchronous_root_2.js"),
        include_str!("cases/asynchronous_root_3.js"),
    ]);
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let ValueHandle::Object(promise) =
            run(realm.execute_module_value(ModuleKey(0), &sources, &Loader::default())).unwrap()
        else {
            panic!("missing evaluation promise");
        };
        for count in [40.0, 41.0, 42.0] {
            assert_eq!(realm.promise_result(promise).unwrap(), None);
            assert_eq!(
                script(&realm, include_str!("cases/asynchronous_root_4.js")),
                Value::Number(count)
            );
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert_eq!(
            realm.promise_result(promise).unwrap(),
            Some(ValueHandle::Undefined)
        );
        assert!(!run(realm.run_next_job()).unwrap());
    }
}

/// Even an unreachable await marks its module asynchronous. Uncaught
/// throws and rejected awaits preserve the original exception identity.
#[test]
fn asynchronous_root_rejection() {
    for source in [
        include_str!("cases/asynchronous_root_rejection.js"),
        include_str!("cases/asynchronous_root_rejection_2.js"),
        include_str!("cases/asynchronous_root_rejection_3.js"),
    ] {
        let programs = registry(&[source]);
        for policy in [Policy::default(), Policy::permissive()] {
            let realm = Realm::new(&Local, &policy);
            let marker = script(
                &realm,
                include_str!("cases/asynchronous_root_rejection_4.js"),
            );
            let ValueHandle::Object(promise) = run(realm.execute_value(&programs[0])).unwrap()
            else {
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
                Err(ExecutionError::Exception(value)) if value.raw() == marker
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
    let programs = registry(&[include_str!("cases/await_catches_constructor_error.js")]);
    let realm = Realm::new(&Local, &Policy::default());
    let ValueHandle::Object(result) = run(realm.execute_value(&programs[0])).unwrap() else {
        panic!("missing module promise");
    };
    assert_eq!(
        script(
            &realm,
            include_str!("cases/await_catches_constructor_error_2.js")
        ),
        Value::Boolean(true)
    );
    assert_eq!(realm.promise_result(result).unwrap(), None);
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(
        realm.promise_result(result).unwrap(),
        Some(ValueHandle::Undefined)
    );
    assert!(!run(realm.run_next_job()).unwrap());
}

/// An empty job queue is not evidence of evaluation completion. Observation
/// never reads a guest method or advances a parked evaluation.
#[test]
fn pending_module_and_explicit_resume() {
    let programs = registry(&[include_str!("cases/pending_module_and_explicit_resume.js")]);
    let realm = Realm::new(&Local, &Policy::default());
    let ValueHandle::Object(promise) = run(realm.execute_value(&programs[0])).unwrap() else {
        panic!("missing evaluation promise");
    };
    assert!(!run(realm.run_next_job()).unwrap());
    assert_eq!(realm.promise_result(promise).unwrap(), None);
    script(
        &realm,
        include_str!("cases/pending_module_and_explicit_resume_2.js"),
    );
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(
        script(
            &realm,
            include_str!("cases/pending_module_and_explicit_resume_3.js")
        ),
        Value::Number(42.0)
    );
    assert_eq!(realm.promise_result(promise).unwrap(), None);
    assert!(run(realm.run_next_job()).unwrap());
    assert_eq!(
        realm.promise_result(promise).unwrap(),
        Some(ValueHandle::Undefined)
    );
    let ValueHandle::Object(other) = script_value(
        &realm,
        include_str!("cases/pending_module_and_explicit_resume_4.js"),
    ) else {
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
        include_str!("cases/asynchronous_graph_admission.js"),
        include_str!("cases/asynchronous_graph_admission_2.js"),
        include_str!("cases/asynchronous_graph_admission_3.js"),
    ]);
    let root = registry(&[include_str!("cases/asynchronous_graph_admission_4.js")]);
    for mut policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert!(matches!(
            run(realm.execute_module(ModuleKey(0), &deps, &Loader::default())),
            Err(ModuleError::Execution(ExecutionError::Exception(thrown))) if thrown.raw() == Value::Number(42.0)
        ));
        assert_eq!(
            script(
                &realm,
                include_str!("cases/asynchronous_graph_admission_5.js")
            ),
            Value::Undefined
        );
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
            let programs = registry(&[include_str!("cases/queued_module_completion.js")]);
            for policy in [Policy::default(), Policy::permissive()] {
                let realm = Realm::new(&Local, &policy);
                let ValueHandle::Object(promise) =
                    run(pin!(realm.execute_value(&programs[0]))).unwrap()
                else {
                    panic!("missing evaluation promise");
                };
                let root = realm.retain_object(promise).unwrap();
                for _ in 0..128 {
                    assert!(run(pin!(realm.run_next_job())).unwrap());
                }
                assert_eq!(
                    realm
                        .promise_result(realm.object_handle(&root).unwrap())
                        .unwrap(),
                    None
                );
                for encoding in [Encoding::Fixed, Encoding::Varint] {
                    let mut output = Output::new(encoding);
                    let checkpoint = realm.snapshot(&mut output).unwrap();
                    let copy = run(pin!(Realm::restore(
                        &Local,
                        &policy,
                        &checkpoint,
                        &mut output.input(),
                    )))
                    .unwrap();
                    let promise = copy
                        .restored_object(checkpoint.object(root.key()).unwrap())
                        .unwrap();
                    assert_eq!(
                        copy.promise_result(copy.object_handle(&promise).unwrap())
                            .unwrap(),
                        None
                    );
                    assert!(run(pin!(copy.run_next_job())).unwrap());
                    assert!(!run(pin!(copy.run_next_job())).unwrap());
                    assert_eq!(
                        copy.promise_result(copy.object_handle(&promise).unwrap())
                            .unwrap(),
                        Some(ValueHandle::Undefined)
                    );
                }
                assert!(run(pin!(realm.run_next_job())).unwrap());
                assert_eq!(
                    realm
                        .promise_result(realm.object_handle(&root).unwrap())
                        .unwrap(),
                    Some(ValueHandle::Undefined)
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
        include_str!("cases/restored_module_awaits.js"),
        include_str!("cases/restored_module_awaits_2.js"),
    ]);
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let realm = Realm::new(&Local, &policy);
            let ValueHandle::Object(promise) =
                run(realm.execute_module_value(ModuleKey(0), &sources, &Loader::default()))
                    .unwrap()
            else {
                panic!("missing evaluation promise");
            };
            let root = realm.retain_object(promise).unwrap();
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
                let cloned = copy
                    .restored_object(checkpoint.object(root.key()).unwrap())
                    .unwrap();
                for (instance, promise) in [
                    (&realm, realm.object_handle(&root).unwrap()),
                    (&copy, copy.object_handle(&cloned).unwrap()),
                ] {
                    assert_eq!(instance.promise_result(promise).unwrap(), None);
                    assert_eq!(
                        script(instance, include_str!("cases/asynchronous_root_4.js")),
                        Value::Number(n)
                    );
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
                realm
                    .promise_result(realm.object_handle(&root).unwrap())
                    .unwrap(),
                Some(ValueHandle::Undefined)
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
    script(&realm, include_str!("cases/live_imports.js"));
    let sources = registry(&[
        include_str!("cases/live_imports_2.js"),
        include_str!("cases/live_imports_3.js"),
        include_str!("cases/live_imports_4.js"),
    ]);
    let loader = Loader::default();
    assert_eq!(
        run(realm.execute_module(ModuleKey(0), &sources, &loader)).unwrap(),
        Value::Undefined
    );
    drop(sources);
    assert_eq!(
        script(&realm, include_str!("cases/live_imports_5.js")),
        Value::Number(42.0)
    );
    assert_eq!(
        script(&realm, include_str!("cases/asynchronous_root_4.js")),
        Value::Number(42.0)
    );
    assert_eq!(loader.requests.lock().unwrap().len(), 2);
}

/// A cycle observes hoisted functions before their module runs. Dependencies
/// execute in source order, once each, regardless of cycles or repeated edges.
#[test]
fn cyclic_order() {
    let realm = Realm::new(&Local, &Policy::default());
    script(&realm, include_str!("cases/cyclic_order.js"));
    let sources = registry(&[
        include_str!("cases/cyclic_order_2.js"),
        include_str!("cases/cyclic_order_3.js"),
        include_str!("cases/cyclic_order_4.js"),
        include_str!("cases/cyclic_order_5.js"),
    ]);
    let loader = Loader::default();
    run(realm.execute_module(ModuleKey(0), &sources, &loader)).unwrap();
    assert_eq!(
        script(&realm, include_str!("cases/cyclic_order_6.js")),
        Value::Number(1234.0)
    );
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
        include_str!("cases/star_identity.js"),
        include_str!("cases/star_identity_2.js"),
        include_str!("cases/star_identity_3.js"),
        include_str!("cases/star_identity_4.js"),
        include_str!("cases/star_identity_5.js"),
        include_str!("cases/star_identity_6.js"),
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
    script(&realm, include_str!("cases/invalid_exports.js"));
    let loader = Loader::default();
    for (texts, expected) in [
        vec![
            include_str!("cases/invalid_exports_2.js"),
            include_str!("cases/invalid_exports_3.js"),
        ],
        vec![
            include_str!("cases/invalid_exports_4.js"),
            include_str!("cases/invalid_exports_5.js"),
        ],
        vec![
            include_str!("cases/invalid_exports_6.js"),
            include_str!("cases/invalid_exports_7.js"),
            include_str!("cases/invalid_exports_8.js"),
        ],
        vec![
            include_str!("cases/invalid_exports_9.js"),
            include_str!("cases/invalid_exports_10.js"),
            include_str!("cases/invalid_exports_11.js"),
            include_str!("cases/invalid_exports_12.js"),
        ],
        vec![
            include_str!("cases/invalid_exports_13.js"),
            include_str!("cases/invalid_exports_14.js"),
        ],
        vec![include_str!("cases/invalid_exports_15.js")],
    ]
    .into_iter()
    .zip([
        r#"missing export "no" from "1""#,
        r#"missing export "no" from "1""#,
        r#"missing export "default" from "1""#,
        r#"ambiguous export "a" from "1""#,
        r#"missing export "a" from "0""#,
        r#"loader rejected module "broken""#,
    ]) {
        let sources = registry(&texts);
        let error = run(realm.execute_module(ModuleKey(0), &sources, &loader)).unwrap_err();
        let ModuleError::Link(failure) = &error else {
            panic!("{error:?}")
        };
        assert_eq!(failure.kind(), ErrorKind::Syntax);
        assert_eq!(failure.context(&sources).unwrap().to_string(), expected);
        let reason = match failure.reason() {
            LinkReason::MissingExport(_) => "missing export",
            LinkReason::AmbiguousExport(_) => "ambiguous export",
            LinkReason::Rejected(ErrorKind::Syntax) => "loader rejected module",
            other => panic!("{other:?}"),
        };
        assert!(expected.starts_with(reason));
        assert_eq!(
            error.to_string(),
            format!("module linking failed with SyntaxError: {reason}")
        );
        assert_eq!(
            std::error::Error::source(&error).unwrap().downcast_ref(),
            Some(failure)
        );
        assert_eq!(
            script(&realm, include_str!("cases/invalid_exports_16.js")),
            Value::Number(0.0)
        );
    }
    let ok = registry(&[
        include_str!("cases/invalid_exports_17.js"),
        include_str!("cases/invalid_exports_10.js"),
        include_str!("cases/invalid_exports_11.js"),
        include_str!("cases/invalid_exports_12.js"),
    ]);
    run(realm.execute_module(ModuleKey(0), &ok, &loader)).unwrap();
    assert_eq!(
        script(&realm, include_str!("cases/invalid_exports_16.js")),
        Value::Number(1.0)
    );
}

/// Cyclic reads of a lexical binding before initialization throw at
/// evaluation time. Later bodies do not execute after a guest exception.
#[test]
fn temporal_dead_zone() {
    let realm = Realm::new(&Local, &Policy::default());
    script(&realm, include_str!("cases/invalid_exports.js"));
    let sources = registry(&[
        include_str!("cases/temporal_dead_zone.js"),
        include_str!("cases/temporal_dead_zone_2.js"),
    ]);
    let result = run(realm.execute_module(ModuleKey(0), &sources, &Loader::default()));
    let error = result.as_ref().unwrap_err();
    assert_eq!(error.to_string(), "uncaught JavaScript exception");
    assert!(std::error::Error::source(error).unwrap().source().is_none());
    let Err(ModuleError::Execution(ExecutionError::Exception(value))) = result else {
        panic!("{result:?}");
    };
    assert_eq!(realm.error_kind(value).unwrap(), Some(ErrorKind::Reference));
    assert_eq!(
        script(&realm, include_str!("cases/invalid_exports_16.js")),
        Value::Number(1.0)
    );
}

/// Equivalent UTF-16 requests invoke the loader only once. Different
/// attribute values remain distinct and use sorted key order.
#[test]
fn attributes() {
    let realm = Realm::new(&Local, &Policy::default());
    let sources = registry(&[
        include_str!("cases/attributes.js"),
        include_str!("cases/empty.js"),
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
        script(
            &realm,
            include_str!("cases/static_attribute_keys_precede_resolution.js"),
        );
        for key in ["", "A", "az", r"a\0", r"\ud83d", "🐉"] {
            let root = format!(
                include_str!("cases/static_attribute_keys_precede_resolution.js.in"),
                key = key
            );
            let sources = registry(&[
                &root,
                include_str!("cases/static_attribute_keys_precede_resolution_2.js"),
            ]);
            assert!(matches!(
                run(realm.execute_module(ModuleKey(0), &sources, &loader)),
                Err(ModuleError::Link(failure)) if matches!(failure.reason(), LinkReason::UnsupportedAttribute(_))
            ));
        }
        assert!(loader.requests.lock().unwrap().is_empty());
        let denied = registry(&[include_str!(
            "cases/static_attribute_keys_precede_resolution_3.js"
        )]);
        assert!(matches!(
            run(realm.execute_module(ModuleKey(0), &denied, &loader)),
            Err(ModuleError::Execution(ExecutionError::Fault(
                Fault::MissingCapability(Capability::ModuleLoader)
            )))
        ));
        assert_eq!(
            script(
                &realm,
                include_str!("cases/static_attribute_keys_precede_resolution_4.js")
            ),
            Value::Number(0.0)
        );
        let valid = registry(&[
            include_str!("cases/static_attribute_keys_precede_resolution_5.js"),
            include_str!("cases/static_attribute_keys_precede_resolution_6.js"),
        ]);
        run(realm.execute_module(ModuleKey(0), &valid, &loader)).unwrap();
        assert_eq!(
            script(
                &realm,
                include_str!("cases/static_attribute_keys_precede_resolution_4.js")
            ),
            Value::Number(42.0)
        );
        let requests = loader.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].attributes, [("🐈".to_owned(), "ok".to_owned())]);
    }
}

/// Fuel spent comparing keys remains charged after a link error. A
/// shorter allowance must stop outside guest exception handling.
#[test]
fn static_attribute_check_obeys_fuel() {
    let sources = registry(&[
        include_str!("cases/static_attribute_check_obeys_fuel.js"),
        include_str!("cases/empty.js"),
    ]);
    let loader = Loader::default();
    let realm = Realm::new(&Local, &Policy::default());
    assert!(matches!(
        run(realm.execute_module(ModuleKey(0), &sources, &loader)),
        Err(ModuleError::Link(failure)) if matches!(failure.reason(), LinkReason::UnsupportedAttribute(_))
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
                    Err(ModuleError::Link(failure)) if matches!(failure.reason(), LinkReason::UnsupportedAttribute(_))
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
    let unknown = registry(&[include_str!("cases/explicit_authority.js")]);
    assert!(matches!(
        run(realm.execute_module(ModuleKey(0), &unknown, &loader)),
        Err(ModuleError::Execution(ExecutionError::Fault(
            Fault::MissingCapability(Capability::ModuleLoader)
        )))
    ));
    let mut wrong = registry(&[include_str!("cases/invalid_exports_17.js")]);
    wrong.push(
        run(compile(
            &Local,
            include_str!("cases/explicit_authority_2.js"),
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
    assert_eq!(
        script(&realm, include_str!("cases/explicit_authority_3.js")),
        Value::Number(2.0)
    );
}

/// Fresh graphs cannot redirect old aliases. Two restored encodings
/// preserve an imported cell shared by a closure and a queued callback.
#[test]
fn snapshot_aliases() {
    let sources = registry(&[
        include_str!("cases/snapshot_aliases.js"),
        include_str!("cases/snapshot_aliases_2.js"),
    ]);
    let loader = Loader::default();
    let policy = Policy::default();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        script(&realm, include_str!("cases/snapshot_aliases_3.js"));
        run(realm.execute_module(ModuleKey(0), &sources, &loader)).unwrap();
        script(&realm, include_str!("cases/snapshot_aliases_4.js"));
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
            assert_eq!(
                script(realm, include_str!("cases/snapshot_aliases_5.js")),
                Value::Number(40.0)
            );
            assert!(run(realm.run_next_job()).unwrap());
            assert_eq!(
                script(realm, include_str!("cases/snapshot_aliases_5.js")),
                Value::Number(41.0)
            );
            assert_eq!(
                script(realm, include_str!("cases/snapshot_aliases_6.js")),
                Value::Number(42.0)
            );
            assert_eq!(
                script(realm, include_str!("cases/asynchronous_root_4.js")),
                Value::Number(40.0)
            );
            assert_eq!(
                script(realm, include_str!("cases/snapshot_aliases_7.js")),
                Value::Number(41.0)
            );
            assert_eq!(
                script(realm, include_str!("cases/snapshot_aliases_5.js")),
                Value::Number(42.0)
            );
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
                include_str!("cases/deep_graph.js"),
                include_str!("cases/deep_graph_2.js"),
                include_str!("cases/deep_graph_3.js"),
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
        include_str!("cases/namespace_cycles.js"),
        include_str!("cases/namespace_cycles_2.js"),
        include_str!("cases/namespace_cycles_3.js"),
    ]);
    let realm = Realm::new(&Local, &Policy::default());
    let loader = Loader::default();
    script(&realm, include_str!("cases/namespace_cycles_4.js"));
    run(realm.execute_module(ModuleKey(0), &modules, &loader)).unwrap();
    script(&realm, include_str!("cases/namespace_cycles_5.js"));
    run(realm.execute_module(ModuleKey(0), &modules, &loader)).unwrap();
    assert_eq!(
        script(&realm, include_str!("cases/namespace_cycles_6.js")),
        Value::Boolean(true)
    );
}

/// Star exports hide default and ambiguous names. Two paths to the
/// same namespace resolve to a single key and the same object.
#[test]
fn namespace_stars() {
    let modules = registry(&[
        include_str!("cases/namespace_stars.js"),
        include_str!("cases/invalid_exports_10.js"),
        include_str!("cases/namespace_stars_2.js"),
        include_str!("cases/namespace_stars_3.js"),
        include_str!("cases/empty.js"),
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
        include_str!("cases/live_namespaces.js"),
        include_str!("cases/live_namespaces_2.js"),
        include_str!("cases/live_namespaces_3.js"),
    ]);
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        script(&realm, include_str!("cases/live_namespaces_4.js"));
        run(realm.execute_module(ModuleKey(0), &modules, &Loader::default())).unwrap();
        assert_eq!(
            script(&realm, include_str!("cases/live_namespaces_5.js")),
            Value::Number(84.0)
        );
        assert_eq!(
            script(&realm, include_str!("cases/live_namespaces_6.js")),
            Value::Number(42.0)
        );
    }
}

fn check_self_import(body: &str) {
    let prelude = include_str!("cases/check_self_import.js");
    let source = format!(
        include_str!("cases/check_self_import.js.in"),
        prelude = prelude,
        body = body
    );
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
    let modules = registry(&[include_str!("cases/namespace_after_abrupt_evaluation.js")]);
    let inspect = include_str!("cases/namespace_after_abrupt_evaluation_2.js");
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        script(&realm, include_str!("cases/namespace_cycles_4.js"));
        assert!(matches!(
            run(realm.execute_module(ModuleKey(0), &modules, &Loader::default())),
            Err(ModuleError::Execution(ExecutionError::Exception(thrown))) if thrown.raw() == Value::Number(42.0)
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
    check_self_import(include_str!("cases/namespace_integrity.js"));
}

/// An uninitialized return export overrides a normal iterator close.
/// A predicate throw still takes precedence, and later closes see the live binding.
#[test]
fn iterator_close_reads_live_export() {
    check_self_import(include_str!("cases/iterator_close_reads_live_export.js"));
}

/// Enumeration reads export descriptors through proxies and prototypes.
/// Each visit sees the current binding and skips inherited shadows.
#[test]
fn namespace_iteration() {
    check_self_import(include_str!("cases/namespace_iteration.js"));
}

/// Assignment and rest/spread read live exports in key order. An
/// uninitialized export throws without undoing earlier assignments.
#[test]
fn copy_namespace() {
    check_self_import(include_str!("cases/copy_namespace.js"));
}

/// A namespace read can fail before collection or between inputs.
/// Close only acquired iterators and preserve the original `ReferenceError`.
#[test]
fn zip_reads_live_exports_in_acquisition_order() {
    check_self_import(include_str!(
        "cases/zip_reads_live_exports_in_acquisition_order.js"
    ));
}

/// Field conversion happens before a namespace definition. A proxy trap
/// must check its target even if the guest requests only symbol names.
#[test]
fn namespace_descriptors() {
    check_self_import(include_str!("cases/namespace_descriptors.js"));
}

/// A bound arrow can inherit "prototype" from a namespace. The lookup
/// must observe both the temporal dead zone and subsequent live updates.
#[test]
fn namespace_instanceof() {
    check_self_import(include_str!("cases/namespace_instanceof.js"));
}

/// A namespace in the global prototype chain rejects sloppy block
/// function writes, even for names it does not export.
#[test]
fn namespace_rejects_block_function_writes() {
    let modules = registry(&[include_str!(
        "cases/namespace_rejects_block_function_writes.js"
    )]);
    let realm = Realm::new(&Local, &Policy::default());
    run(realm.execute_module(ModuleKey(0), &modules, &Loader::default())).unwrap();
    assert_eq!(
        script(
            &realm,
            include_str!("cases/namespace_rejects_block_function_writes_2.js"),
        ),
        Value::Boolean(true)
    );
}

/// Membership and key-only iteration do not read uninitialized exports.
/// Function and var bindings are available before their statements execute.
#[test]
fn namespace_tdz() {
    let modules = registry(&[include_str!("cases/namespace_tdz.js")]);
    let realm = Realm::new(&Local, &Policy::default());
    run(realm.execute_module(ModuleKey(0), &modules, &Loader::default())).unwrap();
}

/// Arbitrary exported names sort by UTF-16 including integer, empty,
/// prototype-like and supplementary keys from direct and star exports.
#[test]
fn namespace_order() {
    let modules = registry(&[
        include_str!("cases/namespace_order.js"),
        include_str!("cases/namespace_order_2.js"),
        include_str!("cases/namespace_order_3.js"),
        include_str!("cases/namespace_order_4.js"),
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
        let source = include_str!("cases/static_resolver_does_not_authorize_import_calls.js");
        let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let request =
            jillclimb::DynamicRequest::new(code.borrowed().unwrap().into_program(), &[0xd800]);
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
        include_str!("cases/namespace_jobs_and_reciprocal_owners.js"),
        include_str!("cases/namespace_jobs_and_reciprocal_owners_2.js"),
        include_str!("cases/namespace_jobs_and_reciprocal_owners_3.js"),
    ]);
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let realm = Realm::new(&Local, &policy);
            script(
                &realm,
                include_str!("cases/namespace_jobs_and_reciprocal_owners_4.js"),
            );
            run(realm.execute_module(ModuleKey(0), &sources, &Loader::default())).unwrap();
            script(
                &realm,
                include_str!("cases/namespace_jobs_and_reciprocal_owners_5.js"),
            );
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
                        include_str!("cases/namespace_jobs_and_reciprocal_owners_6.js")
                    ),
                    Value::Boolean(true)
                );
                assert!(run(r.run_next_job()).unwrap());
                assert_eq!(
                    script(
                        r,
                        include_str!("cases/namespace_jobs_and_reciprocal_owners_7.js")
                    ),
                    Value::Boolean(true)
                );
                assert!(run(r.run_next_job()).unwrap());
                assert!(!run(r.run_next_job()).unwrap());
                assert_eq!(
                    script(
                        r,
                        include_str!("cases/namespace_jobs_and_reciprocal_owners_8.js")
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
        include_str!("cases/retry_after_an_earlier_cycle_closed.js"),
        include_str!("cases/retry_after_an_earlier_cycle_closed_2.js"),
        include_str!("cases/retry_after_an_earlier_cycle_closed_3.js"),
        include_str!("cases/retry_after_an_earlier_cycle_closed_4.js"),
        include_str!("cases/retry_after_an_earlier_cycle_closed_5.js"),
    ]);
    let edges = [(0, "1"), (1, "3"), (3, "0"), (0, "2"), (2, "4"), (4, "1")];
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Modules, Limit::Finite(sources.len()));
        let realm = Realm::new(&Local, &policy);
        script(
            &realm,
            include_str!("cases/retry_after_an_earlier_cycle_closed_6.js"),
        );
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
            script(
                &realm,
                include_str!("cases/retry_after_an_earlier_cycle_closed_7.js")
            ),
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
        include_str!("cases/asynchronous_parents_survive_each_job.js"),
        include_str!("cases/asynchronous_parents_survive_each_job_2.js"),
        include_str!("cases/asynchronous_parents_survive_each_job_3.js"),
        include_str!("cases/asynchronous_parents_survive_each_job_4.js"),
    ]);
    for codec in [Encoding::Fixed, Encoding::Varint] {
        for fail in [true, false] {
            let policy = Policy::default();
            let live = Realm::new(&Local, &policy);
            let token = script_value(
                &live,
                &format!(
                    include_str!("cases/asynchronous_parents_survive_each_job.js.in"),
                    fail = fail
                ),
            );
            let token = live.retain_object(token.object().unwrap()).unwrap();
            let ValueHandle::Object(id) =
                run(live.execute_module_value(ModuleKey(0), &programs, &Loader::default()))
                    .unwrap()
            else {
                panic!("missing graph promise")
            };
            assert_eq!(live.promise_result(id).unwrap(), None);
            let graph = live.retain_object(id).unwrap();
            assert_eq!(
                script(
                    &live,
                    include_str!("cases/asynchronous_parents_survive_each_job_5.js")
                ),
                Value::Boolean(true)
            );
            let mut out = Output::new(codec);

            let saved = live.snapshot(&mut out).unwrap();
            let mut graph_receipt = saved.object(graph.key()).unwrap();
            let mut token_receipt = saved.object(token.key()).unwrap();
            let mut copy = run(Realm::restore(&Local, &policy, &saved, &mut out.input())).unwrap();

            for _ in 0..8 {
                let advanced = run(live.run_next_job()).unwrap();
                assert_eq!(run(copy.run_next_job()).unwrap(), advanced);
                let mut before = Output::new(codec);
                let direct = live.snapshot(&mut before).unwrap();
                let mut out = Output::new(codec);
                let saved = {
                    let graph = copy.restored_object(graph_receipt).unwrap();
                    let token = copy.restored_object(token_receipt).unwrap();
                    let saved = copy.snapshot(&mut out).unwrap();
                    graph_receipt = saved.object(graph.key()).unwrap();
                    token_receipt = saved.object(token.key()).unwrap();
                    saved
                };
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
            let copied_graph = copy.restored_object(graph_receipt).unwrap();
            let copied_token = copy.restored_object(token_receipt).unwrap();
            for (r, id, token) in [
                (
                    &live,
                    live.object_handle(&graph).unwrap(),
                    live.value_handle(token.as_value()).unwrap(),
                ),
                (
                    &copy,
                    copy.object_handle(&copied_graph).unwrap(),
                    copy.value_handle(copied_token.as_value()).unwrap(),
                ),
            ] {
                if fail {
                    assert!(
                        matches!(r.promise_result(id),Err(ExecutionError::Exception(v)) if v == token)
                    );
                    assert_eq!(
                        script(
                            r,
                            include_str!("cases/asynchronous_parents_survive_each_job_5.js")
                        ),
                        Value::Boolean(true)
                    );
                } else {
                    assert_eq!(r.promise_result(id).unwrap(), Some(ValueHandle::Undefined));
                    assert_eq!(
                        script(
                            r,
                            include_str!("cases/asynchronous_parents_survive_each_job_6.js")
                        ),
                        Value::Boolean(true)
                    );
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
        include_str!("cases/failed_cycles_keep_only_started_or_ready_bodies.js"),
        include_str!("cases/failed_cycles_keep_only_started_or_ready_bodies_2.js"),
        include_str!("cases/failed_cycles_keep_only_started_or_ready_bodies_3.js"),
        include_str!("cases/failed_cycles_keep_only_started_or_ready_bodies_4.js"),
    ];
    let nested = [
        include_str!("cases/failed_cycles_keep_only_started_or_ready_bodies_5.js"),
        include_str!("cases/failed_cycles_keep_only_started_or_ready_bodies_6.js"),
        include_str!("cases/failed_cycles_keep_only_started_or_ready_bodies_7.js"),
        include_str!("cases/failed_cycles_keep_only_started_or_ready_bodies_8.js"),
        include_str!("cases/failed_cycles_keep_only_started_or_ready_bodies_9.js"),
    ];
    let together = [
        include_str!("cases/failed_cycles_keep_only_started_or_ready_bodies.js"),
        include_str!("cases/failed_cycles_keep_only_started_or_ready_bodies_10.js"),
        include_str!("cases/failed_cycles_keep_only_started_or_ready_bodies_3.js"),
        include_str!("cases/failed_cycles_keep_only_started_or_ready_bodies_8.js"),
    ];
    for (modules, expected, synchronous) in [
        (later.as_slice(), "BDd", false),
        (nested.as_slice(), "DEd", true),
        (together.as_slice(), "DdBC", false),
    ] {
        let policy = Policy::default();
        let programs = registry(modules);
        let mut realm = Realm::new(&Local, &policy);
        let token = script_value(
            &realm,
            include_str!("cases/failed_cycles_keep_only_started_or_ready_bodies_11.js"),
        );
        let mut token = realm.retain_object(token.object().unwrap()).unwrap();
        let mut evaluation =
            match run(realm.execute_module_value(ModuleKey(0), &programs, &Loader::default())) {
                Err(ModuleError::Execution(ExecutionError::Exception(v)))
                    if synchronous && v == realm.value_handle(token.as_value()).unwrap() =>
                {
                    None
                }
                Ok(ValueHandle::Object(id)) if !synchronous => {
                    Some(realm.retain_object(id).unwrap())
                }
                other => panic!("unexpected evaluation {other:?}"),
            };

        loop {
            let mut out = Output::new(Encoding::Varint);
            let saved = realm.snapshot(&mut out).unwrap();
            let reason = saved.object(token.key()).unwrap();
            let promise = evaluation.map(|p| saved.object(p.key()).unwrap());
            drop(token);
            realm = run(Realm::restore(&Local, &policy, &saved, &mut out.input())).unwrap();
            token = realm.restored_object(reason).unwrap();
            evaluation = promise.map(|p| realm.restored_object(p).unwrap());
            if !run(realm.run_next_job()).unwrap() {
                break;
            }
        }
        if let Some(promise) = evaluation {
            let id = realm.object_handle(&promise).unwrap();
            let token = realm.value_handle(token.as_value()).unwrap();
            assert!(
                matches!(realm.promise_result(id), Err(ExecutionError::Exception(v)) if v == token)
            );
        }
        assert_eq!(
            script(
                &realm,
                &format!(
                    include_str!("cases/failed_cycles_keep_only_started_or_ready_bodies.js.in"),
                    expected = expected
                )
            ),
            Value::Boolean(true)
        );
    }
}

/// A failed walk can link a cycle without starting it. Entering at the
/// other member reverses its evaluation order and changes its root.
#[test]
fn reenter_unvisited_cycle() {
    let modules = registry(&[
        include_str!("cases/reenter_unvisited_cycle.js"),
        include_str!("cases/reenter_unvisited_cycle_2.js"),
        include_str!("cases/reenter_unvisited_cycle_3.js"),
        include_str!("cases/reenter_unvisited_cycle_4.js"),
    ]);
    let loader = Loader {
        shared: true,
        ..Loader::default()
    };
    let policy = Policy::default();
    for codec in [Encoding::Fixed, Encoding::Varint] {
        let live = Realm::new(&Local, &policy);
        let marker = script_value(&live, include_str!("cases/reenter_unvisited_cycle_5.js"));
        let marker = live.retain_object(marker.object().unwrap()).unwrap();
        for _ in 0..2 {
            assert!(matches!(
                run(live.execute_module(ModuleKey(0), &modules, &loader)),
                Err(ModuleError::Execution(ExecutionError::Exception(e))) if e == live.value_handle(marker.as_value()).unwrap()
            ));
            assert_eq!(
                script(&live, include_str!("cases/reenter_unvisited_cycle_6.js")),
                Value::Boolean(true)
            );
        }
        let mut out = Output::new(codec);
        let saved = live.snapshot(&mut out).unwrap();
        let copy = run(Realm::restore(&Local, &policy, &saved, &mut out.input())).unwrap();
        for realm in [&live, &copy] {
            let top = run(realm.execute_module_value(ModuleKey(3), &modules, &loader)).unwrap();
            let ValueHandle::Object(p) = top else {
                panic!("expected graph promise")
            };
            let root = realm.retain_object(p).unwrap();
            assert_eq!(
                script(realm, include_str!("cases/reenter_unvisited_cycle_7.js")),
                Value::Boolean(true)
            );
            // Both entry points return the same pending top-level capability.
            assert_eq!(
                run(realm.execute_module_value(ModuleKey(2), &modules, &loader)).unwrap(),
                realm.value_handle(root.as_value()).unwrap()
            );
            let mut out = Output::new(codec);

            let saved = realm.snapshot(&mut out).unwrap();
            let pending = run(Realm::restore(&Local, &policy, &saved, &mut out.input())).unwrap();
            let restored = pending
                .restored_object(saved.object(root.key()).unwrap())
                .unwrap();
            for (r, p) in [(realm, &root), (&pending, &restored)] {
                // Resuming the child queues its completion reaction.
                assert!(run(r.run_next_job()).unwrap());
                assert_eq!(
                    script(r, include_str!("cases/reenter_unvisited_cycle_8.js")),
                    Value::Boolean(true)
                );
                assert_eq!(r.promise_result(r.object_handle(p).unwrap()).unwrap(), None);
                assert!(run(r.run_next_job()).unwrap());
                assert!(!run(r.run_next_job()).unwrap());
                assert_eq!(
                    r.promise_result(r.object_handle(p).unwrap()).unwrap(),
                    Some(ValueHandle::Undefined)
                );
                assert_eq!(
                    script(r, include_str!("cases/reenter_unvisited_cycle_9.js")),
                    Value::Boolean(true)
                );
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
        include_str!("cases/external_import_waits_for_cycle.js"),
        include_str!("cases/external_import_waits_for_cycle_2.js"),
        include_str!("cases/external_import_waits_for_cycle_3.js"),
        include_str!("cases/external_import_waits_for_cycle_4.js"),
    ]);
    let policy = Policy::default();
    let live = Realm::new(&Local, &policy);
    let Some(attach) = script_value(
        &live,
        include_str!("cases/external_import_waits_for_cycle_5.js"),
    )
    .object() else {
        panic!("missing reaction installer")
    };
    let p = run(live.execute_module_value(ModuleKey(0), &modules, &Loader::default())).unwrap();
    run(live.call(attach, ValueHandle::Undefined, &[p])).unwrap();
    let mut out = Output::new(Encoding::Varint);
    let saved = live.snapshot(&mut out).unwrap();
    let copy = run(Realm::restore(&Local, &policy, &saved, &mut out.input())).unwrap();
    for realm in [&live, &copy] {
        assert_eq!(
            script(
                realm,
                include_str!("cases/external_import_waits_for_cycle_6.js")
            ),
            Value::Boolean(true)
        );
        while run(realm.run_next_job()).unwrap() {}
        assert_eq!(
            script(
                realm,
                include_str!("cases/external_import_waits_for_cycle_7.js")
            ),
            Value::Boolean(true)
        );
    }
}

/// A failed cycle never starts a blocked body. A later rejection
/// still travels along its own dependency edges. Evaluate returns the
/// root promise, but an external static request sees the member's error.
#[test]
fn competing_cycle_rejections() {
    let modules = registry(&[
        include_str!("cases/competing_cycle_rejections.js"),
        include_str!("cases/competing_cycle_rejections_2.js"),
        include_str!("cases/competing_cycle_rejections_3.js"),
        include_str!("cases/competing_cycle_rejections_4.js"),
        include_str!("cases/competing_cycle_rejections_5.js"),
    ]);
    let loader = Loader {
        shared: true,
        ..Loader::default()
    };
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let first = script_value(
        &realm,
        include_str!("cases/competing_cycle_rejections_6.js"),
    );
    let first = realm.retain_object(first.object().unwrap()).unwrap();
    let second = script_value(
        &realm,
        include_str!("cases/competing_cycle_rejections_7.js"),
    );
    let second = realm.retain_object(second.object().unwrap()).unwrap();
    let top = run(realm.execute_module_value(ModuleKey(0), &modules, &loader)).unwrap();
    let ValueHandle::Object(p) = top else {
        panic!("expected cycle promise")
    };

    let root = realm.retain_object(p).unwrap();
    for _ in 0..8 {
        let mut out = Output::new(Encoding::Varint);
        let saved = realm.snapshot(&mut out).unwrap();
        let copy = run(Realm::restore(&Local, &policy, &saved, &mut out.input())).unwrap();
        while run(copy.run_next_job()).unwrap() {}
        let p = copy
            .restored_object(saved.object(root.key()).unwrap())
            .unwrap();
        let first = copy
            .restored_object(saved.object(first.key()).unwrap())
            .unwrap();
        let second = copy
            .restored_object(saved.object(second.key()).unwrap())
            .unwrap();
        assert_eq!(
            run(copy.execute_module_value(ModuleKey(2), &modules, &loader)).unwrap(),
            copy.value_handle(p.as_value()).unwrap()
        );
        assert!(
            matches!(copy.promise_result(copy.object_handle(&p).unwrap()), Err(ExecutionError::Exception(e)) if e == copy.value_handle(first.as_value()).unwrap())
        );
        assert!(matches!(
            run(copy.execute_module(ModuleKey(4), &modules, &loader)),
            Err(ModuleError::Execution(ExecutionError::Exception(e))) if e == copy.value_handle(second.as_value()).unwrap()
        ));
        assert_eq!(
            script(
                &copy,
                include_str!("cases/asynchronous_parents_survive_each_job_5.js")
            ),
            Value::Boolean(true)
        );
        if !run(realm.run_next_job()).unwrap() {
            return;
        }
    }
    panic!("cycle did not settle");
}

/// A synchronous throw fixes the error of every open cycle member. Node 24
/// confirms that removing the back edge lets the resumed module keep its own error.
#[test]
fn abrupt_evaluation_fixes_the_error_of_each_open_member() {
    let loader = Loader {
        shared: true,
        ..Loader::default()
    };
    let policy = Policy::default();
    for back_edge in ["", include_str!("cases/rejection_back_edge.js")] {
        let modules = registry(&[
            include_str!("cases/rejection_root.js"),
            &format!(
                include_str!("cases/rejection_cycle_after_await.js.in"),
                back_edge = back_edge
            ),
            include_str!("cases/rejection_cycle_early.js"),
            include_str!("cases/rejection_member.js"),
        ]);
        let live = Realm::new(&Local, &policy);
        let early = script_value(&live, include_str!("cases/rejection_init_early.js"));
        let early = live.retain_object(early.object().unwrap()).unwrap();
        let late = script_value(&live, include_str!("cases/rejection_init_late.js"));
        let late = live.retain_object(late.object().unwrap()).unwrap();
        assert!(matches!(
            run(live.execute_module(ModuleKey(0), &modules, &loader)),
            Err(ModuleError::Execution(ExecutionError::Exception(e))) if e == live.value_handle(early.as_value()).unwrap()
        ));
        assert_eq!(
            script(&live, include_str!("cases/rejection_resumed.js")),
            Value::Boolean(false)
        );

        let expected = if back_edge.is_empty() { late } else { early };
        // A restored reason has to identify the saved object on its receiving heap.
        let copies = [Encoding::Fixed, Encoding::Varint].map(|codec| {
            let mut out = Output::new(codec);
            let saved = live.snapshot(&mut out).unwrap();
            let copy = run(Realm::restore(&Local, &policy, &saved, &mut out.input())).unwrap();
            (copy, saved)
        });
        let [fixed, varint] = copies.each_ref().map(|(copy, saved)| {
            let expected = copy
                .restored_object(saved.object(expected.key()).unwrap())
                .unwrap();
            (copy, expected)
        });
        for (realm, expected) in [
            (&live, &expected),
            (fixed.0, &fixed.1),
            (varint.0, &varint.1),
        ] {
            while run(realm.run_next_job()).unwrap() {}
            assert_eq!(
                script(realm, include_str!("cases/rejection_resumed.js")),
                Value::Boolean(true)
            );
            let reason = match run(realm.execute_module(ModuleKey(3), &modules, &loader)) {
                Err(ModuleError::Execution(ExecutionError::Exception(reason))) => reason,
                other => panic!("importing the resumed member gave {other:?}"),
            };
            assert_eq!(
                reason,
                realm.value_handle(expected.as_value()).unwrap(),
                "back edge={back_edge:?}"
            );
        }
    }
}

/// Both siblings become ready in the same job. Node 24 confirms that the
/// first to throw supplies the error even to a parent that lists it last.
#[test]
fn waiting_parent_keeps_the_first_sibling_rejection() {
    let policy = Policy::default();
    let loader = Loader {
        shared: true,
        ..Loader::default()
    };
    for (root, direct_first) in [
        (include_str!("cases/rejection_indirect.js"), false),
        (include_str!("cases/rejection_direct.js"), true),
    ] {
        // Module 3 always requests the private callable before the public denial. Only the root's import order
        // changes which sibling runs first when their shared await completes.
        let modules = registry(&[
            root,
            include_str!("cases/rejection_sibling_early.js"),
            include_str!("cases/rejection_sibling_late.js"),
            include_str!("cases/rejection_reversed.js"),
            include_str!("cases/rejection_suspend.js"),
            include_str!("cases/rejection_observer.js"),
        ]);
        let live = Realm::new(&Local, &policy);
        let early = script_value(&live, include_str!("cases/rejection_init_early.js"));
        let early = live.retain_object(early.object().unwrap()).unwrap();
        let late = script_value(&live, include_str!("cases/rejection_init_late.js"));
        let late = live.retain_object(late.object().unwrap()).unwrap();
        let expected = if direct_first { early } else { late };
        let ValueHandle::Object(top) =
            run(live.execute_module_value(ModuleKey(0), &modules, &loader)).unwrap()
        else {
            panic!("expected a pending evaluation")
        };
        assert_eq!(live.promise_result(top).unwrap(), None);

        let top = live.retain_object(top).unwrap();
        // A restored reason has to identify the saved object on its receiving heap.
        let copies = [Encoding::Fixed, Encoding::Varint].map(|codec| {
            let mut out = Output::new(codec);
            let saved = live.snapshot(&mut out).unwrap();
            let copy = run(Realm::restore(&Local, &policy, &saved, &mut out.input())).unwrap();
            (copy, saved)
        });
        let [fixed, varint] = copies.each_ref().map(|(copy, saved)| {
            let expected = copy
                .restored_object(saved.object(expected.key()).unwrap())
                .unwrap();
            let top = copy
                .restored_object(saved.object(top.key()).unwrap())
                .unwrap();
            (copy, expected, top)
        });
        for (realm, expected, top) in [
            (&live, &expected, &top),
            (fixed.0, &fixed.1, &fixed.2),
            (varint.0, &varint.1, &varint.2),
        ] {
            while run(realm.run_next_job()).unwrap() {}
            assert!(
                matches!(realm.promise_result(realm.object_handle(top).unwrap()), Err(ExecutionError::Exception(e)) if e == realm.value_handle(expected.as_value()).unwrap())
            );
            let reason = match run(realm.execute_module(ModuleKey(5), &modules, &loader)) {
                Err(ModuleError::Execution(ExecutionError::Exception(reason))) => reason,
                other => panic!("importing the waiting parent gave {other:?}"),
            };
            assert_eq!(
                reason,
                realm.value_handle(expected.as_value()).unwrap(),
                "wrong facade rejection for {root}"
            );
        }
    }
}

/// `AsyncModuleExecutionRejected` rejects waiting parents before the next
/// ready sibling can enqueue a job, even when only one module throws.
#[test]
fn parent_rejection_handler_runs_before_the_next_siblings_microtask() {
    let policy = Policy::default();
    for (root, expected) in [
        (include_str!("cases/rejection_reversed.js"), "read deny"),
        (include_str!("cases/rejection_root.js"), "deny read"),
    ] {
        let modules = registry(&[
            root,
            include_str!("cases/rejection_denial.js"),
            include_str!("cases/rejection_read.js"),
            include_str!("cases/rejection_suspend.js"),
        ]);
        let live = Realm::new(&Local, &policy);
        let ValueHandle::Object(listen) =
            script_value(&live, include_str!("cases/rejection_listen.js"))
        else {
            panic!("expected an evaluation observer")
        };
        let top =
            run(live.execute_module_value(ModuleKey(0), &modules, &Loader::default())).unwrap();
        run(live.call(listen, ValueHandle::Undefined, &[top])).unwrap();

        let [fixed, varint] = [Encoding::Fixed, Encoding::Varint].map(|codec| {
            let mut out = Output::new(codec);
            let saved = live.snapshot(&mut out).unwrap();
            run(Realm::restore(&Local, &policy, &saved, &mut out.input())).unwrap()
        });
        let events = [&live, &fixed, &varint].map(|realm| {
            while run(realm.run_next_job()).unwrap() {}
            let ValueHandle::String(id) =
                script_value(realm, include_str!("cases/rejection_events.js"))
            else {
                panic!("missing event log")
            };
            realm.with_string(id, String::from_utf16_lossy).unwrap()
        });
        assert_eq!(
            events, [expected; 3],
            "live, fixed and varint traces for {root}"
        );
    }
}

/// Both members were already ready when the first sibling rejected the
/// cycle. The second still runs and keeps its own static-import error.
#[test]
fn a_ready_cycle_member_runs_after_a_sibling_throws() {
    let loader = Loader {
        shared: true,
        ..Loader::default()
    };
    let modules = registry(&[
        include_str!("cases/rejection_root.js"),
        include_str!("cases/rejection_ready_first.js"),
        include_str!("cases/rejection_ready_second.js"),
        include_str!("cases/rejection_suspend.js"),
        include_str!("cases/rejection_sibling.js"),
    ]);
    let realm = Realm::new(&Local, &Policy::default());
    let ValueHandle::Object(top) =
        run(realm.execute_module_value(ModuleKey(0), &modules, &loader)).unwrap()
    else {
        panic!()
    };
    while run(realm.run_next_job()).unwrap() {}
    assert!(matches!(
        realm.promise_result(top),
        Err(ExecutionError::Exception(reason)) if reason.raw() == Value::Number(1.0)
    ));
    assert!(matches!(
        run(realm.execute_module(ModuleKey(4), &modules, &loader)),
        Err(ModuleError::Execution(ExecutionError::Exception(reason))) if reason.raw() == Value::Number(2.0)
    ));
}

/// A pending graph must retain its request rows, cycle roots and promise
/// states. A private dependency cannot become an orphan. Shared identities
/// and recorded completions must agree with the evaluation order.
#[test]
fn pending_graph_rejects_inconsistent_records() {
    for shared in [false, true] {
        for parent in [
            include_str!("cases/rejection_member.js"),
            include_str!("cases/pending_graph_rejects_inconsistent_records_2.js"),
        ] {
            check_pending_records(
                &Loader {
                    shared,
                    ..Loader::default()
                },
                parent,
            );
        }
    }
}

fn check_pending_records(loader: &Loader, parent: &str) {
    use jillclimb::{
        Atom::{self, U8, U32, U64},
        SnapshotError, SnapshotReader, SnapshotWriter,
    };
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let modules = registry(&[parent, include_str!("cases/check_pending_records.js")]);
    let ValueHandle::Object(root) =
        run(realm.execute_module_value(ModuleKey(0), &modules, loader)).unwrap()
    else {
        panic!("missing module evaluation")
    };
    let root = realm.retain_object(root).unwrap();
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
            (5, U8(2)),              // running parent with an unfinished dependency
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
        while run(copy.run_next_job()).unwrap() {}
        let root = copy
            .restored_object(saved.object(root.key()).unwrap())
            .unwrap();
        assert_eq!(
            copy.promise_result(copy.object_handle(&root).unwrap())
                .unwrap(),
            Some(ValueHandle::Undefined)
        );
    }
}

/// Identify the failing request rather than an alias, previous request or
/// truncated display prefix. The embedder can also recover the raw units.
#[test]
fn link_names() {
    let realm = Realm::new(&Local, &Policy::default());
    for suffix in ["A", "B"] {
        let prefix = "λ🐈".repeat(128);
        let name = format!(r"{prefix}\n{suffix}");
        let source = format!(include_str!("cases/link_names.js.in"), name = name);
        let programs = registry(&[&source, "", ""]);
        let Err(ModuleError::Link(failure)) =
            run(realm.execute_module(ModuleKey(0), &programs, &Loader::default()))
        else {
            panic!("expected missing export")
        };
        assert!(matches!(
            failure,
            LinkFailure::Dependency {
                referrer: ModuleKey(0),
                ..
            }
        ));
        assert!(matches!(failure.reason(), LinkReason::MissingExport(_)));
        let context = failure.context(&programs).unwrap();
        assert_eq!(
            decode(context.name().unwrap()),
            format!("{prefix}\n{suffix}")
        );
        assert_eq!(decode(context.specifier()), "2");
        assert_eq!(
            context.to_string(),
            format!(r#"missing export "{name}" from "2""#)
        );
    }
}
