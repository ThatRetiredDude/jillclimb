//! Host roots outlive collection and never authorize recycled slots.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::sync::Mutex;

use jillclimb::{
    CompileOptions, ExecutionError, ExtensionHost, ExtensionId, Fault, Host, HostBinding,
    HostBuiltin, HostDispatch, HostInput, HostResult, Immediate, Policy, Realm, Resource, RootKey,
    Value, ValueHandle, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

const REQUEST: ExtensionId = ExtensionId::new(2);

#[derive(Default)]
struct Bridge {
    argument: Mutex<Option<RootKey>>,
    requests: Mutex<Vec<jillclimb::PromiseKeys>>,
    abandon: bool,
    serialize: bool,
}

impl Host for Bridge {
    type Error = TryReserveError;
    fn cancelled(&self) -> bool {
        false
    }
}

jillclimb_host::implement_storage!(Bridge);

impl ExtensionHost for Bridge {
    const OWNERS: Option<&'static jillclimb::ExtensionOwners> = {
        static OWNERS: jillclimb::ExtensionOwners = jillclimb::ExtensionOwners::new();
        Some(&OWNERS)
    };

    async fn extension(
        request: HostDispatch<'_, Self>,
    ) -> Result<Option<HostResult<'_, Self>>, Self::Error> {
        let (host, service, mut call) = request.into_parts();
        if service == REQUEST {
            if host.serialize {
                match call.resumed() {
                    None => {
                        let input = HostInput::Immediate(Immediate::Null);
                        let reply = call
                            .call_builtin(HostBuiltin::JsonStringify, input, 0, input)
                            .unwrap();
                        return Ok(Some(reply));
                    }
                    Some((resume, Ok(Value::String(_)))) => {
                        assert_eq!(resume.step, 0);
                        let reply = call
                            .call_builtin(
                                HostBuiltin::JsonParse,
                                HostInput::Completion,
                                1,
                                HostInput::ResumeState,
                            )
                            .unwrap();
                        return Ok(Some(reply));
                    }
                    Some((resume, Ok(value))) => {
                        assert_eq!(resume.step, 1);
                        assert_eq!(value, Value::Null);
                        assert_eq!(resume.state, value);
                    }
                    Some((_, Err(_))) => return Ok(call.forward_completion()),
                }
            }
            let pending = call.pending_promise().await.unwrap();
            if host.abandon {
                return Ok(Some(HostResult::Forward(pending.abandon())));
            }
            let (reply, keys) = pending.persist().unwrap();
            let mut requests = host.requests.lock().unwrap();
            requests.push(keys);
            // Simulate an adapter replacing only the first success during cleanup.
            if requests.len() == 1 {
                return Ok(Some(HostResult::Return(Immediate::Undefined)));
            }
            return Ok(Some(HostResult::Forward(reply)));
        }
        if let Some(Value::Null) = call.arguments().first() {
            let key = host.argument.lock().unwrap().unwrap();
            let released = match call.release(key) {
                Ok(()) => true,
                Err(Fault::InvalidState) => false,
                Err(error) => panic!("{error:?}"),
            };
            return Ok(Some(HostResult::Return(Immediate::Boolean(released))));
        }
        if call.arguments().is_empty() {
            return Ok(Some(
                call.return_root(host.argument.lock().unwrap().unwrap())
                    .unwrap(),
            ));
        }
        *host.argument.lock().unwrap() = Some(call.persist(HostInput::Argument(0)).unwrap());
        Ok(Some(HostResult::Return(Immediate::Undefined)))
    }
}

