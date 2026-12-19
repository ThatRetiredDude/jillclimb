//! Explicit host capability rebinding at an idle checkpoint.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::{HashMap, TryReserveError};
use std::sync::Mutex;

use jillclimb::{
    Capability, CompileOptions, ExecutionError, ExtensionHost, ExtensionId, Fault, Host,
    HostBinding, HostDispatch, HostFunctionKey, HostResult, Policy, Realm, Resource, SnapshotError,
    Value, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Input, Output};

/// Local service and effect log. Both belong to the embedder.
struct Recorder {
    service: ExtensionId,
    digits: Mutex<f64>,
}

impl Host for Recorder {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }
}

jillclimb_host::implement_storage!(Recorder);

impl ExtensionHost for Recorder {
    async fn extension(
        request: HostDispatch<'_, Self>,
    ) -> Result<Option<HostResult<'_, Self>>, Self::Error> {
        let (host, service, call) = request.into_parts();
        if service != host.service {
            return Ok(None);
        }
        let [Value::Number(n)] = call.arguments() else {
            return Ok(Some(HostResult::Throw(jillclimb::Immediate::Null)));
        };
        let mut digits = host.digits.lock().unwrap();
        *digits = 10.0 * *digits + n;
        Ok(Some(HostResult::Return(jillclimb::Immediate::Number(
            n + 1.0,
        ))))
    }
}

/// A saved callback remains unbound even on the original host. A new
/// explicit grant restores its effect through aliases, a closure and two jobs.
#[test]
fn rebind_saved_callbacks() {
    check_rebinding(include_str!("rebind_cases/rebind_saved_callbacks.js"), 0);
}

/// Capturing a host function before a yield never captures its grant.
/// Resumption without rebinding must fail outside the guest handler.
#[test]
fn rebind_parked_callback() {
    check_rebinding(include_str!("rebind_cases/rebind_parked_callback.js"), 1);
}

/// Clearing the global does not clear a parked alias. The first resumed
/// job still requires a new grant, even inside a guest exception handler.
#[test]
fn rebind_awaited_callback() {
    for body in [
        include_str!("rebind_cases/rebind_awaited_callback.js"),
        include_str!("rebind_cases/rebind_awaited_callback_2.js"),
        include_str!("rebind_cases/rebind_awaited_callback_3.js"),
    ] {
        let source = format!(
            include_str!("rebind_cases/rebind_awaited_callback.js.in"),
            body = body
        );
        check_rebinding(&source, 1);
    }
}

fn check_rebinding(source: &str, parked: usize) {
    for policy in [Policy::default(), Policy::permissive()] {
        let setup = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let old = Recorder {
                service: ExtensionId::new(99),
                digits: Mutex::new(0.0),
            };
            let original = Realm::new(&old, &policy);
            let method = HostBinding::Function {
                arity: 1,
                service: old.service,
            };
            // Retain this authorized identity separately from the guest stream.
            let id = run(original.install(None, "record", method)).unwrap();
            let id = original.retain_object(id).unwrap();
            assert_eq!(
                run(original.execute(&setup)).unwrap(),
                Value::Object(original.object_handle(&id).unwrap().id())
            );
            let mut saved = Output::new(encoding);
            let checkpoint = original.snapshot(&mut saved).unwrap();
            assert_eq!(checkpoint.budget().used(Resource::Frames), parked);

            let denied = run(Realm::restore(
                &old,
                &policy,
                &checkpoint,
                &mut saved.input(),
            ))
            .unwrap();
            assert!(matches!(
                run(denied.run_next_job()),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::Extension
                )))
            ));
            assert_eq!(*old.digits.lock().unwrap(), 0.0);

            let new = Recorder {
                service: ExtensionId::new(7),
                digits: Mutex::new(0.0),
            };
            let resumed = run(Realm::restore(
                &new,
                &policy,
                &checkpoint,
                &mut saved.input(),
            ))
            .unwrap();
            let restored_id = resumed
                .restored_object(checkpoint.object(id.key()).unwrap())
                .unwrap();
            for (realm, service, id) in [(&original, &old, id), (&resumed, &new, restored_id)] {
                realm
                    .bind_function(realm.object_handle(&id).unwrap(), Some(service.service))
                    .unwrap();
                assert!(run(realm.run_next_job()).unwrap());
                assert_eq!(*service.digits.lock().unwrap(), 3.0);
                assert!(run(realm.run_next_job()).unwrap());
                assert_eq!(*service.digits.lock().unwrap(), 34.0);
                assert!(!run(realm.run_next_job()).unwrap());
            }
            let mut expected = Output::new(encoding);
            let before = original.snapshot(&mut expected).unwrap();
            let mut actual = Output::new(encoding);
            let after = resumed.snapshot(&mut actual).unwrap();
            assert_eq!(actual.bytes(), expected.bytes());
            for &resource in Resource::ALL {
                assert_eq!(
                    after.budget().used(resource),
                    before.budget().used(resource)
                );
            }
        }
    }
}

