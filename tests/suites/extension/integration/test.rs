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
    Capability, CompileOptions, ExecutionError, ExtensionHost, ExtensionId, Fault, Host,
    HostArguments, HostAttributes, HostBinding, HostDispatch, HostFunctionKey, HostResult,
    HostResume, Immediate, Limit, NativeResult, ObjectPreview, OwnValue, Policy, Pristine, Realm,
    Resource, Value, ValueHandle, compile, export_cache, import_cache,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

const NATIVE: u32 = 100;
const ECHO: u32 = 23;
const THROW: u32 = 24;
const WIDGET_SERVICE: ExtensionId = ExtensionId::new(NATIVE + ECHO);
const CREATE: u32 = 42;
const MIRROR_OWNER: u32 = 9;
const MIRROR_OTHER: u32 = 18;
const MIRROR_DETACH: u32 = 19;

const METHOD: HostBinding = HostBinding::Function {
    arity: 1,
    service: ExtensionId::new(1),
};

const SCRIPT: HostBinding = HostBinding::Function {
    arity: 1,
    service: ExtensionId::new(7),
};

#[derive(Clone, Copy, Default)]
enum Delivery {
    #[default]
    Normal,
    Replace,
    SkipResume,
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum MirrorAction {
    #[default]
    Hold,
    Read,
    Retire,
    RetireSaved,
    RetireOther,
}

#[derive(Default)]
struct Services {
    mirror_action: MirrorAction,
    delivery: Delivery,
    offset: i32,
    receiver: Mutex<Option<Value>>,
    root: Mutex<Option<jillclimb::RootKey>>,
    mirror: Mutex<Option<jillclimb::MirrorKey>>,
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
    const OWNERS: Option<&'static jillclimb::ExtensionOwners> = {
        static OWNERS: jillclimb::ExtensionOwners = jillclimb::ExtensionOwners::new();
        Some(&OWNERS)
    };

    fn native_service(&self, service: ExtensionId) -> bool {
        (NATIVE + 9..=NATIVE + THROW).contains(&service.index())
    }

