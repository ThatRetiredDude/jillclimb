#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::future::poll_fn;
use std::ops::ControlFlow;
use std::pin::pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb::{
    BigIntId, Capability, CompileOptions, ErrorKind, ExecutionError, ExtensionHost, ExtensionId,
    Fault, Host, HostArguments, HostAttributes, HostBinding, HostCall, HostResult, HostResume,
    Limit, ObjectId, ObjectPreview, OwnValue, Policy, Pristine, Realm, Resource, StringId,
    SymbolId, Value, compile, export_cache, import_cache,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

const METHOD: HostBinding = HostBinding::Function {
    arity: 1,
    service: ExtensionId::new(1),
};

const SCRIPT: HostBinding = HostBinding::Function {
    arity: 1,
    service: ExtensionId::new(7),
};

#[derive(Default)]
struct Services {
    offset: i32,
    receiver: Mutex<Option<Value>>,
    requests: AtomicUsize,
    waiting: AtomicBool,
    allow_scripts: AtomicBool,
    cancelled: AtomicBool,
}

impl jillclimb::StringCompilationHost for Services {
    type Compilation = jillclimb_host::ScriptGrant;

    fn string_compilation(&self) -> &Self::Compilation {
        Self::Compilation::select(self.allow_scripts.load(Relaxed))
    }
}

impl Host for Services {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

jillclimb_host::implement_storage!(Services; scripts);

impl ExtensionHost for Services {
    async fn extension(
        &self,
        service: ExtensionId,
        mut call: HostCall<'_, Self>,
    ) -> Result<Option<HostResult>, Self::Error> {
        self.requests.fetch_add(1, Relaxed);
        *self.receiver.lock().unwrap() = Some(call.receiver());
        poll_fn(|_| {
            if self.waiting.load(Relaxed) {
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
        let value = call
            .arguments()
            .first()
            .copied()
            .unwrap_or(Value::Undefined);
        Ok(match (service.index(), value) {
            (1, Value::Number(n)) => Some(HostResult::Return(Value::Number(
                n + f64::from(self.offset),
            ))),
            (2, _) => Some(HostResult::Throw(value)),
            (3, Value::BigInt(id)) => {
                let n = call.bigint(id).unwrap();
                match n.limbs() {
                    [] => assert!(!n.negative()),
                    [1, 0, 1] => assert!(n.negative()),
                    other => panic!("unexpected magnitude {other:?}"),
                }
                Some(HostResult::Return(value))
            }
            (4, _) => Some(HostResult::Return(Value::BigInt(BigIntId::new(u32::MAX)))),
            (5, buffer) => Some(HostResult::DetachArrayBuffer {
                buffer,
                key: call.arguments().get(1).copied(),
            }),
            (6, buffer) => Some(HostResult::DetachArrayBuffer {
                buffer,
                key: Some(Value::BigInt(BigIntId::new(u32::MAX))),
            }),
            (7, Value::String(id)) => Some(HostResult::EvaluateScript(id)),
            (7, _) => Some(HostResult::Error(ErrorKind::Type)),
            (8, _) => Some(HostResult::EvaluateScript(StringId::new(1_000_000))),
            (9, Value::Object(object)) => {
                assert!(call.owns_index(object, 0).await.unwrap());
                assert!(!call.owns_index(object, 1).await.unwrap());
                assert_eq!(call.own_data(object, 0u32).await.unwrap(), Value::Undefined);
                assert_eq!(call.own_data(object, 1u32).await.unwrap(), Value::Undefined);
                let array = call.array().await.unwrap();
                let text = call.intern_str("a\0🪁").await.unwrap();
                // Identity tables bypass replaced constructors and methods.
                for weak in [false, true] {
                    let map = call.private_map(weak).await.unwrap();
                    assert_eq!(call.map_get(map, value).unwrap(), Value::Undefined);
                    call.map_set(map, value, Value::String(text)).await.unwrap();
                    assert_eq!(call.map_get(map, value).unwrap(), Value::String(text));
                }
                let buffer = call.array_buffer(&[0, 128, 255]).await.unwrap();
                let fields = [
                    ("__proto__", value),
                    ("text", Value::String(text)),
                    ("bytes", Value::Object(buffer)),
                ];
                let record = call.record(&fields).await.unwrap();
                let child = call.object(None).await.unwrap();
                call.set_prototype(child, object).await.unwrap();
                call.define_data(child, 0u32, value, HostAttributes::DATA)
                    .await
                    .unwrap();
                assert_eq!(call.own_data(child, "0").await.unwrap(), value);
                call.define_data(record, "child", Value::Object(child), HostAttributes::FIXED)
                    .await
                    .unwrap();
                call.push(array, Value::Object(record)).await.unwrap();
                Some(HostResult::Return(Value::Object(array)))
            }
            (10, Value::Object(array)) => {
                assert_eq!(
                    call.push(array, Value::Null).await,
                    Err(jillclimb::OutputError)
                );
                assert_eq!(call.array().await, Err(jillclimb::OutputError));
                return Err(Vec::<u8>::new().try_reserve(usize::MAX).unwrap_err());
            }
            (11, _) => {
                const BYTES: &[u8] = &[1; 65_536];
                call.array_buffer(BYTES)
                    .await
                    .ok()
                    .map(|id| HostResult::Return(Value::Object(id)))
            }
            (12, _) => {
                let invalid = Value::BigInt(BigIntId::new(u32::MAX));
                assert_eq!(
                    call.record(&[("bad", invalid)]).await,
                    Err(jillclimb::OutputError)
                );
                Some(HostResult::Return(value))
            }
            (13, _) if call.method_id().is_none() => {
                let context = call.record(&[]).await.unwrap();
                let callback = call.method("invoke", 2, context, 1, true).await.unwrap();
                Some(HostResult::Return(Value::Object(callback)))
            }
            (13, Value::Object(callee)) => {
                assert_eq!(call.method_id(), Some(1));
                let context = call.context().unwrap();
                let state = HostResume {
                    step: u32::from(call.new_target().is_some()),
                    state: Value::Object(context),
                };
                if let Some((saved, result)) = call.resumed() {
                    assert_eq!(state, saved);
                    Some(match result {
                        Ok(value) => HostResult::Return(value),
                        Err(value) => HostResult::Throw(value),
                    })
                } else {
                    let args = match call.arguments().get(1) {
                        Some(&Value::Object(id)) => HostArguments::ArrayLike(id),
                        Some(&arg) => HostArguments::One(arg),
                        None => HostArguments::None,
                    };
                    Some(HostResult::Call {
                        callee,
                        receiver: call.receiver(),
                        new_target: match call.arguments().get(2) {
                            Some(&Value::Object(id)) => Some(id),
                            _ => None,
                        },
                        args,
                        resume: state,
                    })
                }
            }
            (14, Value::Object(callee)) => Some(HostResult::Call {
                callee,
                receiver: Value::Undefined,
                new_target: None,
                args: HostArguments::None,
                resume: HostResume {
                    step: 0,
                    state: Value::BigInt(BigIntId::new(u32::MAX)),
                },
            }),
            (15 | 16, Value::Object(old)) => {
                let fresh = call.object(None).await.unwrap();
                let result = if service.index() == 15 {
                    call.set_prototype(old, fresh).await
                } else {
                    call.define_data(old, "key", Value::Null, HostAttributes::DATA)
                        .await
                };
                assert_eq!(result, Err(jillclimb::OutputError));
                assert_eq!(
                    call.set_prototype(fresh, old).await,
                    Err(jillclimb::OutputError)
                );
                None
            }
            // Persistent writes accept only writable data on ordinary
            // null-prototype records. The first rejection blocks new output.
            (17..=20, Value::Object(old)) => {
                let state = call.state(&[("entry", Value::Null)]).await.unwrap();
                let result = match service.index() {
                    17 => call.put(old, "entry", value).await,
                    18 => {
                        call.freeze(state).await.unwrap();
                        call.put(state, "entry", value).await
                    }
                    19 => {
                        let get = call.method("get", 0, state, 0, false).await.unwrap();
                        call.define_accessor(state, "entry", get, None)
                            .await
                            .unwrap();
                        call.put(state, "entry", value).await
                    }
                    _ => call.freeze(old).await,
                };
                assert_eq!(result, Err(jillclimb::OutputError));
                assert_eq!(
                    call.put(state, "later", value).await,
                    Err(jillclimb::OutputError)
                );
                Some(HostResult::Return(value))
            }
            // Reject ordinary objects as maps and primitives as weak keys.
            (21, Value::Object(array)) => {
                assert_eq!(call.map_get(array, value), Err(jillclimb::OutputError));
                None
            }
            (22, _) => {
                let map = call.private_map(true).await.unwrap();
                assert_eq!(
                    call.map_set(map, Value::Null, value).await,
                    Err(jillclimb::OutputError)
                );
                None
            }
            _ => None,
        })
    }
}

#[derive(Clone, Copy)]
enum Finish {
    Resume,
    Cancel,
    Drop,
}

/// Installation grants one realm a host function on an ordinary object.
/// Revocation and rebinding never replace the original guest identity.
#[test]
fn realm_local_bindings() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let object = run(realm.install(None, "service", HostBinding::Object)).unwrap();
    let global = run(realm.install(Some(&object), "global", HostBinding::Global)).unwrap();
    let binding = HostBinding::Function {
        arity: 0,
        service: ExtensionId::new(0),
    };
    let id = run(realm.install(None, "emit", binding)).unwrap();
    let options = CompileOptions::default();
    let program = run(compile(
        &Local,
        include_str!("cases/realm_local_bindings.js"),
        options,
        &policy,
    ))
    .unwrap();
    for grant in [None, Some(ExtensionId::new(1))] {
        realm.bind_function(&id, grant).unwrap();
        assert_eq!(
            run(realm.execute(&program)).unwrap(),
            Value::Object(id.get().unwrap())
        );
    }
    let alias = run(compile(
        &Local,
        include_str!("cases/realm_local_bindings_2.js"),
        options,
        &policy,
    ))
    .unwrap();
    assert_eq!(
        run(realm.execute(&alias)).unwrap(),
        Value::Object(global.get().unwrap())
    );
    let other = Realm::new(&Local, &policy);
    assert!(matches!(
        other.bind_function(&id, Some(ExtensionId::new(0))),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    assert!(matches!(
        run(other.execute(&program)),
        Err(ExecutionError::Exception(_))
    ));
}

/// Guest callbacks preserve independent, private native continuations and
/// propagate exceptions from both argument collection and the callee.
#[test]
fn guest_callback() {
    let host = Services::default();
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    let binding = HostBinding::Function {
        arity: 0,
        service: ExtensionId::new(13),
    };
    run(realm.install(None, "method", binding)).unwrap();
    let program = run(compile(
        &Local,
        include_str!("cases/guest_callback.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Results use the realm's intrinsics and own data properties even when
/// guest code replaces global constructors and adds inherited setters.
#[test]
fn host_output() {
    let host = Services::default();
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    let binding = HostBinding::Function {
        arity: 1,
        service: ExtensionId::new(9),
    };
    run(realm.install(None, "emit", binding)).unwrap();
    let program = run(compile(
        &Local,
        include_str!("cases/host_output.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    assert_eq!(host.requests.load(Relaxed), 1);
}

/// Invalid output retains the interpreter fault even if the host returns
/// its own error or claims success. The guest cannot catch that fault.
#[test]
fn invalid_output() {
    let policy = Policy::default();
    let program = run(compile(
        &Local,
        include_str!("cases/emit_array.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for service in [10, 12, 14, 15, 16, 17, 18, 19, 20, 21, 22] {
        let host = Services::default();
        let realm = Realm::new(&host, &policy);
        let binding = HostBinding::Function {
            arity: 1,
            service: ExtensionId::new(service),
        };
        run(realm.install(None, "emit", binding)).unwrap();
        assert!(matches!(
            run(realm.execute(&program)),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
        assert_eq!(host.requests.load(Relaxed), 1);
    }
}

/// Exhaustion while building a host result parks the original call and
/// cancellation ends the wait without issuing a second request.
#[test]
fn suspended_output() {
    let host = Services::default();
    let mut policy = Policy::permissive();
    let program = run(compile(
        &Local,
        include_str!("cases/emit_array.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    policy.set(Resource::Fuel, Limit::Finite(32_768));
    let realm = Realm::new(&host, &policy);
    let binding = HostBinding::Function {
        arity: 1,
        service: ExtensionId::new(11),
    };
    run(realm.install(None, "emit", binding)).unwrap();
    let mut request = pin!(realm.execute(&program));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(request.as_mut().poll(&mut cx).is_pending());
    assert_eq!(host.requests.load(Relaxed), 1);
    assert!(request.as_mut().poll(&mut cx).is_pending());
    host.cancelled.store(true, Relaxed);
    assert!(matches!(
        request.as_mut().poll(&mut cx),
        Poll::Ready(Err(ExecutionError::Fault(Fault::Cancelled)))
    ));
    assert_eq!(host.requests.load(Relaxed), 1);
}

/// Fresh and copied primary heaps admit host setup with zero guest CPU.
/// Setup still requires memory and cannot fund the first guest instruction.
#[test]
fn startup_without_execution_credit() {
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Finite(0));
    let code = run(compile(
        &Local,
        include_str!("cases/startup_without_execution_credit.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let pristine = run(Pristine::new(&Local, &policy)).unwrap();
    for realm in [
        Realm::new(&Local, &policy),
        Realm::from_template(&Local, &policy, &pristine),
    ] {
        let parent = run(realm.install(None, "api", HostBinding::Object)).unwrap();
        run(realm.install(Some(&parent), "method", METHOD)).unwrap();
        let saved = realm.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
        assert_eq!(saved.budget().used(Resource::Fuel), 0);
        assert!(saved.budget().used(Resource::MemoryBytes) > 0);
        assert!(jillclimb_host::poll(realm.execute(&code)).is_pending());
    }
    policy.set(Resource::MemoryBytes, Limit::Finite(0));
    assert!(jillclimb_host::poll(Pristine::new(&Local, &policy)).is_pending());
    let realm = Realm::from_template(&Local, &policy, &pristine);
    assert!(jillclimb_host::poll(realm.install(None, "method", METHOD)).is_pending());
}

/// Equal slots on the same host cannot redirect grants or revoke aliases
/// across live instances. Restoring requires a fresh, explicit import.
#[test]
fn colliding_slots_do_not_share_authority() {
    let policy = Policy::default();
    let host = Services::default();
    let a = Realm::new(&host, &policy);
    let b = Realm::new(&host, &policy);
    let [(parent, method), (other, target)] = [&a, &b].map(|realm| {
        let parent = run(realm.install(None, "api", HostBinding::Object)).unwrap();
        let method = run(realm.install(Some(&parent), "read", METHOD)).unwrap();
        (parent, method)
    });
    assert_eq!(parent.id(), other.id());
    assert_eq!(method.id(), target.id());
    assert_ne!(method, target);
    assert!(matches!(
        run(b.call_object(&method, Value::Undefined, &[])),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    assert!(matches!(
        b.inspect_object(&parent, &[]),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    assert!(matches!(
        run(b.install(Some(&parent), "leak", METHOD)),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    assert!(matches!(
        b.bind_function(&method, None),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    assert!(matches!(
        b.trusted_restored_object(method.id()),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    let code = run(compile(
        &Local,
        include_str!("cases/colliding_slots_do_not_share_authority.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(
        run(b.execute_object(&code)).unwrap().as_ref(),
        Some(&target)
    );

    let mut saved = Output::new(Encoding::Fixed);
    let checkpoint = b.snapshot(&mut saved).unwrap();
    let resumed = run(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut saved.input(),
    ))
    .unwrap();
    let grant = Some(ExtensionId::new(1));
    assert!(matches!(
        resumed.bind_function(&target, grant),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    let imported = resumed.trusted_restored_object(target.id()).unwrap();
    resumed.bind_function(&imported, grant).unwrap();
    assert_eq!(run(resumed.execute_object(&code)).unwrap(), Some(imported));
    let fresh = run(resumed.install(None, "later", METHOD)).unwrap();
    assert!(matches!(
        resumed.trusted_restored_object(fresh.id()),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    let primitive = run(compile(
        &Local,
        include_str!("cases/startup_without_execution_credit.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(run(resumed.execute_object(&primitive)).unwrap(), None);
}

/// A binding names a service. The default host still denies the request,
/// even through a bound proxy, and guest exception handlers cannot catch it.
#[test]
fn installed_service_needs_host_permission() {
    let source = include_str!("cases/installed_service_needs_host_permission.js");
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        run(realm.install(None, "read", METHOD)).unwrap();
        assert!(matches!(
            run(realm.execute(&code)),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::Extension
            )))
        ));
        let host = Services::default();
        let enabled = Realm::new(&host, &policy);
        run(enabled.install(None, "read", METHOD)).unwrap();
        assert_eq!(run(enabled.execute(&code)).unwrap(), Value::Number(42.0));
        drop(enabled);
        assert_eq!(host.requests.into_inner(), 1);
    }
}

/// Refusing a non-extensible parent or a proxy must leave the target
/// untouched, bypass guest traps and allow installation on a valid parent.
#[test]
fn rejected_binding_never_publishes() {
    let policy = Policy::default();
    let options = CompileOptions::default();
    let source = include_str!("cases/rejected_binding_never_publishes.js");
    let setup = run(compile(&Local, source, options, &policy)).unwrap();
    let proxy = run(compile(
        &Local,
        include_str!("cases/read_proxy.js"),
        options,
        &policy,
    ))
    .unwrap();
    let check = include_str!("cases/rejected_binding_never_publishes_check.js");
    let check = run(compile(&Local, check, options, &policy)).unwrap();
    for policy in [policy, Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let parents = [&setup, &proxy].map(|code| run(realm.execute_object(code)).unwrap());
        let [Some(fixed), Some(wrapper)] = parents else {
            panic!("expected objects");
        };
        for parent in [&fixed, &wrapper] {
            assert!(matches!(
                run(realm.install(Some(parent), "read", METHOD)),
                Err(ExecutionError::Fault(Fault::InvalidState))
            ));
        }
        let key = b"read".map(u16::from);
        let property = realm.inspect_object(&fixed, &key).unwrap().unwrap();
        assert_eq!(property.value(), OwnValue::Absent);
        assert_eq!(property.prototype(), None);
        assert!(realm.inspect_object(&wrapper, &key).unwrap().is_none());
        run(realm.install(None, "read", METHOD)).unwrap();
        assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
    }
}

/// Fresh and cached code have identical effects and throws on independent
/// hosts. Neither carries a service grant or overrides the active limit.
#[test]
fn execute_across_services() {
    let text = include_str!("cases/execute_across_services.js");
    let opts = CompileOptions::default();
    let source = String::from(text);
    let compiled = run(compile(&Local, &source, opts, &Policy::default())).unwrap();
    drop(source);
    let cached = run(import_cache(
        &Local,
        text,
        opts,
        &Policy::permissive(),
        &mut export_cache(&compiled),
    ))
    .unwrap();
    for program in [&compiled, &cached] {
        for (offset, policy) in [(2, Policy::default()), (7, Policy::permissive())] {
            let host = Services {
                offset,
                ..Services::default()
            };
            let realm = Realm::new(&host, &policy);
            let sensor = run(realm.install(None, "sensor", HostBinding::Object)).unwrap();
            let method = run(realm.install(Some(&sensor), "read", METHOD)).unwrap();
            assert_eq!(
                run(realm.execute(program)).unwrap(),
                Value::Number(f64::from(40 + offset))
            );
            assert_eq!(
                *host.receiver.lock().unwrap(),
                Some(Value::Object(sensor.get().unwrap()))
            );
            realm
                .bind_function(&method, Some(ExtensionId::new(2)))
                .unwrap();
            assert!(matches!(
                run(realm.execute(program)),
                Err(ExecutionError::Exception(Value::Number(40.0)))
            ));
            realm.bind_function(&method, None).unwrap();
            assert!(matches!(
                run(realm.execute(program)),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::Extension
                )))
            ));
            assert_eq!(host.requests.load(Relaxed), 2);
        }
        let mut policy = Policy::permissive();
        policy.set(Resource::Frames, Limit::Finite(1));
        let host = Services::default();
        let realm = Realm::new(&host, &policy);
        let sensor = run(realm.install(None, "sensor", HostBinding::Object)).unwrap();
        run(realm.install(Some(&sensor), "read", METHOD)).unwrap();
        assert!(matches!(
            run(realm.execute(program)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
        ));
        assert_eq!(host.requests.load(Relaxed), 0);
    }
}

/// Explicit bindings alias a hidden intrinsic. An ordinary object cannot
/// acquire a module source brand through its prototype or string tag.
#[test]
fn abstract_module_source() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let target = run(realm.install(None, "api", HostBinding::Object)).unwrap();
    let a = run(realm.install(Some(&target), "source", HostBinding::AbstractModuleSource)).unwrap();
    let b = run(realm.install(Some(&target), "alias", HostBinding::AbstractModuleSource)).unwrap();
    assert_eq!(a, b);
    let source = include_str!("cases/abstract_module_source.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(
        run(realm.execute(&program)).unwrap(),
        Value::Object(a.get().unwrap())
    );
}

/// Annex B changes only truthiness, loose nullish equality and typeof.
/// Calling the object still requires a grant, even through a bound function.
#[test]
fn web_callable() {
    let source = include_str!("cases/web_callable.js");
    let host = Services::default();
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&host, &policy);
    let binding = HostBinding::HtmlDda {
        service: ExtensionId::new(1),
    };
    let id = run(realm.install(None, "legacy", binding)).unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(7.0));
    realm.bind_function(&id, None).unwrap();
    let call = run(compile(
        &Local,
        include_str!("cases/web_callable_2.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert!(matches!(
        run(realm.execute(&call)),
        Err(ExecutionError::Fault(Fault::MissingCapability(
            Capability::Extension
        )))
    ));
    assert_eq!(host.requests.load(Relaxed), 2);
}

/// During suspension no reentrant operation may access the realm. A
/// resumed call runs once. Cancelling or dropping it retires guest state.
#[test]
fn suspended_call_excludes_reentry() {
    for policy in [Policy::default(), Policy::permissive()] {
        let program = run(compile(
            &Local,
            include_str!("cases/suspended_call_excludes_reentry.js"),
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        for finish in [Finish::Resume, Finish::Cancel, Finish::Drop] {
            let host = Services::default();
            host.waiting.store(true, Relaxed);
            let realm = Realm::new(&host, &policy);
            let id = run(realm.install(None, "read", METHOD)).unwrap();
            {
                let mut request = pin!(realm.execute(&program));
                let mut cx = Context::from_waker(Waker::noop());
                assert!(request.as_mut().poll(&mut cx).is_pending());
                assert!(request.as_mut().poll(&mut cx).is_pending());
                assert!(matches!(
                    realm.bind_function(&id, None),
                    Err(ExecutionError::Busy)
                ));
                assert!(matches!(
                    realm.inspect_object(&id, &[]),
                    Err(ExecutionError::Busy)
                ));
                assert!(matches!(
                    run(realm.run_next_job()),
                    Err(ExecutionError::Busy)
                ));
                match finish {
                    Finish::Resume => {
                        host.waiting.store(false, Relaxed);
                        assert!(matches!(
                            request.as_mut().poll(&mut cx),
                            Poll::Ready(Ok(Value::Number(1.0)))
                        ));
                    }
                    Finish::Cancel => {
                        host.cancelled.store(true, Relaxed);
                        assert!(matches!(
                            request.as_mut().poll(&mut cx),
                            Poll::Ready(Err(ExecutionError::Fault(Fault::Cancelled)))
                        ));
                    }
                    Finish::Drop => {}
                }
            }
            assert_eq!(host.requests.load(Relaxed), 1);
            match finish {
                Finish::Resume => realm.bind_function(&id, None).unwrap(),
                Finish::Cancel | Finish::Drop => {
                    assert!(matches!(
                        realm.inspect_object(&id, &[]),
                        Err(ExecutionError::Fault(Fault::InvalidState))
                    ));
                    assert!(matches!(
                        realm.bind_function(&id, None),
                        Err(ExecutionError::Fault(Fault::InvalidState))
                    ));
                }
            }
        }
    }
}

/// Callbacks borrow exact `BigInt` values and may return or throw them.
/// A missing result handle is a host fault outside guest catch blocks.
#[test]
fn integer_callbacks() {
    let code = |text| {
        run(compile(
            &Local,
            text,
            CompileOptions::default(),
            &Policy::default(),
        ))
        .unwrap()
    };
    let echo = code(include_str!("cases/integer_callbacks.js"));
    let caught = code(include_str!("cases/integer_callbacks_2.js"));
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = Realm::new(&host, &policy);
        let method = HostBinding::Function {
            arity: 1,
            service: ExtensionId::new(3),
        };
        let id = run(realm.install(None, "read", method)).unwrap();
        assert_eq!(run(realm.execute(&echo)).unwrap(), Value::Boolean(true));
        realm.bind_function(&id, Some(ExtensionId::new(2))).unwrap();
        assert_eq!(run(realm.execute(&caught)).unwrap(), Value::Boolean(true));
        realm.bind_function(&id, Some(ExtensionId::new(4))).unwrap();
        assert!(matches!(
            run(realm.execute(&caught)),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
        assert_eq!(host.requests.load(Relaxed), 4);
        assert!(matches!(
            realm.bind_function(&id, None),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
    }
}

/// Detachment preserves object identity while invalidating live views.
/// Ordinary buffers accept only an absent key. Shared buffers stay attached.
#[test]
fn detach_buffer_from_callback() {
    let source = include_str!("cases/detach_buffer_from_callback.js");
    let options = CompileOptions::default();
    let program = run(compile(&Local, source, options, &Policy::default())).unwrap();
    let invalid = run(compile(
        &Local,
        include_str!("cases/detach_buffer_from_callback_2.js"),
        options,
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = Realm::new(&host, &policy);
        let binding = HostBinding::Function {
            arity: 1,
            service: ExtensionId::new(5),
        };
        let id = run(realm.install(None, "detach", binding)).unwrap();
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
        assert_eq!(host.requests.load(Relaxed), 6);
        realm.bind_function(&id, Some(ExtensionId::new(6))).unwrap();
        assert!(matches!(
            run(realm.execute(&invalid)),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
    }
}

/// The web slot does not propagate to bound functions or prototypes.
/// Consumers of `ToBoolean` and `IsCallable` have distinct results for it.
#[test]
fn web_consumers() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = Realm::new(&host, &policy);
        let binding = HostBinding::HtmlDda {
            service: ExtensionId::new(1),
        };
        run(realm.install(None, "legacy", binding)).unwrap();
        for source in [
            include_str!("cases/web_consumers.js"),
            include_str!("cases/web_consumers_2.js"),
            include_str!("cases/web_consumers_3.js"),
            include_str!("cases/web_consumers_4.js"),
            include_str!("cases/web_consumers_5.js"),
            include_str!("cases/web_consumers_6.js"),
            include_str!("cases/web_consumers_7.js"),
            include_str!("cases/web_consumers_8.js"),
            include_str!("cases/web_consumers_9.js"),
            include_str!("cases/web_consumers_10.js"),
        ] {
            let program = run(compile(&Local, source, CompileOptions::default(), &policy))
                .unwrap_or_else(|err| panic!("{source}: {err:?}"));
            let result = run(realm.execute(&program));
            assert!(
                matches!(result, Ok(Value::Boolean(true))),
                "{source}: {result:?}"
            );
        }
        assert_eq!(host.requests.load(Relaxed), 2);
        run(realm.run_next_job()).unwrap();
        assert_eq!(host.requests.load(Relaxed), 3);
    }
}

/// An explicit host script runs in global scope. Its completion can
/// flow to a guest caller, the embedder, or a queued job.
#[test]
fn script_from_callback() {
    let code = |text| {
        run(compile(
            &Local,
            text,
            CompileOptions::default(),
            &Policy::default(),
        ))
        .unwrap()
    };
    let setup = code(include_str!("cases/script_from_callback.js"));
    let check = code(include_str!("cases/script_from_callback_2.js"));
    let pending = code(include_str!("cases/script_from_callback_3.js"));
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        host.allow_scripts.store(true, Relaxed);
        let realm = Realm::new(&host, &policy);
        let id = run(realm.install(None, "script", SCRIPT)).unwrap();
        assert_eq!(run(realm.execute(&setup)).unwrap(), Value::Number(42.0));
        assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
        let value =
            run(realm.execute(&code(include_str!("cases/script_from_callback_4.js")))).unwrap();
        assert_eq!(
            run(realm.call_object(&id, Value::Undefined, &[value])).unwrap(),
            Value::Number(41.0)
        );
        run(realm.execute(&pending)).unwrap();
        assert!(run(realm.run_next_job()).unwrap());
        assert!(run(realm.run_next_job()).unwrap());
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(
            run(realm.execute(&code(include_str!("cases/script_from_callback_5.js")))).unwrap(),
            Value::Number(43.0)
        );
    }
}

/// Callback installation grants no compilation authority. A suspended
/// response cannot restore a revoked grant or replenish an exhausted quota.
#[test]
fn requested_script_requires_current_authority() {
    let code = run(compile(
        &Local,
        include_str!("cases/requested_script_requires_current_authority.js"),
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for mut policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let denied = Realm::new(&host, &policy);
        run(denied.install(None, "script", SCRIPT)).unwrap();
        assert!(matches!(
            run(denied.execute(&code)),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::StringCompilation
            )))
        ));

        host.allow_scripts.store(true, Relaxed);
        let realm = Realm::new(&host, &policy);
        run(realm.install(None, "script", SCRIPT)).unwrap();
        host.waiting.store(true, Relaxed);
        {
            let mut future = pin!(realm.execute(&code));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(future.as_mut().poll(&mut cx).is_pending());
            assert!(matches!(
                run(realm.execute(&code)),
                Err(ExecutionError::Busy)
            ));
            host.allow_scripts.store(false, Relaxed);
            host.waiting.store(false, Relaxed);
            assert!(matches!(
                future.as_mut().poll(&mut cx),
                Poll::Ready(Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::StringCompilation
                ))))
            ));
        }

        host.allow_scripts.store(true, Relaxed);
        let invalid = Realm::new(&host, &policy);
        let id = run(invalid.install(None, "script", SCRIPT)).unwrap();
        invalid
            .bind_function(&id, Some(ExtensionId::new(8)))
            .unwrap();
        assert!(matches!(
            run(invalid.execute(&code)),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));

        policy.set(Resource::ParseWork, Limit::Finite(0));
        let bounded = Realm::new(&host, &policy);
        run(bounded.install(None, "script", SCRIPT)).unwrap();
        assert!(matches!(
            run(bounded.execute(&code)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::ParseWork)))
        ));
    }
}

/// Direct observation distinguishes absent, undefined and accessor
/// properties without calling guest code or exposing a proxy target.
#[test]
fn inspect_properties() {
    let source = include_str!("cases/inspect_properties.js");
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = Realm::new(&host, &policy);
        let Value::Object(id) = run(realm.execute(&code)).unwrap() else {
            panic!()
        };
        let inspect = |id, name: &str| {
            let key: Vec<_> = name.encode_utf16().collect();
            realm.inspect_ordinary(id, &key).unwrap().unwrap()
        };
        let child = inspect(id, "constructor");
        assert_eq!(child.value(), OwnValue::Absent);
        assert!(!child.is_function());
        let parent = child.prototype().unwrap();
        let OwnValue::Data(Value::Object(ctor)) = inspect(parent, "constructor").value() else {
            panic!()
        };
        let fun = inspect(ctor, "prototype");
        assert!(fun.is_function());
        assert_eq!(fun.value(), OwnValue::Data(Value::Object(parent)));
        assert_eq!(
            inspect(id, "empty").value(),
            OwnValue::Data(Value::Undefined)
        );
        assert_eq!(inspect(id, "effect").value(), OwnValue::Accessor);
        let OwnValue::Data(Value::BigInt(large)) = inspect(id, "large").value() else {
            panic!()
        };
        assert!(
            realm
                .with_bigint(large, |sign, words| !sign && words == [42])
                .unwrap()
        );
        let OwnValue::Data(Value::Object(proxy)) = inspect(id, "proxy").value() else {
            panic!()
        };
        assert!(realm.inspect_ordinary(proxy, &[]).unwrap().is_none());
        assert!(matches!(
            realm.inspect_ordinary(ObjectId::new(u32::MAX), &[]),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
        host.cancelled.store(true, Relaxed);
        assert!(matches!(
            realm.inspect_ordinary(id, &[]),
            Err(ExecutionError::Fault(Fault::Cancelled))
        ));
    }
}

/// A preview excludes re-entry and honors the scan limit even when the
/// first property is hidden. Cancellation must also stop a read-only walk.
#[test]
fn inspection_limits() {
    let host = Services::default();
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    realm
        .inspect_bindings(|_, _, _| panic!("empty realm"))
        .unwrap();
    let code = run(compile(
        &host,
        include_str!("cases/inspection_limits.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let Value::Object(id) = run(realm.execute(&code)).unwrap() else {
        panic!();
    };
    for limit in [0, 1] {
        let result = realm
            .preview_object(id, limit, |_, _| panic!("past limit"))
            .unwrap();
        assert_eq!(result, (ObjectPreview::Ordinary, true));
    }
    let mut names = Vec::new();
    let result = realm
        .preview_object(id, usize::MAX, |name, _| {
            assert!(matches!(
                realm.inspect_bindings(|_, _, _| unreachable!()),
                Err(ExecutionError::Busy)
            ));
            names.push(String::from_utf16(name).unwrap());
            ControlFlow::Continue(())
        })
        .unwrap();
    assert_eq!(result, (ObjectPreview::Ordinary, false));
    assert_eq!(names, ["x"]);
    realm
        .inspect_bindings(|_, _, _| {
            assert!(matches!(
                realm.preview_object(id, 1, |_, _| unreachable!()),
                Err(ExecutionError::Busy)
            ));
            ControlFlow::Break(())
        })
        .unwrap();
    host.cancelled.store(true, Relaxed);
    assert!(matches!(
        realm.inspect_bindings(|_, _, _| unreachable!()),
        Err(ExecutionError::Fault(Fault::Cancelled))
    ));
    assert!(matches!(
        realm.preview_object(id, 1, |_, _| unreachable!()),
        Err(ExecutionError::Fault(Fault::Cancelled))
    ));
}

/// Nested host-requested scripts use a single dispatch loop and consume guest frames.
#[test]
fn nested_scripts_use_guest_frames() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("cases/nested_scripts_use_guest_frames.js");
            let mut policy = Policy::permissive();
            let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let host = Services::default();
            host.allow_scripts.store(true, Relaxed);
            let realm = Realm::new(&host, &policy);
            run(realm.install(None, "script", SCRIPT)).unwrap();
            // Pin in place so the executor does not copy an execution future
            // onto the same small stack as the guest dispatch loop.
            assert_eq!(
                run(pin!(realm.execute(&code))).unwrap(),
                Value::Number(42.0)
            );
            assert_eq!(host.requests.load(Relaxed), 129);
            policy.set(Resource::Frames, Limit::Finite(128));
            let bounded = Realm::new(&host, &policy);
            run(bounded.install(None, "script", SCRIPT)).unwrap();
            assert!(matches!(
                run(pin!(bounded.execute(&code))),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Invalid handles in any input stop before dispatch. A rejected input
/// consumes fuel through that position and leaves the realm usable.
#[test]
fn call_checks_receiver_then_arguments() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = Realm::new(&host, &policy);
        let function = run(realm.install(None, "read", METHOD)).unwrap();
        let fuel = || {
            realm
                .snapshot(&mut Output::new(Encoding::Fixed))
                .unwrap()
                .budget()
                .used(Resource::Fuel)
        };
        let mut expected = fuel();
        let id = function.get().unwrap();
        let valid = [
            Value::BigInt(BigIntId::new(0)),
            Value::Number(42.0),
            Value::Object(id),
        ];
        let invalid = [
            Value::Object(ObjectId::new(u32::MAX)),
            Value::String(StringId::new(id.index())),
            Value::Symbol(SymbolId::new(id.index())),
            Value::BigInt(BigIntId::new(1)),
        ];
        for position in 0..valid.len() {
            for value in invalid {
                let mut inputs = valid;
                inputs[position] = value;
                assert!(matches!(
                    run(realm.call(id, inputs[0], &inputs[1..])),
                    Err(ExecutionError::Fault(Fault::InvalidState))
                ));
            }
            expected += invalid.len() * (position + 1);
            assert_eq!(fuel(), expected);
        }
        assert_eq!(host.requests.load(Relaxed), 0);
        assert_eq!(
            run(realm.call(id, valid[0], &valid[1..])).unwrap(),
            valid[1]
        );
        assert_eq!(host.requests.load(Relaxed), 1);
        assert_eq!(*host.receiver.lock().unwrap(), Some(valid[0]));
    }
}