/// Both encodings preserve the web object's internal slot and aliases,
/// while dropping the right to invoke its host service.
#[test]
fn rebind_web_callable() {
    let policy = Policy::default();
    let compile_script =
        |text: &str| run(compile(&Local, text, CompileOptions::default(), &policy)).unwrap();
    let init = compile_script(include_str!("rebind_cases/rebind_web_callable.js"));
    let shape = compile_script(include_str!("rebind_cases/rebind_web_callable_2.js"));
    let call = compile_script(include_str!("rebind_cases/rebind_web_callable_3.js"));
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let host = Recorder {
            service: ExtensionId::new(3),
            digits: Mutex::new(0.0),
        };
        let original = Realm::new(&host, &policy);
        let binding = HostBinding::HtmlDda {
            service: host.service,
        };
        let id = run(original.install(None, "legacy", binding)).unwrap();
        let id = original.retain_object(id).unwrap();
        run(original.execute(&init)).unwrap();
        let mut saved = Output::new(encoding);
        let checkpoint = original.snapshot(&mut saved).unwrap();
        let restore = || {
            run(Realm::restore(
                &host,
                &policy,
                &checkpoint,
                &mut saved.input(),
            ))
            .unwrap()
        };
        let denied = restore();
        assert_eq!(run(denied.execute(&shape)).unwrap(), Value::Boolean(true));
        assert!(matches!(
            run(denied.execute(&call)),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::Extension
            )))
        ));
        assert_eq!(*host.digits.lock().unwrap(), 0.0);
        let resumed = restore();
        let id = resumed
            .restored_object(checkpoint.object(id.key()).unwrap())
            .unwrap();
        resumed
            .bind_function(resumed.object_handle(&id).unwrap(), Some(host.service))
            .unwrap();
        for realm in [&original, &resumed] {
            assert_eq!(run(realm.execute(&shape)).unwrap(), Value::Boolean(true));
            assert_eq!(run(realm.execute(&call)).unwrap(), Value::Number(5.0));
        }
        assert_eq!(*host.digits.lock().unwrap(), 44.0);
    }
}

/// Weak identities, a live iterator and registry cleanup retain the same
/// guest callable across restore. None can carry the service grant.
#[test]
fn collection_capabilities() {
    for policy in [Policy::default(), Policy::permissive()] {
        let script =
            |text: &str| run(compile(&Local, text, CompileOptions::default(), &policy)).unwrap();
        let setup = script(include_str!("rebind_cases/collection_capabilities.js"));
        let check = script(include_str!("rebind_cases/collection_capabilities_2.js"));
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let host = Recorder {
                service: ExtensionId::new(76),
                digits: Mutex::new(0.0),
            };
            let realm = Realm::new(&host, &policy);
            let id = run(realm.install(
                None,
                "record",
                HostBinding::HtmlDda {
                    service: host.service,
                },
            ))
            .unwrap();
            let id = realm.retain_object(id).unwrap();
            run(realm.execute(&setup)).unwrap();
            let mut saved = Output::new(encoding);
            let cp = realm.snapshot(&mut saved).unwrap();
            let restore = || run(Realm::restore(&host, &policy, &cp, &mut saved.input())).unwrap();
            let unbound = restore();
            assert_eq!(run(unbound.execute(&check)).unwrap(), Value::Boolean(true));
            assert!(matches!(
                run(unbound.run_next_job()),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::Extension
                )))
            ));
            assert_eq!(*host.digits.lock().unwrap(), 0.0);
            let resumed = restore();
            let id = resumed
                .restored_object(cp.object(id.key()).unwrap())
                .unwrap();
            resumed
                .bind_function(resumed.object_handle(&id).unwrap(), Some(host.service))
                .unwrap();
            for inst in [&realm, &resumed] {
                assert_eq!(run(inst.execute(&check)).unwrap(), Value::Boolean(true));
                assert!(run(inst.run_next_job()).unwrap());
                assert!(!run(inst.run_next_job()).unwrap());
            }
            assert_eq!(*host.digits.lock().unwrap(), 44.0);
        }
    }
}