    async fn extension(
        request: HostDispatch<'_, Self>,
    ) -> Result<Option<HostResult<'_, Self>>, Self::Error> {
        // Script requests must not reserve the poll frame used for native output.
        async fn native<'a>(
            host: &'a Services,
            service: ExtensionId,
            call: jillclimb::HostCall<'a, Services>,
            value: Value,
        ) -> Result<Option<HostResult<'a, Services>>, TryReserveError> {
            if matches!(host.delivery, Delivery::SkipResume) && call.resumed().is_some() {
                return Ok(Some(HostResult::Return(Immediate::Undefined)));
            }
            let operation = service.index() - NATIVE;
            let mut call = call.native().unwrap();
            let result = match (operation, value) {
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
                    call.push(&array, Value::Object(record)).await.unwrap();
                    let array = array.finish(&mut call).unwrap();
                    Some(NativeResult::Return(Value::Object(array)))
                }
                (10, Value::Object(array)) => {
                    assert_eq!(
                        call.define_data(array, 0u32, Value::Null, HostAttributes::DATA)
                            .await,
                        Err(jillclimb::OutputError)
                    );
                    assert!(matches!(call.array().await, Err(jillclimb::OutputError)));
                    return Err(Vec::<u8>::new().try_reserve(usize::MAX).unwrap_err());
                }
                (11, _) => {
                    const BYTES: &[u8] = &[1; 65_536];
                    call.array_buffer(BYTES)
                        .await
                        .ok()
                        .map(|id| NativeResult::Return(Value::Object(id)))
                }
                (12, _) => {
                    let invalid =
                        Value::BigInt(jillclimb_value::BigIntSpace::fresh().unwrap().id(u32::MAX));
                    assert_eq!(
                        call.record(&[("bad", invalid)]).await,
                        Err(jillclimb::OutputError)
                    );
                    Some(NativeResult::Return(value))
                }
                (13, _) if call.method_id().is_none() => {
                    let context = call.record(&[]).await.unwrap();
                    let callback = call.method("invoke", 2, context, 1, true).await.unwrap();
                    Some(NativeResult::Return(Value::Object(callback)))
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
                            Ok(value) => NativeResult::Return(value),
                            Err(value) => NativeResult::Throw(value),
                        })
                    } else {
                        let args = match call.arguments().get(1) {
                            Some(&Value::Object(id)) => HostArguments::ArrayLike(id),
                            Some(&arg) => HostArguments::One(arg),
                            None => HostArguments::None,
                        };
                        Some(NativeResult::Call {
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
                (14, Value::Object(callee)) => Some(NativeResult::Call {
                    callee,
                    receiver: Value::Undefined,
                    new_target: None,
                    args: HostArguments::None,
                    resume: HostResume {
                        step: 0,
                        state: Value::BigInt(
                            jillclimb_value::BigIntSpace::fresh().unwrap().id(u32::MAX),
                        ),
                    },
                }),
                (15 | 16, Value::Object(old)) => {
                    let fresh = call.object(None).await.unwrap();
                    let result = if operation == 15 {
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
                    let result = match operation {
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
                    Some(NativeResult::Return(value))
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
                (ECHO, Value::Number(_)) => Some(NativeResult::Return(value)),
                (ECHO, Value::Object(parent)) => {
                    assert_eq!(call.method_id(), Some(CREATE));
                    assert_eq!(call.context(), Some(parent));
                    let result = if let Some(target) = call.new_target() {
                        assert_eq!(call.receiver(), Value::Undefined);
                        Value::Object(target)
                    } else {
                        call.receiver()
                    };
                    Some(NativeResult::Return(result))
                }
                (THROW, _) => Some(NativeResult::Throw(Value::Null)),
                _ => None,
            };
            Ok(result.map(|value| {
                let result = call.finish(value);
                if matches!(host.delivery, Delivery::Replace) {
                    HostResult::Return(Immediate::Undefined)
                } else {
                    result
                }
            }))
        }

        let (host, service, call) = request.into_parts();
        host.requests.fetch_add(1, Relaxed);
        *host.receiver.lock().unwrap() = Some(call.receiver());
        poll_fn(|_| {
            if host.waiting.load(Relaxed) {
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
        if host.native_service(service) {
            return pin!(native(host, service, call, value)).await;
        }
        Ok(match (service.index(), value) {
            (1, Value::Number(n)) => Some(HostResult::Return(Immediate::Number(
                n + f64::from(host.offset),
            ))),
            (2, _) => Some(
                call.throw_argument(0)
                    .unwrap_or(HostResult::Throw(Immediate::Undefined)),
            ),
            (3, Value::BigInt(_)) => {
                let n = call.bigint(jillclimb::HostInput::Argument(0)).unwrap();
                match n.limbs() {
                    [] => assert!(!n.negative()),
                    [1, 0, 1] => assert!(n.negative()),
                    other => panic!("unexpected magnitude {other:?}"),
                }
                call.return_argument(0)
            }
            (4, _) => Some(
                call.return_argument(usize::MAX)
                    .unwrap_or(HostResult::Return(Immediate::Undefined)),
            ),
            (5, _) => Some(call.detach_array_buffer()),
            (7, _) => Some(call.evaluate_script()),
            (MIRROR_OTHER, _) => {
                let mut call = call;
                let key = *host.mirror.lock().unwrap();
                let refused = matches!(call.mirror(0, None, 1), Err(Fault::InvalidState))
                    && matches!(call.mirror(0, key, 1), Err(Fault::InvalidState))
                    && matches!(call.bound_mirror(0, false, 1), Err(Fault::InvalidState));
                Some(HostResult::Return(Immediate::Boolean(refused)))
            }
            (MIRROR_DETACH, _) => {
                let key = host.mirror.lock().unwrap().unwrap();
                Some(call.detach_mirror(0, key))
            }
            (MIRROR_OWNER, _) => {
                let mut call = call;
                let previous = *host.mirror.lock().unwrap();
                if let Some(key) = previous {
                    match host.mirror_action {
                        MirrorAction::RetireSaved => {
                            *host.mirror.lock().unwrap() = None;
                            return Ok(Some(call.detach_mirror(0, key)));
                        }
                        MirrorAction::RetireOther => {
                            let other = call.mirror(1, None, 1).unwrap().write(&[9]).unwrap();
                            assert!(key != other);
                            return Ok(Some(call.detach_mirror(1, key)));
                        }
                        _ => {}
                    }
                }
                if previous.is_none() {
                    // Incomplete transfers cannot claim a buffer.
                    let loan = call.mirror(0, None, 1).unwrap();
                    assert!(matches!(loan.write(&[]), Err(Fault::Capacity)));
                    let loan = call.mirror(0, None, 1).unwrap();
                    assert!(matches!(loan.read(&mut []), Err(Fault::Capacity)));
                }
                let loan = match call.mirror(0, previous, 1) {
                    Ok(loan) => loan,
                    Err(Fault::InvalidState) => {
                        return Ok(Some(HostResult::Return(Immediate::Boolean(false))));
                    }
                    Err(error) => panic!("unexpected mirror refusal: {error:?}"),
                };
                let key = loan.write(&[7]).unwrap();
                *host.mirror.lock().unwrap() = Some(key);
                if host.mirror_action == MirrorAction::Read {
                    let mut dest = [0];
                    call.mirror(0, Some(key), 1)
                        .unwrap()
                        .read(&mut dest)
                        .unwrap();
                    if previous.is_some() {
                        // Equal lengths and the same service cannot authorize a different block.
                        let other = call.mirror(1, None, 1).unwrap().write(&[9]).unwrap();
                        assert!(matches!(
                            call.mirror(1, Some(key), 1),
                            Err(Fault::InvalidState)
                        ));
                        let mut bytes = [0];
                        call.mirror(1, Some(other), 1)
                            .unwrap()
                            .read(&mut bytes)
                            .unwrap();
                        assert_eq!(bytes, [9]);
                    }
                    Some(HostResult::Return(Immediate::Boolean(dest == [7])))
                } else if host.mirror_action == MirrorAction::Retire && previous.is_some() {
                    Some(call.detach_mirror(0, key))
                } else {
                    let _ = call.detach_mirror(0, key);
                    Some(HostResult::Return(Immediate::Undefined))
                }
            }
            (10, _) => {
                let _ = call.alias_local_shared(Some(0), 1);
                Some(HostResult::Return(Immediate::Undefined))
            }
            (11, _) => match call.arguments() {
                [_] => Some(call.alias_local_shared(None, 0)),
                [_, _] => Some(call.alias_local_shared(Some(0), 1)),
                _ => None,
            },
            (12, _) => Some(
                call.function_intrinsic(0, jillclimb::RealmIntrinsic::Proxy)
                    .unwrap_or(HostResult::Error(jillclimb::ErrorKind::Type)),
            ),
            (13, _) => Some(
                call.return_argument(0)
                    .unwrap_or(HostResult::Return(Immediate::Undefined)),
            ),
            (14, _) => Some(call.return_receiver()),
            (15, _) => Some(call.throw_receiver()),
            (17, _) => Some(HostResult::Return(Immediate::Boolean(
                call.native().is_none(),
            ))),
            (16, Value::Object(_)) => {
                let mut call = call;
                let key = call.persist(jillclimb::HostInput::Argument(0)).unwrap();
                *host.root.lock().unwrap() = Some(key);
                Some(HostResult::Return(Immediate::Undefined))
            }
            (16, _) => {
                let key = host.root.lock().unwrap().unwrap();
                match call.return_root(key) {
                    Ok(result) => Some(result),
                    Err(Fault::InvalidState) => Some(HostResult::Return(Immediate::Boolean(false))),
                    Err(error) => panic!("unexpected root failure: {error:?}"),
                }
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

/// Equal live root IDs on two realms sharing a host cannot authorize a
/// callback to publish the other realm's argument.
#[test]
fn callback_root_keeps_its_issuer() {
    let host = Services::default();
    let policy = Policy::default();
    let a = Realm::new(&host, &policy);
    let b = Realm::new(&host, &policy);
    let [(first, key_a), (second, key_b)] = [&a, &b].map(|realm| {
        let method = run(realm.install(
            None,
            "keep",
            HostBinding::Function {
                service: ExtensionId::new(16),
                arity: 1,
            },
        ))
        .unwrap();
        run(realm.call(method, ValueHandle::Undefined, &[method.value()])).unwrap();
        (method, host.root.lock().unwrap().unwrap())
    });
    assert_eq!(key_a.id(), key_b.id());
    for (realm, method, local, foreign) in [(&a, first, key_a, key_b), (&b, second, key_b, key_a)] {
        *host.root.lock().unwrap() = Some(foreign);
        assert_eq!(
            run(realm.call(method, ValueHandle::Undefined, &[])).unwrap(),
            ValueHandle::Boolean(false)
        );
        *host.root.lock().unwrap() = Some(local);
        assert_eq!(
            run(realm.call(method, ValueHandle::Undefined, &[])).unwrap(),
            method.value()
        );
    }
    drop(a.claim(key_a).unwrap());
    drop(b.claim(key_b).unwrap());
}

/// Installation grants one realm a host function on an ordinary object.
/// Revocation and rebinding never replace the original guest identity.
#[test]
fn realm_local_bindings() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let object = run(realm.install(None, "service", HostBinding::Object)).unwrap();
    let global = run(realm.install(Some(object), "global", HostBinding::Global)).unwrap();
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
        realm.bind_function(id, grant).unwrap();
        assert_eq!(
            run(realm.execute(&program)).unwrap(),
            Value::Object(id.id())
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
        Value::Object(global.id())
    );
    let other = Realm::new(&Local, &policy);
    assert!(matches!(
        other.bind_function(id, Some(ExtensionId::new(0))),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    assert!(matches!(
        run(other.execute(&program)),
        Err(ExecutionError::Exception(_))
    ));
}

/// Constructibility belongs to the binding, not the service. The host
/// receives the actual new target and can return that object directly.
#[test]
fn install_constructor() {
    let host = Services::default();
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    let function = HostBinding::Function {
        arity: 1,
        service: WIDGET_SERVICE,
    };
    run(realm.install(None, "plain", function)).unwrap();
    for (name, binding) in [("plain", function), ("Widget", HostBinding::Object)] {
        assert!(matches!(
            run(realm.install_constructor(None, name, binding, CREATE)),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
    }
    let grant = run(realm.install_constructor(None, "Widget", function, CREATE)).unwrap();
    assert_eq!(host.requests.load(Relaxed), 0);
    assert_eq!(realm.used(Resource::Fuel).unwrap(), 0);
    let grant = realm.retain_object(grant).unwrap();
    let program = run(compile(
        &Local,
        include_str!("cases/install_constructor.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let public = run(realm.execute_object(&program)).unwrap().unwrap();
    assert_ne!(public, realm.object_handle(&grant).unwrap());
}

/// A bound alias outlives its property, not its private grant. Restore
/// requires fresh authorization for that grant, even on the original host.
#[test]
fn constructor_grant() {
    const KEY: HostFunctionKey = HostFunctionKey(7);
    let host = Services::default();
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    let api = run(realm.install(None, "api", HostBinding::Object)).unwrap();
    let binding = HostBinding::KeyedFunction {
        arity: 1,
        service: WIDGET_SERVICE,
        key: KEY,
    };
    let grant = run(realm.install_constructor(Some(api), "Widget", binding, CREATE)).unwrap();
    let grant = realm.retain_object(grant).unwrap();
    let script =
        |text: &str| run(compile(&Local, text, CompileOptions::default(), &policy)).unwrap();
    let setup = script(include_str!("cases/constructor_grant.js"));
    let construct = script(include_str!("cases/constructor_grant_resume.js"));
    assert_eq!(run(realm.execute(&setup)).unwrap(), Value::Boolean(true));
    let mut saved = Output::new(Encoding::Fixed);
    let checkpoint = realm.snapshot(&mut saved).unwrap();
    let denied = run(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut saved.input(),
    ))
    .unwrap();
    // Resolving the key to an ordinary service cannot grant native dispatch.
    let [restored, ordinary] = [WIDGET_SERVICE, ExtensionId::new(2)].map(|service| {
        run(Realm::restore_with_functions(
            &host,
            &policy,
            &checkpoint,
            &mut saved.input(),
            |key| {
                assert_eq!(key, KEY);
                Ok(Some(service))
            },
        ))
        .unwrap()
    });
    // Rebinding changes the service even for an already bound guest alias.
    realm
        .bind_function(
            realm.object_handle(&grant).unwrap(),
            Some(ExtensionId::new(NATIVE + THROW)),
        )
        .unwrap();
    assert!(matches!(
        run(realm.execute(&construct)),
        Err(ExecutionError::Exception(ValueHandle::Null))
    ));
    realm
        .bind_function(realm.object_handle(&grant).unwrap(), Some(WIDGET_SERVICE))
        .unwrap();
    for instance in [&realm, &restored] {
        assert_eq!(
            run(instance.execute(&construct)).unwrap(),
            Value::Boolean(true)
        );
    }
    assert_eq!(host.requests.load(Relaxed), 3);
    realm
        .bind_function(realm.object_handle(&grant).unwrap(), None)
        .unwrap();
    for instance in [&realm, &denied, &ordinary] {
        assert!(matches!(
            run(instance.execute(&construct)),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::Extension
            )))
        ));
    }
    assert_eq!(host.requests.load(Relaxed), 3);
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
        run(realm.install(Some(parent), "method", METHOD)).unwrap();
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
        let method = run(realm.install(Some(parent), "read", METHOD)).unwrap();
        (parent, method)
    });
    assert_eq!(parent.id(), other.id());
    assert_eq!(method.id(), target.id());
    assert_ne!(method, target);
    assert!(matches!(
        run(b.call(method, ValueHandle::Undefined, &[])),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    assert!(matches!(
        b.inspect_object(parent, &[]),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    assert!(matches!(
        run(b.install(Some(parent), "leak", METHOD)),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    assert!(matches!(
        b.bind_function(method, None),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    let code = run(compile(
        &Local,
        include_str!("cases/colliding_slots_do_not_share_authority.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(run(b.execute_object(&code)).unwrap(), Some(target));

    let mut saved = Output::new(Encoding::Fixed);
    let own = b.retain_object(target).unwrap();
    let stranger = a.retain_object(method).unwrap();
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
        resumed.bind_function(target, grant),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    assert!(checkpoint.object(stranger.key()).is_none());
    let saved_method = checkpoint.object(own.key()).unwrap();
    assert!(matches!(
        b.restored_object(saved_method),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    let imported = resumed.restored_object(saved_method).unwrap();
    let imported = resumed.object_handle(&imported).unwrap();
    resumed.bind_function(imported, grant).unwrap();
    assert_eq!(run(resumed.execute_object(&code)).unwrap(), Some(imported));
    let fresh = run(resumed.install(None, "later", METHOD)).unwrap();
    assert!(
        checkpoint
            .object(resumed.retain_object(fresh).unwrap().key())
            .is_none()
    );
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
        for parent in [fixed, wrapper] {
            assert!(matches!(
                run(realm.install(Some(parent), "read", METHOD)),
                Err(ExecutionError::Fault(Fault::InvalidState))
            ));
        }
        let key = b"read".map(u16::from);
        let property = realm.inspect_object(fixed, &key).unwrap().unwrap();
        assert_eq!(property.value(), OwnValue::Absent);
        assert_eq!(property.prototype(), None);
        assert!(realm.inspect_object(wrapper, &key).unwrap().is_none());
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
            let method = run(realm.install(Some(sensor), "read", METHOD)).unwrap();
            assert_eq!(
                run(realm.execute(program)).unwrap(),
                Value::Number(f64::from(40 + offset))
            );
            assert_eq!(
                *host.receiver.lock().unwrap(),
                Some(Value::Object(sensor.id()))
            );
            realm
                .bind_function(method, Some(ExtensionId::new(2)))
                .unwrap();
            assert!(matches!(
                run(realm.execute(program)),
                Err(ExecutionError::Exception(v)) if v.raw() == Value::Number(40.0)
            ));
            realm.bind_function(method, None).unwrap();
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
        run(realm.install(Some(sensor), "read", METHOD)).unwrap();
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
    let a = run(realm.install(Some(target), "source", HostBinding::AbstractModuleSource)).unwrap();
    let b = run(realm.install(Some(target), "alias", HostBinding::AbstractModuleSource)).unwrap();
    assert_eq!(a, b);
    let source = include_str!("cases/abstract_module_source.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Object(a.id()));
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
    realm.bind_function(id, None).unwrap();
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
                    realm.bind_function(id, None),
                    Err(ExecutionError::Busy)
                ));
                assert!(matches!(
                    realm.inspect_object(id, &[]),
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
                Finish::Resume => realm.bind_function(id, None).unwrap(),
                Finish::Cancel | Finish::Drop => {
                    assert!(matches!(
                        realm.inspect_object(id, &[]),
                        Err(ExecutionError::Fault(Fault::InvalidState))
                    ));
                    assert!(matches!(
                        realm.bind_function(id, None),
                        Err(ExecutionError::Fault(Fault::InvalidState))
                    ));
                }
            }
        }
    }
}

/// Callbacks borrow exact `BigInt` values and may return or throw them.
/// The host can supply a fallback for an absent operand and keep running.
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
        realm.bind_function(id, Some(ExtensionId::new(2))).unwrap();
        assert_eq!(run(realm.execute(&caught)).unwrap(), Value::Boolean(true));
        realm.bind_function(id, Some(ExtensionId::new(4))).unwrap();
        assert_eq!(run(realm.execute(&caught)).unwrap(), Value::Undefined);
        assert_eq!(host.requests.load(Relaxed), 4);
        realm.bind_function(id, Some(ExtensionId::new(2))).unwrap();
        assert_eq!(run(realm.execute(&caught)).unwrap(), Value::Boolean(true));
    }
}

/// Detachment preserves object identity while invalidating live views.
/// Ordinary buffers accept only an absent key. Shared buffers stay attached.
#[test]
fn detach_buffer_from_callback() {
    let source = include_str!("cases/detach_buffer_from_callback.js");
    let options = CompileOptions::default();
    let program = run(compile(&Local, source, options, &Policy::default())).unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = Realm::new(&host, &policy);
        let binding = HostBinding::Function {
            arity: 1,
            service: ExtensionId::new(5),
        };
        run(realm.install(None, "detach", binding)).unwrap();
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
        assert_eq!(host.requests.load(Relaxed), 6);
    }
}

/// An empty argument list must not detach an unpassed buffer at
/// the same object index in another realm.
#[test]
fn foreign_buffer_detach() {
    let policy = Policy::default();
    let script = |s| run(compile(&Local, s, CompileOptions::default(), &policy)).unwrap();
    let setup = script(include_str!("cases/foreign_buffer_detach.js"));
    let original = script(include_str!("cases/foreign_buffer_detach_2.js"));
    let foreign = script(include_str!("cases/foreign_buffer_detach_3.js"));
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let left = Realm::new(&host, &policy);
        let right = Realm::new(&host, &policy);
        let binding = |i| HostBinding::Function {
            arity: 1,
            service: ExtensionId::new(i),
        };
        run(left.install(None, "detach", binding(5))).unwrap();
        run(right.install(None, "detach", binding(5))).unwrap();
        assert_eq!(
            run(left.execute(&setup)).unwrap(),
            run(right.execute(&setup)).unwrap()
        );
        assert_eq!(run(left.execute(&original)).unwrap(), Value::Boolean(true));
        assert_eq!(run(right.execute(&foreign)).unwrap(), Value::Boolean(true));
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
            run(realm.execute_value(&code(include_str!("cases/script_from_callback_4.js"))))
                .unwrap();
        assert_eq!(
            run(realm.call(id, ValueHandle::Undefined, &[value]))
                .unwrap()
                .raw(),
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
        let Some(id) = run(realm.execute_object(&code)).unwrap() else {
            panic!()
        };
        let inspect = |id, name: &str| {
            let key: Vec<_> = name.encode_utf16().collect();
            realm.inspect_object(id, &key).unwrap().unwrap()
        };
        let child = inspect(id, "constructor");
        assert_eq!(child.value(), OwnValue::Absent);
        assert!(!child.is_function());
        let parent = child.prototype().unwrap();
        let OwnValue::Data(ValueHandle::Object(ctor)) = inspect(parent, "constructor").value()
        else {
            panic!()
        };
        let fun = inspect(ctor, "prototype");
        assert!(fun.is_function());
        assert_eq!(fun.value(), OwnValue::Data(ValueHandle::Object(parent)));
        assert_eq!(
            inspect(id, "empty").value(),
            OwnValue::Data(ValueHandle::Undefined)
        );
        assert_eq!(inspect(id, "effect").value(), OwnValue::Accessor);
        let OwnValue::Data(ValueHandle::BigInt(large)) = inspect(id, "large").value() else {
            panic!()
        };
        assert!(
            realm
                .with_bigint(large, |sign, words| !sign && words == [42])
                .unwrap()
        );
        let OwnValue::Data(ValueHandle::Object(proxy)) = inspect(id, "proxy").value() else {
            panic!()
        };
        assert!(realm.inspect_object(proxy, &[]).unwrap().is_none());
        host.cancelled.store(true, Relaxed);
        assert!(matches!(
            realm.inspect_object(id, &[]),
            Err(ExecutionError::Fault(Fault::Cancelled))
        ));
    }
}

/// A closure links to its defining script, never to an eval caller, a
/// wrapped function or the same object slot in another realm.
#[test]
fn inspect_function_source() {
    let host = Services::default();
    host.allow_scripts.store(true, Relaxed);
    let policy = Policy::permissive();
    let realm = Realm::new(&host, &policy);
    let source = include_str!("cases/inspect_function_source.js");
    let code = run(compile(&host, source, CompileOptions::default(), &policy)).unwrap();
    let object = run(realm.execute_object(&code)).unwrap().unwrap();
    let field = |name: &str| {
        let key: Vec<_> = name.encode_utf16().collect();
        let property = realm.inspect_object(object, &key).unwrap().unwrap();
        let OwnValue::Data(ValueHandle::Object(id)) = property.value() else {
            panic!("expected function");
        };
        id
    };
    let alias = field("alias");
    realm
        .inspect_function_source(alias, |bytes, span| {
            assert_eq!(bytes, source.as_bytes());
            assert_eq!(&source[span], r#"() => "🗻""#);
            assert!(matches!(
                realm.inspect_function_source(alias, |_, _| ()),
                Err(ExecutionError::Busy)
            ));
        })
        .unwrap()
        .unwrap();
    for name in ["inherited", "detached", "bound", "proxy", "native"] {
        assert_eq!(
            realm
                .inspect_function_source(field(name), |_, _| ())
                .unwrap(),
            None
        );
    }
    let peer = Realm::new(&host, &policy);
    assert!(run(peer.execute_object(&code)).unwrap().is_some());
    assert!(matches!(
        peer.inspect_function_source(alias, |_, _| ()),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    host.cancelled.store(true, Relaxed);
    assert!(matches!(
        realm.inspect_function_source(alias, |_, _| ()),
        Err(ExecutionError::Fault(Fault::Cancelled))
    ));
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
    let Some(id) = run(realm.execute_object(&code)).unwrap() else {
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

fn collision_bigint(number: u32) -> String {
    format!(
        include_str!("cases/collision_bigint.js.in"),
        number = number
    )
}

fn collision_string(text: &str) -> String {
    format!(include_str!("cases/collision_string.js.in"), text = text)
}

/// A foreign handle at any position stops before charging or dispatching.
/// The caller can retry the same service with local arguments.
#[test]
fn call_checks_receiver_then_arguments() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = Realm::new(&host, &policy);
        let peer = Realm::new(&host, &policy);
        let id = run(realm.install(None, "read", METHOD)).unwrap();
        let peer_id = run(peer.install(None, "read", METHOD)).unwrap();
        assert_eq!(id.id(), peer_id.id());
        let program =
            |source| run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let retain = |realm: &Realm<'_, Services>, source| {
            run(realm.execute_value(&program(source))).unwrap()
        };
        let zero = collision_bigint(0);
        let valid = [retain(&realm, &zero), ValueHandle::Number(42.0), id.value()];
        let invalid = [
            peer_id.value(),
            retain(&peer, &collision_string("text")),
            retain(
                &peer,
                include_str!("cases/call_checks_receiver_then_arguments.js"),
            ),
            retain(&peer, &zero),
        ];
        let fuel = realm.used(Resource::Fuel).unwrap();
        for position in 0..valid.len() {
            for value in invalid {
                let mut inputs = valid;
                inputs[position] = value;
                assert!(matches!(
                    run(realm.call(id, inputs[0], &inputs[1..])),
                    Err(ExecutionError::Fault(Fault::InvalidState))
                ));
            }
            assert_eq!(realm.used(Resource::Fuel).unwrap(), fuel);
        }
        assert_eq!(host.requests.load(Relaxed), 0);
        assert_eq!(
            run(realm.call(id, valid[0], &valid[1..])).unwrap(),
            valid[1]
        );
        assert_eq!(host.requests.load(Relaxed), 1);
        assert_eq!(*host.receiver.lock().unwrap(), Some(valid[0].raw()));
    }
}

/// Same-shaped realms can contain different private data in identical slots.
#[test]
fn identical_slots_do_not_authorize_a_call() {
    let policy = Policy::default();
    let left = Realm::new(&Local, &policy);
    let right = Realm::new(&Local, &policy);
    let code = |s| run(compile(&Local, s, CompileOptions::default(), &policy)).unwrap();
    let first = run(left.execute_value(&code(include_str!(
        "cases/identical_slots_do_not_authorize_a_call.js"
    ))))
    .unwrap();
    let second = run(right.execute_value(&code(include_str!(
        "cases/identical_slots_do_not_authorize_a_call_2.js"
    ))))
    .unwrap();
    assert_eq!(first.raw(), second.raw());
    assert_ne!(first, second);
    let source = code(include_str!(
        "cases/identical_slots_do_not_authorize_a_call_3.js"
    ));
    let a = run(left.execute_object(&source)).unwrap().unwrap();
    let b = run(right.execute_object(&source)).unwrap().unwrap();
    assert_eq!(a.id(), b.id());
    assert_ne!(a, b);
    assert_eq!(
        run(left.call(a, first, &[])).unwrap(),
        ValueHandle::Number(17.0)
    );
    let before = right.used(Resource::Fuel).unwrap();
    for result in [
        run(right.call(b, first, &[])),
        run(right.call(b, ValueHandle::Undefined, &[first])),
        run(right.call(a, second, &[])),
    ] {
        assert!(matches!(
            result,
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
    }
    assert_eq!(before, right.used(Resource::Fuel).unwrap());
    assert_eq!(
        run(right.call(b, second, &[])).unwrap(),
        ValueHandle::Number(99.0)
    );
}

/// A peer's matching slots must not expose the local data or mint a
/// callable handle from a promise's rejection reason.
#[test]
fn inspection_slot_collisions() {
    let policy = Policy::default();
    let left = Realm::new(&Local, &policy);
    let right = Realm::new(&Local, &policy);
    let read = |realm: &Realm<'_, Local>, source: &str| {
        let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute_value(&code)).unwrap()
    };
    let (ValueHandle::String(text), ValueHandle::String(other_text)) = (
        read(&left, &collision_string("17")),
        read(&right, &collision_string("99")),
    ) else {
        panic!("expected strings")
    };
    let (ValueHandle::BigInt(n), ValueHandle::BigInt(other_n)) = (
        read(&left, &collision_bigint(17)),
        read(&right, &collision_bigint(99)),
    ) else {
        panic!("expected integers")
    };
    let promise = read(&left, include_str!("cases/inspection_slot_collisions.js"))
        .object()
        .unwrap();
    let other = read(
        &right,
        include_str!("cases/inspection_slot_collisions_2.js"),
    )
    .object()
    .unwrap();
    assert_eq!(text.id(), other_text.id());
    assert_eq!(n.id().index(), other_n.id().index());
    assert_ne!(n.id(), other_n.id());
    assert_eq!(promise.id(), other.id());

    let before = right.used(Resource::Fuel).unwrap();
    assert!(matches!(
        right.with_string(text, |_| unreachable!()),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    assert!(matches!(
        right.with_bigint(n, |_, _| unreachable!()),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    assert!(matches!(
        right.promise_result(promise),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    assert!(matches!(
        right.preview_object(promise, 1, |_, _| unreachable!()),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    assert_eq!(before, right.used(Resource::Fuel).unwrap());
    assert_eq!(
        right
            .with_string(other_text, String::from_utf16_lossy)
            .unwrap(),
        "99"
    );
    right
        .with_bigint(other_n, |negative, words| {
            assert!(!negative);
            assert_eq!(words, [99]);
        })
        .unwrap();
    let Err(ExecutionError::Exception(ValueHandle::Object(f))) = right.promise_result(other) else {
        panic!("expected a local function")
    };
    assert_eq!(
        run(right.call(f, ValueHandle::Undefined, &[])).unwrap(),
        ValueHandle::Number(99.0)
    );
    assert!(matches!(
        run(left.call(f, ValueHandle::Undefined, &[])),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
}

/// Only the issuing service may reopen or detach a protected mirror.
/// Every untracked destination must receive the entire visible buffer.
#[test]
fn mirror_ownership() {
    let policy = Policy::permissive();
    let program = run(compile(
        &Local,
        include_str!("cases/mirror_ownership.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let outcomes = [
        (MIRROR_OTHER, MirrorAction::Hold),
        (MIRROR_DETACH, MirrorAction::Hold),
        (MIRROR_OWNER, MirrorAction::Read),
        (MIRROR_OWNER, MirrorAction::RetireOther),
    ]
    .map(|(probe, mirror_action)| {
        let host = Services {
            mirror_action,
            ..Services::default()
        };
        let realm = Realm::new(&host, &policy);
        for (name, service) in [("retire", MIRROR_OWNER), ("probe", probe)] {
            let binding = HostBinding::Function {
                arity: 1,
                service: ExtensionId::new(service),
            };
            run(realm.install(None, name, binding)).unwrap();
        }
        let result = run(realm.execute(&program));
        if probe == MIRROR_DETACH || mirror_action == MirrorAction::RetireOther {
            matches!(result, Err(ExecutionError::Fault(Fault::InvalidState)))
        } else {
            matches!(result, Ok(Value::Boolean(true)))
        }
    });
    assert_eq!(outcomes, [true; 4]);
}

/// Restoring a protected block preserves its contents without reviving a service key.
#[test]
fn restored_mirror_requires_authorization() {
    let host = Services {
        mirror_action: MirrorAction::Retire,
        ..Services::default()
    };
    let policy = Policy::permissive();
    let realm = Realm::new(&host, &policy);
    let service = ExtensionId::new(MIRROR_OWNER);
    let binding = HostBinding::Function { arity: 1, service };
    run(realm.install(None, "retire", binding)).unwrap();
    let program = run(compile(
        &Local,
        include_str!("cases/restore_mirror.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let block = run(realm.execute_object(&program)).unwrap().unwrap();
    let root = realm.retain_object(block).unwrap();
    let previous = host.mirror.lock().unwrap().unwrap();
    let mut data = Output::new(Encoding::Fixed);
    let checkpoint = realm.snapshot(&mut data).unwrap();
    let copy = run(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut data.input(),
    ))
    .unwrap();
    let saved = checkpoint.object(root.key()).unwrap();
    let restored = copy.restored_object(saved).unwrap();
    let live = copy.object_handle(&restored).unwrap();
    let spent = copy.used(Resource::Fuel).unwrap();
    assert!(matches!(
        copy.authorize_mirror(block, service),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    let key = copy.authorize_mirror(live, service).unwrap();
    assert!(key != previous);
    assert_eq!(copy.used(Resource::Fuel).unwrap(), spent);
    let check = run(compile(
        &Local,
        include_str!("cases/restore_mirror_resume.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let reopen = run(copy.install(None, "reopen", binding)).unwrap();
    let live = copy.object_handle(&restored).unwrap();
    assert_eq!(
        run(copy.call(reopen, ValueHandle::Undefined, &[ValueHandle::Object(live)])).unwrap(),
        ValueHandle::Boolean(false)
    );
    *host.mirror.lock().unwrap() = Some(key);
    assert_eq!(run(copy.execute(&check)).unwrap(), Value::Boolean(true));
}

/// Reinstalling a saved service cannot carry detach rights into the restored realm.
#[test]
fn detach_key_belongs_to_its_realm() {
    let policy = Policy::permissive();
    let host = Services {
        mirror_action: MirrorAction::RetireSaved,
        ..Services::default()
    };
    let realm = Realm::new(&host, &policy);
    let service = ExtensionId::new(MIRROR_OWNER);
    let binding = HostBinding::Function { arity: 1, service };
    let function = run(realm.install(None, "retire", binding)).unwrap();
    assert!(matches!(
        realm.authorize_mirror(function, service),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    let compile_case =
        |source| run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let ordinary = compile_case(include_str!("cases/foreign_buffer_detach.js"));
    let buffer = run(realm.execute_object(&ordinary)).unwrap().unwrap();
    assert!(matches!(
        realm.authorize_mirror(buffer, service),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    let create = compile_case(include_str!("cases/restore_mirror.js"));
    assert!(run(realm.execute_object(&create)).unwrap().is_some());
    let key = host.mirror.lock().unwrap().unwrap();
    let mut data = Output::new(Encoding::Fixed);
    let checkpoint = realm.snapshot(&mut data).unwrap();
    let copy = run(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut data.input(),
    ))
    .unwrap();
    let reopen = compile_case(include_str!("cases/restore_mirror_resume.js"));
    run(copy.install(None, "reopen", binding)).unwrap();
    assert!(matches!(
        run(copy.execute(&reopen)),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    // The callback consumed the key. Its original realm still owns the block.
    assert!(host.mirror.lock().unwrap().replace(key).is_none());
    run(realm.install(None, "reopen", binding)).unwrap();
    assert_eq!(run(realm.execute(&reopen)).unwrap(), Value::Boolean(true));
}

/// An abandoned mirror request preserves its key through the next call.
#[test]
fn abandoned_mirror_detach() {
    let source = include_str!("cases/abandoned_mirror_detach.js");
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = Realm::new(&host, &policy);
        let binding = HostBinding::Function {
            arity: 1,
            service: ExtensionId::new(9),
        };
        run(realm.install(None, "retire", binding)).unwrap();
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
        let again = run(compile(
            &Local,
            include_str!("cases/abandoned_mirror_detach_2.js"),
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        assert_eq!(run(realm.execute(&again)).unwrap(), Value::Boolean(true));
    }
}

/// A discarded alias proposal must not join buffers from a later call
/// with the same argument positions.
#[test]
fn abandoned_local_alias() {
    let source = include_str!("cases/abandoned_local_alias.js");
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = Realm::new(&host, &policy);
        let binding = HostBinding::Function {
            arity: 2,
            service: ExtensionId::new(11),
        };
        let id = run(realm.install(None, "alias", binding)).unwrap();
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(7.0));
        realm.bind_function(id, Some(ExtensionId::new(10))).unwrap();
        let replay = run(compile(
            &Local,
            include_str!("cases/abandoned_local_alias_2.js"),
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        assert_eq!(run(realm.execute(&replay)).unwrap(), Value::Number(42.0));
    }
}

/// A missing script argument must not evaluate text from the same
/// slot in another realm.
#[test]
fn foreign_script() {
    let policy = Policy::default();
    let code = |s| run(compile(&Local, s, CompileOptions::default(), &policy)).unwrap();
    let one = code(include_str!("cases/foreign_script.js"));
    let two = code(include_str!("cases/foreign_script_2.js"));
    let run_one = code(include_str!("cases/foreign_script_3.js"));
    let run_two = code(include_str!("cases/foreign_script_4.js"));
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        host.allow_scripts.store(true, Relaxed);
        let left = Realm::new(&host, &policy);
        let right = Realm::new(&host, &policy);
        run(left.install(None, "script", SCRIPT)).unwrap();
        run(right.install(None, "script", SCRIPT)).unwrap();
        assert_eq!(
            run(left.execute(&one)).unwrap(),
            run(right.execute(&two)).unwrap()
        );
        assert_eq!(run(left.execute(&run_one)).unwrap(), Value::Number(42.0));
        assert_eq!(run(right.execute(&run_two)).unwrap(), Value::Number(0.0));
    }
}

/// An intrinsic lookup cannot recover an argument from another invocation.
#[test]
fn foreign_intrinsic() {
    let policy = Policy::default();
    let code = |s| run(compile(&Local, s, CompileOptions::default(), &policy)).unwrap();
    let one = code(include_str!("cases/foreign_intrinsic.js"));
    let two = code(include_str!("cases/foreign_intrinsic_2.js"));
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let left = Realm::new(&host, &policy);
        let right = Realm::new(&host, &policy);
        let binding = |i| HostBinding::Function {
            arity: 1,
            service: ExtensionId::new(i),
        };
        let first = run(left.install(None, "probe", binding(12))).unwrap();
        let second = run(right.install(None, "probe", binding(12))).unwrap();
        assert_eq!(first.id(), second.id());
        assert_ne!(first, second);
        assert_eq!(run(left.execute(&one)).unwrap(), Value::Boolean(true));
        assert_eq!(run(right.execute(&two)).unwrap(), Value::Boolean(false));
    }
}

/// An echoed handle cannot disclose unpassed text in another realm.
#[test]
fn raw_value_replay() {
    let policy = Policy::default();
    let code = |s| run(compile(&Local, s, CompileOptions::default(), &policy)).unwrap();
    let one = code(include_str!("cases/raw_value_replay.js"));
    let two = code(include_str!("cases/raw_value_replay_2.js"));
    let echo = code(include_str!("cases/raw_value_replay_3.js"));
    let stale = code(include_str!("cases/raw_value_replay_4.js"));
    let host = Services::default();
    let left = Realm::new(&host, &policy);
    let right = Realm::new(&host, &policy);
    run(left.install(
        None,
        "probe",
        HostBinding::Function {
            arity: 1,
            service: ExtensionId::new(13),
        },
    ))
    .unwrap();
    run(right.install(
        None,
        "probe",
        HostBinding::Function {
            arity: 1,
            service: ExtensionId::new(13),
        },
    ))
    .unwrap();
    assert_eq!(
        run(left.execute(&one)).unwrap(),
        run(right.execute(&two)).unwrap()
    );
    assert_eq!(run(left.execute(&echo)).unwrap(), Value::Boolean(true));
    assert_eq!(run(right.execute(&stale)).unwrap(), Value::Boolean(false));
    assert_eq!(run(right.execute(&echo)).unwrap(), Value::Boolean(true));
}

/// The current binding selects the input and whether to throw it.
#[test]
fn forwarded_receiver() {
    let policy = Policy::default();
    let host = Services::default();
    let realm = Realm::new(&host, &policy);
    for (name, service) in [("echo", 13), ("give", 14), ("raise", 15)] {
        let binding = HostBinding::Function {
            arity: 1,
            service: ExtensionId::new(service),
        };
        run(realm.install(None, name, binding)).unwrap();
    }
    let source = include_str!("cases/forwarded_receiver.js");
    let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
}

/// A saved function in one realm must not select the same slot in a peer.
#[test]
fn checkpoint_selects_its_own_objects() {
    let policy = Policy::default();
    let host = Services::default();
    let a = Realm::new(&host, &policy);
    let b = Realm::new(&host, &policy);
    let [left, right] = [
        (
            &a,
            include_str!("cases/checkpoint_selects_its_own_objects.js"),
        ),
        (
            &b,
            include_str!("cases/checkpoint_selects_its_own_objects_2.js"),
        ),
    ]
    .map(|(realm, source)| {
        let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute_object(&code)).unwrap().unwrap()
    });
    assert_eq!(left.id(), right.id());
    let mut data = Output::new(Encoding::Fixed);
    let left = a.retain_object(left).unwrap();
    let right = b.retain_object(right).unwrap();
    let saved = b.snapshot(&mut data).unwrap();
    let copy = run(Realm::restore(&host, &policy, &saved, &mut data.input())).unwrap();
    let spent = copy.used(Resource::Fuel).unwrap();
    assert!(saved.object(left.key()).is_none());
    let token = saved.object(right.key()).unwrap();
    assert_eq!(token.id(), right.key().id());
    let second = b.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
    let wrong = second.object(right.key()).unwrap();
    assert!(matches!(
        copy.restored_object(wrong),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    let newer = run(b.install(None, "later", METHOD)).unwrap();
    assert!(
        saved
            .object(b.retain_object(newer).unwrap().key())
            .is_none()
    );
    assert_eq!(copy.used(Resource::Fuel).unwrap(), spent);
    let live = copy.restored_object(token).unwrap();
    assert_eq!(
        run(copy.call(
            copy.object_handle(&live).unwrap(),
            ValueHandle::Undefined,
            &[]
        ))
        .unwrap(),
        ValueHandle::Number(99.0)
    );
}

/// Only the host's paired decoder can recover a persisted slot. A later
/// allocation must not bring an out-of-range slot into scope.
#[test]
fn persisted_objects_use_the_restored_extent() {
    let policy = Policy::default();
    let host = Services::default();
    let original = Realm::new(&host, &policy);
    let method = run(original.install(None, "read", METHOD)).unwrap();
    let mut data = Output::new(Encoding::Fixed);
    let method = original.retain_object(method).unwrap();
    let metadata = original.snapshot(&mut data).unwrap();
    let checkpoint =
        jillclimb::Checkpoint::from_trusted_parts(&host, metadata.budget(), metadata.bytes())
            .unwrap();
    let restored = run(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut data.input(),
    ))
    .unwrap();
    let attached = checkpoint.trusted_object(method.key().id());
    let read = restored.restored_object(attached).unwrap();
    assert_eq!(read.key().id(), method.key().id());
    assert_ne!(read.key(), method.key());
    let read = restored.object_handle(&read).unwrap();
    restored
        .bind_function(read, Some(ExtensionId::new(1)))
        .unwrap();
    let later = run(restored.install(None, "later", METHOD)).unwrap();
    let later = restored.retain_object(later).unwrap();
    for id in [jillclimb::HandleId::new(u64::MAX), later.key().id()] {
        let missing = checkpoint.trusted_object(id);
        assert!(matches!(
            restored.restored_object(missing),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
    }
}

/// Guest callbacks preserve independent, private native continuations and
/// propagate exceptions from both argument collection and the callee.
#[test]
fn guest_callback() {
    let policy = Policy::default();
    let binding = HostBinding::Function {
        arity: 0,
        service: ExtensionId::new(NATIVE + 13),
    };
    let program = run(compile(
        &Local,
        include_str!("cases/guest_callback.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    // An invented reply cannot advance a parked callback. Once the
    // native action is committed, ordinary replacement leaves it intact.
    for delivery in [Delivery::SkipResume, Delivery::Replace, Delivery::Normal] {
        let host = Services {
            delivery,
            ..Services::default()
        };
        let realm = Realm::new(&host, &policy);
        run(realm.install(None, "method", binding)).unwrap();
        let result = run(realm.execute(&program));
        if matches!(delivery, Delivery::SkipResume) {
            assert!(matches!(
                result,
                Err(ExecutionError::Fault(Fault::InvalidState))
            ));
        } else {
            assert_eq!(result.unwrap(), Value::Boolean(true));
        }
    }
}

/// The same host can grant native output to one service and reject it
/// for all of the other functions installed on the same heap.
#[test]
fn native_api_is_binding_specific() {
    let host = Services::default();
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    let binding = HostBinding::Function {
        arity: 0,
        service: ExtensionId::new(17),
    };
    let method = run(realm.install(None, "ordinary", binding)).unwrap();
    assert_eq!(
        run(realm.call(method, ValueHandle::Undefined, &[])).unwrap(),
        ValueHandle::Boolean(true)
    );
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
        service: ExtensionId::new(NATIVE + 9),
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
            service: ExtensionId::new(NATIVE + service),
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
        service: ExtensionId::new(NATIVE + 11),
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
