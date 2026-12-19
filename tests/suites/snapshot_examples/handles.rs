//! Host roots outlive collection and never authorize recycled slots.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::sync::Mutex;

use jillclimb::{
    CompileOptions, ExecutionError, ExtensionHost, ExtensionId, Fault, HandleId, Host, HostBinding,
    HostCall, HostResult, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

const REQUEST: ExtensionId = ExtensionId::new(2);

#[derive(Default)]
struct Bridge {
    argument: Mutex<Option<HandleId>>,
    requests: Mutex<Vec<(HandleId, HandleId)>>,
}

impl Host for Bridge {
    type Error = TryReserveError;
    fn cancelled(&self) -> bool {
        false
    }
}

jillclimb_host::implement_storage!(Bridge);

impl ExtensionHost for Bridge {
    async fn extension(
        &self,
        service: ExtensionId,
        mut call: HostCall<'_, Self>,
    ) -> Result<Option<HostResult>, Self::Error> {
        let result = if service == REQUEST {
            let pending = call.pending_promise().await.unwrap();
            let pair = (
                pending.resolve.persist().unwrap(),
                pending.reject.persist().unwrap(),
            );
            self.requests.lock().unwrap().push(pair);
            Value::Object(pending.promise)
        } else if let Some(Value::Null) = call.arguments().first() {
            let id = self.argument.lock().unwrap().unwrap();
            Value::Boolean(match call.release(id) {
                Ok(()) => true,
                Err(Fault::InvalidState) => false,
                Err(error) => panic!("{error:?}"),
            })
        } else if let Some(&v) = call.arguments().first() {
            *self.argument.lock().unwrap() = Some(call.retain(v).unwrap().persist().unwrap());
            Value::Undefined
        } else {
            call.resolve(self.argument.lock().unwrap().unwrap())
                .unwrap()
        };
        Ok(Some(HostResult::Return(result)))
    }
}

/// Cancellation consumes one reservation. The other survives collection and
/// restore, and releasing its ID after claim cannot revoke the owned callback.
#[test]
fn cancel_retained_callback() {
    let host = Bridge::default();
    let policy = Policy::default();
    let realm = Realm::new(&host, &policy);
    let service = ExtensionId::new(1);
    let method =
        run(realm.install(None, "host", HostBinding::Function { arity: 1, service })).unwrap();
    let program = run(compile(
        &Local,
        include_str!("handles_cases/cancel_retained_callback.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    let id = host.argument.lock().unwrap().unwrap();
    let mut out = Output::new(Encoding::Fixed);
    let checkpoint = realm.snapshot(&mut out).unwrap();
    let copy = run(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();
    let saved = copy.trusted_restored_object(method.id()).unwrap();
    copy.bind_function(&saved, Some(service)).unwrap();
    for instance in [&realm, &copy] {
        let callback = instance.claim(id).unwrap();
        assert_eq!(
            run(instance.call_owned(&callback, None, &[]))
                .unwrap()
                .get()
                .unwrap(),
            Value::Number(42.0)
        );
        drop(callback);
        assert!(matches!(
            instance.claim(id),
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
    let handle = run(realm.execute_object(&program)).unwrap().unwrap();
    let retained = handle.try_clone().unwrap();
    let saved = handle.id();
    let before = handle.get().unwrap();
    drop(handle);
    let fuel = realm.used(Resource::Fuel).unwrap();
    let mut out = Output::new(Encoding::Varint);
    let checkpoint = realm.snapshot(&mut out).unwrap();
    assert_eq!(fuel, checkpoint.budget().used(Resource::Fuel));
    assert_ne!(before, retained.get().unwrap());
    let copy = run(Realm::restore(
        &Local,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();
    let imported = copy.trusted_restored_object(saved).unwrap();
    for (instance, handle) in [(&realm, retained), (&copy, imported)] {
        assert_eq!(
            run(instance.call_object(&handle, Value::Undefined, &[Value::Number(41.0)])).unwrap(),
            Value::Number(42.0)
        );
        drop(handle);
        let mut next = Output::new(Encoding::Varint);
        assert!(instance.snapshot(&mut next).unwrap().bytes() < checkpoint.bytes());
        let later = run(instance.execute_object(&program)).unwrap().unwrap();
        assert_ne!(later.id(), saved);
        assert!(matches!(
            instance.trusted_restored_object(saved),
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
    let restored = copy.claim(value.id()).unwrap();
    for (instance, handle) in [(&realm, value), (&copy, restored)] {
        let Value::String(id) = handle.get().unwrap() else {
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
    let saved = copy.trusted_restored_object(method.id()).unwrap();
    copy.bind_function(&saved, Some(service)).unwrap();
    for instance in [&realm, &copy] {
        assert_eq!(
            run(instance.execute(&script(include_str!("handles_cases/argument_check.js"))))
                .unwrap(),
            Value::Number(42.0)
        );
        drop(
            instance
                .claim(host.argument.lock().unwrap().unwrap())
                .unwrap(),
        );
    }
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
    let key = handle.try_clone().unwrap().persist().unwrap();
    assert_eq!(key, handle.persist().unwrap());
    let mut out = Output::new(Encoding::Varint);
    let checkpoint = realm.snapshot(&mut out).unwrap();
    let copy = run(Realm::restore(
        &Local,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();
    for instance in [&realm, &copy] {
        drop(instance.claim(key).unwrap());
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

/// Independent requests survive compaction and restore. Only local functions
/// can settle them, even after the service is revoked.
#[test]
fn pending_requests() {
    let host = Bridge::default();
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
    let script = |src: &str| run(compile(&Local, src, CompileOptions::default(), &policy)).unwrap();
    let thenable =
        run(realm.execute_owned(&script(include_str!("handles_cases/requests.js")))).unwrap();
    let requests = std::mem::take(&mut *host.requests.lock().unwrap());
    let [first, second] = requests.as_slice() else {
        panic!("expected two requests")
    };
    assert!(!realm.has_ready_job().unwrap());
    realm.bind_function(&method, None).unwrap();
    let mut out = Output::new(Encoding::Varint);
    let checkpoint = realm.snapshot(&mut out).unwrap();
    let copy = run(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();
    let restored = copy.claim(thenable.id()).unwrap();
    let check = script(include_str!("handles_cases/requests_check.js"));
    for (instance, other, value) in [(&realm, &copy, thenable), (&copy, &realm, restored)] {
        let resolve = instance.claim(second.0).unwrap();
        let reject = instance.claim(second.1).unwrap();
        assert!(matches!(
            run(other.call_owned(&resolve, None, &[])),
            Err(ExecutionError::Fault(Fault::InvalidState))
        ));
        run(instance.call_owned(&resolve, None, &[&value])).unwrap();
        run(instance.call_owned(&reject, None, &[])).unwrap();
        assert!(instance.has_ready_job().unwrap());
        while run(instance.run_next_job()).unwrap() {}
        drop(instance.claim(first.0).unwrap());
        let reject = instance.claim(first.1).unwrap();
        run(instance.call_owned(&reject, None, &[&value])).unwrap();
        while run(instance.run_next_job()).unwrap() {}
        assert_eq!(run(instance.execute(&check)).unwrap(), Value::Boolean(true));
    }

    assert!(matches!(
        run(realm.call_object(&method, Value::Undefined, &[])),
        Err(ExecutionError::Fault(Fault::MissingCapability(
            jillclimb::Capability::Extension
        )))
    ));
    assert!(host.requests.lock().unwrap().is_empty());
}