/// A captured iterator method and bound target remain aliases across restore.
/// Changing the source property never grants the lost host authority.
#[test]
fn rebind_wrapped_iterator() {
    check_rebinding(include_str!("rebind_cases/rebind_wrapped_iterator.js"), 0);
}

/// The keys follow the original callables through a denied restore, a
/// second snapshot and two jobs. Guest property edits can't transfer a key.
#[test]
fn rebind_by_key() {
    const RECORD: HostFunctionKey = HostFunctionKey(0);
    const OTHER: HostFunctionKey = HostFunctionKey(u64::MAX);
    let policy = Policy::default();
    let script =
        |source: &str| run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let setup = script(include_str!("rebind_cases/keyed_callbacks.js"));
    let denied_call = script(include_str!("rebind_cases/keyed_denied.js"));
    let old = Recorder {
        service: ExtensionId::new(8),
        digits: Mutex::new(0.0),
    };
    let realm = Realm::new(&old, &policy);
    for (name, key) in [("record", RECORD), ("other", OTHER)] {
        run(realm.install(
            None,
            name,
            HostBinding::KeyedFunction {
                arity: 1,
                service: old.service,
                key,
            },
        ))
        .unwrap();
    }
    run(realm.execute(&setup)).unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let mut out = Output::new(encoding);
        let cp = realm.snapshot(&mut out).unwrap();
        let blocked = run(Realm::restore(&old, &policy, &cp, &mut out.input())).unwrap();
        let mut again = Output::new(encoding);
        let second = blocked.snapshot(&mut again).unwrap();
        assert_eq!(out.bytes(), again.bytes());
        assert!(matches!(
            run(blocked.run_next_job()),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::Extension
            )))
        ));
        assert_eq!(*old.digits.lock().unwrap(), 0.0);

        let new = Recorder {
            service: ExtensionId::new(23),
            digits: Mutex::new(0.0),
        };
        let grants = HashMap::from([(RECORD, new.service)]);
        let mut looked_up = Vec::new();
        let resumed = run(Realm::restore_with_functions(
            &new,
            &policy,
            &second,
            &mut again.input(),
            |key| {
                looked_up.push(key);
                Ok(grants.get(&key).copied())
            },
        ))
        .unwrap();
        looked_up.sort_unstable();
        assert_eq!(looked_up, [RECORD, OTHER]);
        assert_eq!(
            resumed.used(Resource::Fuel).unwrap(),
            cp.budget().used(Resource::Fuel)
        );
        assert!(run(resumed.run_next_job()).unwrap());
        assert!(run(resumed.run_next_job()).unwrap());
        assert!(!run(resumed.run_next_job()).unwrap());
        assert!(matches!(
            run(resumed.execute(&denied_call)),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::Extension
            )))
        ));
        assert_eq!(*new.digits.lock().unwrap(), 34.0);
    }
}

/// Only complete, valid snapshots can request a grant. An authorization
/// error rejects the realm and leaves the original snapshot reusable.
#[test]
fn reject_incomplete_authorization() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let service = ExtensionId::new(17);
    let id = run(realm.install(
        None,
        "sum",
        HostBinding::KeyedFunction {
            key: HostFunctionKey(19),
            arity: 2,
            service,
        },
    ))
    .unwrap();
    realm.bind_function(id, None).unwrap();
    let id = realm.retain_object(id).unwrap();
    let mut out = Output::new(Encoding::Fixed);
    let cp = realm.snapshot(&mut out).unwrap();
    let truncated = &out.bytes()[..out.bytes().len() - 1];
    assert!(
        run(Realm::restore_with_functions(
            &Local,
            &policy,
            &cp,
            &mut Input::new(Encoding::Fixed, truncated),
            |_| panic!("resolver ran before validation"),
        ))
        .is_err()
    );
    assert!(matches!(
        run(Realm::restore_with_functions(
            &Local,
            &policy,
            &cp,
            &mut out.input(),
            |_| Err(Vec::<u8>::new().try_reserve(usize::MAX).unwrap_err()),
        )),
        Err(SnapshotError::Fault(Fault::Host(_)))
    ));
    let resumed = run(Realm::restore_with_functions(
        &Local,
        &policy,
        &cp,
        &mut out.input(),
        |key| {
            assert_eq!(key, HostFunctionKey(19));
            Ok(None)
        },
    ))
    .unwrap();
    let id = resumed
        .restored_object(cp.object(id.key()).unwrap())
        .unwrap();
    resumed
        .bind_function(resumed.object_handle(&id).unwrap(), Some(service))
        .unwrap();
    let mut again = Output::new(Encoding::Fixed);
    resumed.snapshot(&mut again).unwrap();
    assert_eq!(out.bytes(), again.bytes());
}