/// Cancellation consumes one local reservation. A foreign cancellation
/// with the same number cannot revoke the imported or owned callback.
#[test]
fn cancel_retained_callback() {
    let host = Bridge::default();
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    let service = ExtensionId::new(1);
    let method =
        run(realm.install(None, "host", HostBinding::Function { arity: 1, service })).unwrap();
    let method = realm.retain_object(method).unwrap();
    let program = run(compile(
        &Local,
        include_str!("handles_cases/cancel_retained_callback.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    let key = host.argument.lock().unwrap().unwrap();
    let mut out = Output::new(Encoding::Fixed);
    let checkpoint = realm.snapshot(&mut out).unwrap();
    let copy = run(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();
    let saved = copy
        .restored_object(checkpoint.object(method.key()).unwrap())
        .unwrap();
    copy.bind_function(copy.object_handle(&saved).unwrap(), Some(service))
        .unwrap();
    let cancel = || {
        run(copy.call_object(&saved, ValueHandle::Undefined, &[ValueHandle::Null]))
            .unwrap()
            .raw()
    };
    // Reject the issuer's key both before import and after local transfer.
    assert_eq!(cancel(), Value::Boolean(false));
    let imported = copy
        .restored_value(checkpoint.object(key).unwrap())
        .unwrap();
    let local = copy.persist(imported.try_clone().unwrap()).unwrap();
    assert_eq!(copy.persist(imported).unwrap(), local);
    assert_eq!(key.id(), local.id());
    assert_ne!(key, local);
    assert_eq!(cancel(), Value::Boolean(false));
    *host.argument.lock().unwrap() = Some(local);
    assert_eq!(cancel(), Value::Boolean(true));
    for (instance, key) in [(&realm, key), (&copy, local)] {
        *host.argument.lock().unwrap() = Some(key);
        let callback = instance.claim(key).unwrap();
        assert_eq!(
            run(instance.call_owned(&callback, None, &[]))
                .unwrap()
                .get()
                .unwrap(),
            Value::Number(42.0)
        );
        drop(callback);
        assert!(matches!(
            instance.claim(key),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
        let mut next = Output::new(Encoding::Fixed);
        assert!(instance.snapshot(&mut next).unwrap().bytes() < checkpoint.bytes());
    }
}

/// Moving the only remaining clone preserves its callable identity. Once
/// released, its saved identity cannot authorize a later allocation.
#[test]
fn owned_clone_and_reuse() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let program = run(compile(
        &Local,
        include_str!("handles_cases/owned_clone_and_reuse.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let handle = run(realm.execute_owned_object(&program)).unwrap().unwrap();
    let retained = handle.try_clone().unwrap();
    let temporary = realm.object_handle(&handle).unwrap();
    let before = handle.get().unwrap();
    drop(handle);
    let fuel = realm.used(Resource::Fuel).unwrap();
    let mut out = Output::new(Encoding::Varint);
    let checkpoint = realm.snapshot(&mut out).unwrap();
    assert_eq!(fuel, checkpoint.budget().used(Resource::Fuel));
    assert_ne!(before, retained.get().unwrap());
    assert!(matches!(
        realm.retain_object(temporary),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    let copy = run(Realm::restore(
        &Local,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();
    let imported = copy
        .restored_object(checkpoint.object(retained.key()).unwrap())
        .unwrap();
    for (instance, handle) in [(&realm, retained), (&copy, imported)] {
        assert_eq!(
            run(instance.call(
                instance.object_handle(&handle).unwrap(),
                ValueHandle::Undefined,
                &[ValueHandle::Number(41.0)]
            ))
            .unwrap()
            .raw(),
            Value::Number(42.0)
        );
        let saved = handle.key();
        drop(handle);
        let mut next = Output::new(Encoding::Varint);
        assert!(instance.snapshot(&mut next).unwrap().bytes() < checkpoint.bytes());
        let later = run(instance.execute_owned_object(&program))
            .unwrap()
            .unwrap();
        assert_ne!(later.key(), saved);
        assert!(matches!(
            instance.claim(saved),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
    }
}

/// Thrown values are owned even when the guest has no reference to them.
#[test]
fn retained_exception() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let program = run(compile(
        &Local,
        include_str!("handles_cases/retained_exception.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let Err(ExecutionError::Exception(value)) = run(realm.execute_owned(&program)) else {
        panic!("expected exception")
    };
    let mut out = Output::new(Encoding::Varint);
    let checkpoint = run(realm.wait_snapshot(&mut out)).unwrap();
    let copy = run(Realm::restore(
        &Local,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();
    let restored = copy
        .restored_value(checkpoint.object(realm.root_key(&value).unwrap()).unwrap())
        .unwrap();
    for (instance, handle) in [(&realm, value), (&copy, restored)] {
        let ValueHandle::String(id) = instance.value_handle(&handle).unwrap() else {
            panic!("expected string")
        };
        assert_eq!(
            instance.with_string(id, String::from_utf16_lossy).unwrap(),
            "held by host"
        );
    }
}

/// The callback retains a temporary argument without reentering the realm.
#[test]
fn argument_across_calls() {
    let host = Bridge::default();
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    let service = ExtensionId::new(1);
    let method =
        run(realm.install(None, "host", HostBinding::Function { arity: 1, service })).unwrap();
    let method = realm.retain_object(method).unwrap();
    let script = |src: &str| run(compile(&Local, src, CompileOptions::default(), &policy)).unwrap();
    run(realm.execute(&script(include_str!("handles_cases/argument_setup.js")))).unwrap();
    let mut out = Output::new(Encoding::Varint);
    let checkpoint = realm.snapshot(&mut out).unwrap();
    let copy = run(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();
    let saved = copy
        .restored_object(checkpoint.object(method.key()).unwrap())
        .unwrap();
    copy.bind_function(copy.object_handle(&saved).unwrap(), Some(service))
        .unwrap();
    let argument = host.argument.lock().unwrap().unwrap();
    let copied = copy
        .restored_object(checkpoint.object(argument).unwrap())
        .unwrap();
    for (instance, key) in [(&realm, argument), (&copy, copied.key())] {
        *host.argument.lock().unwrap() = Some(key);
        assert_eq!(
            run(instance.execute(&script(include_str!("handles_cases/argument_check.js"))))
                .unwrap(),
            Value::Number(42.0)
        );
    }
    drop(realm.claim(argument).unwrap());
}

/// Independent transfers of the same value survive one another's release.
#[test]
fn duplicate_transfers() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let program = run(compile(
        &Local,
        include_str!("handles_cases/duplicate_transfers.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let handle = run(realm.execute_owned(&program)).unwrap();
    let key = realm.persist(handle.try_clone().unwrap()).unwrap();
    assert_eq!(key, realm.persist(handle).unwrap());
    let mut out = Output::new(Encoding::Varint);
    let checkpoint = realm.snapshot(&mut out).unwrap();
    let copy = run(Realm::restore(
        &Local,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();
    assert!(matches!(
        copy.claim(key),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    let transferred = copy
        .restored_value(checkpoint.object(key).unwrap())
        .unwrap();
    // Use the checkpoint to claim both copies before local transfer.
    let second = copy
        .restored_value(checkpoint.object(key).unwrap())
        .unwrap();
    let local = copy.persist(second).unwrap();
    assert_eq!(local, copy.root_key(&transferred).unwrap());
    for (instance, key, first) in [
        (&realm, key, realm.claim(key).unwrap()),
        (&copy, local, transferred),
    ] {
        drop(first);
        instance
            .snapshot(&mut Output::new(Encoding::Fixed))
            .unwrap();
        drop(instance.claim(key).unwrap());
        assert!(matches!(
            instance.claim(key),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
    }
}

/// Calls resolve all inputs under one lease. A colliding ID from another
/// realm must fail even when the same script constructed both inputs.
#[test]
fn owned_call() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let other = Realm::new(&Local, &policy);
    let program = run(compile(
        &Local,
        include_str!("handles_cases/owned_call.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let f = run(realm.execute_owned(&program)).unwrap();
    let foreign = run(other.execute_owned(&program)).unwrap();
    assert!(matches!(
        run(realm.call_owned(&f, None, &[&foreign])),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    realm.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
    assert_eq!(run(realm.call_owned(&f, Some(&f), &[&f])).unwrap(), f);
    let Err(ExecutionError::Exception(thrown)) = run(realm.call_owned(&f, None, &[&f])) else {
        panic!("expected exception")
    };
    assert_eq!(thrown, f);
}

/// A surviving object cannot pin deleted properties, distinct interned
/// strings or cycles allocated in earlier turns. Both sizes level off.
#[test]
fn repeated_snapshots_bound_storage() {
    let policy = Policy::permissive();
    let realm = Realm::new(&Local, &policy);
    let script = |src: &str| run(compile(&Local, src, CompileOptions::default(), &policy)).unwrap();
    run(realm.execute(&script(include_str!(
        "handles_cases/repeated_snapshots_setup.js"
    ))))
    .unwrap();
    let churn = script(include_str!("handles_cases/repeated_snapshots_churn.js"));
    let mut size = None;
    for _ in 0..24 {
        drop(run(realm.execute_owned(&churn)).unwrap());
        let fuel = realm.used(Resource::Fuel).unwrap();
        let mut data = Output::new(Encoding::Fixed);
        let checkpoint = realm.snapshot(&mut data).unwrap();
        assert_eq!(checkpoint.budget().used(Resource::Fuel), fuel);
        let present = (
            data.bytes().len(),
            realm.used(Resource::MemoryBytes).unwrap(),
        );
        assert_eq!(*size.get_or_insert(present), present);
    }
    assert_eq!(
        run(realm.execute(&script(include_str!(
            "handles_cases/repeated_snapshots_check.js"
        ))))
        .unwrap(),
        Value::Boolean(true)
    );
}

/// A codec error after compaction leaves the original realm usable. A
/// completed collection is visible even when no checkpoint was published.
#[test]
fn writer_failure_keeps_handles_live() {
    struct Refused;
    impl jillclimb::SnapshotWriter for Refused {
        type Error = std::io::Error;
        fn write(&mut self, _: jillclimb::Atom) -> Result<(), Self::Error> {
            Err(std::io::Error::other("refused"))
        }
    }
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let code = run(compile(
        &Local,
        include_str!("handles_cases/writer_failure_keeps_handles_live.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let f = run(realm.execute_owned(&code)).unwrap();
    let old = f.get().unwrap();
    assert!(matches!(
        realm.snapshot(&mut Refused),
        Err(jillclimb::SnapshotError::Codec(_))
    ));
    assert_ne!(old, f.get().unwrap());
    assert_eq!(
        run(realm.call_owned(&f, None, &[])).unwrap().get().unwrap(),
        Value::Number(42.0)
    );
}

/// Once consumed, a saved rebind grant cannot claim a new local transfer.
#[test]
fn consumed_checkpoint() {
    let policy = Policy::default();
    let host = Bridge::default();
    let source = Realm::new(&host, &policy);
    let service = ExtensionId::new(1);
    let binding = HostBinding::Function { arity: 1, service };
    let id = run(source.install(None, "host", binding)).unwrap();
    let root = source.retain_object(id).unwrap();
    let key = root.try_clone().unwrap().persist().unwrap();
    let mut out = Output::new(Encoding::Varint);
    let checkpoint = source.snapshot(&mut out).unwrap();
    let saved = checkpoint.object(key).unwrap();
    let copy = run(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();

    // Both origins survive collection. The next image combines them.
    let first = copy.restored_object(saved).unwrap();
    assert!(matches!(
        copy.claim(first.key()),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    let live = first.persist().unwrap();
    let mut mixed = Output::new(Encoding::Fixed);
    let combined = copy.snapshot(&mut mixed).unwrap();
    drop(copy.restored_object(saved).unwrap());
    assert!(matches!(
        copy.claim_restored_function(saved, service, || Ok(())),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    assert!(matches!(
        copy.restored_value(saved),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
    let local = copy.claim_object(live).unwrap();
    copy.bind_function(copy.object_handle(&local).unwrap(), Some(service))
        .unwrap();

    // A fresh restore can rebind and claim its independent alias.
    let fresh = run(Realm::restore(
        &host,
        &policy,
        &combined,
        &mut mixed.input(),
    ))
    .unwrap();
    let both = combined.object(live).unwrap();
    fresh
        .claim_restored_function(both, service, || Ok(()))
        .unwrap();
    drop(fresh.restored_object(both).unwrap());
    assert!(matches!(
        fresh.restored_value(both),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
}

/// Independent requests survive compaction and restore. Only local functions
/// can settle them, even after the service is revoked.
#[test]
fn pending_requests() {
    check_requests(false);
}

/// A binding can return a promise after nested built-ins, without gaining
/// native access. Exercise the same ownership checks through compaction.
#[test]
fn pending_after_json() {
    check_requests(true);
}

fn check_requests(serialize: bool) {
    let host = Bridge {
        serialize,
        ..Bridge::default()
    };
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    let method = run(realm.install(
        None,
        "request",
        HostBinding::Function {
            arity: 0,
            service: REQUEST,
        },
    ))
    .unwrap();
    let method = realm.retain_object(method).unwrap();
    let script = |src: &str| run(compile(&Local, src, CompileOptions::default(), &policy)).unwrap();
    let thenable =
        run(realm.execute_owned(&script(include_str!("handles_cases/requests.js")))).unwrap();
    let requests = std::mem::take(&mut *host.requests.lock().unwrap());
    let [first, second] = requests.as_slice() else {
        panic!("expected two requests")
    };
    assert!(!realm.has_ready_job().unwrap());
    realm
        .bind_function(realm.object_handle(&method).unwrap(), None)
        .unwrap();
    let mut out = Output::new(Encoding::Varint);
    let checkpoint = realm.snapshot(&mut out).unwrap();
    let copy = run(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();
    let restored = copy
        .restored_value(
            checkpoint
                .object(realm.root_key(&thenable).unwrap())
                .unwrap(),
        )
        .unwrap();
    let keys = [
        first.resolve(),
        first.reject(),
        second.resolve(),
        second.reject(),
    ];
    let original = keys.map(|key| realm.claim(key).unwrap());
    let imported = keys.map(|key| {
        assert!(matches!(
            copy.claim(key),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
        copy.restored_value(checkpoint.object(key).unwrap())
            .unwrap()
    });
    let check = script(include_str!("handles_cases/requests_check.js"));
    for (instance, other, value, functions) in [
        (&realm, &copy, thenable, original),
        (&copy, &realm, restored, imported),
    ] {
        let [unused, reject_first, resolve, reject] = functions;
        assert!(matches!(
            run(other.call_owned(&resolve, None, &[])),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
        run(instance.call_owned(&resolve, None, &[&value])).unwrap();
        // Capture after the eager then getter, before any jobs run. A
        // duplicate settlement on restore must not repeat the getter or
        // enqueue another adoption of the same thenable.
        let mut out = Output::new(Encoding::Varint);
        let pending = instance.snapshot(&mut out).unwrap();
        let fork = run(Realm::restore(&host, &policy, &pending, &mut out.input())).unwrap();
        let [reason, again, refuse, finish] =
            [&value, &resolve, &reject, &reject_first].map(|held| {
                let saved = pending.object(instance.root_key(held).unwrap()).unwrap();
                fork.restored_value(saved).unwrap()
            });
        assert!(fork.has_ready_job().unwrap());
        run(fork.call_owned(&again, None, &[&reason])).unwrap();
        run(fork.call_owned(&refuse, None, &[])).unwrap();
        while run(fork.run_next_job()).unwrap() {}
        run(fork.call_owned(&finish, None, &[&reason])).unwrap();
        while run(fork.run_next_job()).unwrap() {}
        assert_eq!(run(fork.execute(&check)).unwrap(), Value::Boolean(true));
        run(instance.call_owned(&reject, None, &[])).unwrap();
        assert!(instance.has_ready_job().unwrap());
        while run(instance.run_next_job()).unwrap() {}
        drop(unused);
        run(instance.call_owned(&reject_first, None, &[&value])).unwrap();
        while run(instance.run_next_job()).unwrap() {}
        assert_eq!(run(instance.execute(&check)).unwrap(), Value::Boolean(true));
    }

    assert!(matches!(
        run(realm.call_object(&method, ValueHandle::Undefined, &[])),
        Err(ExecutionError::Fault(Fault::MissingCapability(
            jillclimb::Capability::Extension
        )))
    ));
    assert!(host.requests.lock().unwrap().is_empty());
}

/// Releasing both functions still returns an intrinsic promise. Registered
/// reactions stay dormant across collection and restore.
#[test]
fn abandoned_requests() {
    let host = Bridge {
        abandon: true,
        ..Bridge::default()
    };
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    run(realm.install(
        None,
        "request",
        HostBinding::Function {
            arity: 0,
            service: REQUEST,
        },
    ))
    .unwrap();
    let program = run(compile(
        &Local,
        include_str!("handles_cases/requests.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    run(realm.execute(&program)).unwrap();
    assert!(host.requests.lock().unwrap().is_empty());
    let mut out = Output::new(Encoding::Varint);
    let checkpoint = realm.snapshot(&mut out).unwrap();
    let copy = run(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();
    for instance in [&realm, &copy] {
        assert!(!instance.has_ready_job().unwrap());
        assert!(!instance.has_unhandled_rejection().unwrap());
    }
}