/// Keep a revocation handle available before the host creates a namespace.
/// Reentry fails while the initializer is suspended. Abandoning it retires
/// the partial realm, and a fresh realm can still install and revoke.
#[test]
fn reserve_before_initializer() {
    use std::future::{Future, pending};
    use std::pin::pin;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    use std::task::{Context, Poll, Waker};

    struct Initializer(AtomicUsize);

    impl Host for Initializer {
        type Error = TryReserveError;

        fn cancelled(&self) -> bool {
            false
        }
    }

    jillclimb_host::implement_storage!(Initializer);

    impl ExtensionHost for Initializer {
        fn native_service(&self, service: ExtensionId) -> bool {
            service == ExtensionId::new(1)
        }

        async fn extension(
            request: HostDispatch<'_, Self>,
        ) -> Result<Option<HostResult<'_, Self>>, Self::Error> {
            let (host, _, call) = request.into_parts();
            if host.0.fetch_add(1, Relaxed) == 0 {
                pending::<()>().await;
            }
            let mut call = call.native().unwrap();
            let fresh = call.object(None).await.unwrap();
            Ok(Some(call.finish(jillclimb::NativeResult::Return(
                Value::Object(fresh),
            ))))
        }
    }

    for policy in [Policy::default(), Policy::permissive()] {
        let host = Initializer(AtomicUsize::new(0));
        let binding = HostBinding::Function {
            arity: 0,
            service: ExtensionId::new(1),
        };
        let name = "namespace";
        // An ordinary grant fits, but there is no room for the root.
        let probe = Realm::new(&host, &policy);
        run(probe.install(None, name, binding)).unwrap();
        let bytes = probe.used(Resource::MemoryBytes).unwrap();
        let mut tight = policy.clone();
        tight.set(Resource::MemoryBytes, jillclimb::Limit::Finite(bytes));
        let refused = Realm::new(&host, &tight);
        let mut cx = Context::from_waker(Waker::noop());
        assert!(matches!(
            pin!(refused.install_extension(name, binding)).poll(&mut cx),
            Poll::Ready(Err(ExecutionError::Fault(Fault::Exhausted(
                Resource::MemoryBytes
            ))))
        ));
        assert_eq!(host.0.load(Relaxed), 0);
        assert_eq!(refused.used(Resource::Fuel).unwrap(), 0);
        let ordinary = Realm::new(&host, &tight);
        run(ordinary.install(None, name, binding)).unwrap();
        assert_eq!(ordinary.used(Resource::MemoryBytes).unwrap(), bytes);

        let interrupted = Realm::new(&host, &policy);
        {
            let attempt = pin!(interrupted.install_extension(name, binding));
            assert!(attempt.poll(&mut cx).is_pending());
            assert!(matches!(
                run(interrupted.install_extension(name, binding)),
                Err(ExecutionError::Busy)
            ));
        }
        assert_eq!(host.0.load(Relaxed), 1);
        assert!(matches!(
            interrupted.used(Resource::Fuel),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));

        let fresh = Realm::new(&host, &policy);
        let grant = run(fresh.install_extension(name, binding)).unwrap();
        assert_eq!(host.0.load(Relaxed), 2);
        assert_eq!(fresh.used(Resource::Fuel).unwrap(), 0);
        let checkpoint = fresh.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
        assert!(checkpoint.object(grant.key()).is_some());
        fresh
            .bind_function(fresh.object_handle(&grant).unwrap(), None)
            .unwrap();
    }
}
