//! The JS heap and Wasm store must come from a single authenticated capture.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Realm, Value, compile};
use jillclimb_extension_wasm::{Bridge, Checkpoint, RestoreCatalog, SnapshotError};
use jillclimb_host::{Local, conformance_policy, run};
use jillclimb_snapshot_examples::{Encoding, Output};
use jillclimb_wasm_host::{Reader, Saved, Stream, wat};
use jillclimb_wasm_js_host::{Javascript, SERVICE, Wasm};
use willclimb::{Error, Limit, Limits, Resource};

const MODULE: &str = include_str!("cases/module.wat");

const TABLE_IMPORT: &str = include_str!("cases/table_import.js");

fn capture(host: &Javascript<'_>) -> (Checkpoint, Stream) {
    let mut stream = Stream::default();
    let checkpoint = host
        .bridge
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .snapshot(&mut stream)
        .unwrap();
    (checkpoint, stream)
}

/// Link failures retain no externref keys. Nested imports, collection and
/// restore preserve those keys and grant wrapper brands only to the originals.
#[test]
fn external_import_keys() {
    let bytes = wat(include_str!("cases/external_import_keys.wat"));
    let setup = format!(
        include_str!("cases/external_import_keys.js.in"),
        bytes = bytes
    );
    with_imports(&[&setup], |realm, host| {
        let check = include_str!("cases/external_import_keys.js");
        assert_eq!(script(realm, check), Value::Boolean(true));
        let (_, stream) = capture(host);
        let keys: Vec<_> = stream
            .0
            .iter()
            .filter_map(|record| match record {
                Saved::Value(willclimb::Value::Ref(willclimb::Reference::Extern(key))) => {
                    Some(*key)
                }
                _ => None,
            })
            .collect();
        let pairs = [0, 1, 2, 3, 4, 0];
        assert_eq!(keys, [&[0, 0][..], &pairs, &pairs].concat());
    });
}

/// Failed import reads and failed links consume no callback keys. A successful
/// instance created by a getter keeps its own callback and global across restore.
#[test]
fn failed_imports_leave_nested_callbacks_intact() {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let bytes = wat(include_str!(
        "cases/failed_imports_leave_nested_callbacks_intact.wat"
    ));
    let setup = format!(
        include_str!("cases/failed_imports_leave_nested_callbacks_intact.js.in"),
        bytes = bytes
    );
    let code = run(compile(&Local, &setup, CompileOptions::default(), &policy)).unwrap();
    run(realm.execute(&code)).unwrap();
    let mut output = Output::new(Encoding::Fixed);
    let js_saved = realm.snapshot(&mut output).unwrap();
    let (saved, stream) = capture(&js);
    let keys: Vec<_> = stream
        .0
        .iter()
        .filter_map(|record| match record {
            Saved::Binding(willclimb::Extern::Host(key)) => Some(*key),
            _ => None,
        })
        .collect();
    assert_eq!(keys, [keys[0], keys[0] + 1, keys[0] + 2]);

    let fresh = Wasm::default();
    let mut catalog = RestoreCatalog::new(&fresh);
    let host = Javascript::new(&fresh, policy.clone(), limits);
    let bridge = run(Bridge::restore(
        &mut catalog,
        policy.clone(),
        limits,
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
    let resumed = run(Realm::restore(
        &host,
        &policy,
        &js_saved,
        &mut output.input(),
    ))
    .unwrap();
    *host.bridge.lock().unwrap() = Some(bridge.trusted_rebind(&resumed, SERVICE).unwrap());
    let read = include_str!("cases/failed_imports_leave_nested_callbacks_intact.js");
    let check = run(compile(&Local, read, CompileOptions::default(), &policy)).unwrap();
    run(realm.execute(&check)).unwrap();
    run(resumed.execute(&check)).unwrap();
}

/// Restoring code never reruns start, and keeps the JS callback, externref
/// identity, uninstantiated code, pending writes and shared waiters intact.
/// Further growth preserves old shared prefixes and detaches private views.
#[test]
fn paired_restore() {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let key = jillclimb::HostFunctionKey(123);
    let realm = run(jillclimb_extension_wasm::realm_with_key(
        &js, &policy, SERVICE, key,
    ))
    .unwrap();
    let bytes = wat(MODULE);
    let setup = format!(include_str!("cases/paired_setup.js.in"), bytes = bytes);
    let code = run(compile(&Local, &setup, CompileOptions::default(), &policy)).unwrap();
    run(realm.execute(&code)).unwrap();
    let mut output = Output::new(Encoding::Fixed);
    let js_saved = realm.snapshot(&mut output).unwrap();
    let (saved, stream) = capture(&js);

    let fresh = Wasm::default();
    let mut catalog = RestoreCatalog::new(&fresh);
    let host = Javascript::new(&fresh, policy.clone(), limits);
    let bridge = run(Bridge::restore(
        &mut catalog,
        policy.clone(),
        limits,
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
    let resumed = run(Realm::restore_with_functions(
        &host,
        &policy,
        &js_saved,
        &mut output.input(),
        |candidate| Ok((candidate == key).then_some(SERVICE)),
    ))
    .unwrap();
    let mut rejected = RestoreCatalog::new(&fresh);
    let wrong = run(Bridge::restore(
        &mut rejected,
        policy.clone(),
        limits,
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
    assert!(wrong.trusted_rebind(&realm, SERVICE).is_err());
    drop(rejected);
    *host.bridge.lock().unwrap() = Some(bridge.trusted_rebind(&resumed, SERVICE).unwrap());
    let (copy, _) = capture(&host);
    assert_eq!(saved.store, copy.store);
    let read = include_str!("cases/paired_restore.js");
    let check = run(compile(&Local, read, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(realm.execute(&check)).unwrap(), Value::Number(42.0));
    assert_eq!(run(resumed.execute(&check)).unwrap(), Value::Number(42.0));
    assert_eq!(capture(&js).0.store, capture(&host).0.store);
}

/// Version mismatch, a forged catalog and inadequate resources fail before
/// callers can regrant any host service.
#[test]
fn invalid_pair() {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let _realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let (saved, stream) = capture(&js);
    let check = |header: &Checkpoint, records: &[Saved]| {
        run(Bridge::restore(
            &mut RestoreCatalog::new(&wasm),
            policy.clone(),
            limits,
            header,
            &mut Reader(records),
        ))
        .err()
    };
    let mut bad = saved.clone();
    for version in [8, 9, saved.version + 1] {
        bad.version = version;
        assert_eq!(check(&bad, &stream.0), Some(SnapshotError::Version));
    }
    bad = saved.clone();
    bad.store.version += 1;
    assert_eq!(check(&bad, &stream.0), Some(SnapshotError::Version));
    let wrong = Some(SnapshotError::Identity);
    wasm.local
        .cancelled
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        check(&saved, &stream.0),
        Some(SnapshotError::Runtime(Error::Cancelled))
    );
    wasm.local
        .cancelled
        .store(false, std::sync::atomic::Ordering::SeqCst);
    bad = saved.clone();
    bad.capacity += 1;
    assert_eq!(check(&bad, &stream.0), wrong);
    bad.bytes += 1;
    assert_eq!(check(&bad, &stream.0), wrong);
    bad = saved.clone();
    bad.store.memory = 0;
    assert_eq!(check(&bad, &stream.0), wrong);
    bad.store.memory = 8 * (saved.modules + saved.instances);
    assert_eq!(check(&bad, &stream.0), wrong);
    bad = saved.clone();
    bad.modules = usize::MAX / 16;
    assert_eq!(check(&bad, &stream.0), wrong);
    for record in [Saved::Count(1), Saved::Bytes(vec![0; 8])] {
        let mut records = stream.0.clone();
        records[0] = record;
        assert_eq!(check(&saved, &records), wrong);
    }
    let mut records = stream.0.clone();
    records[saved.modules] = Saved::Bytes(vec![]);
    assert_eq!(check(&saved, &records), wrong);
    records[saved.modules] = Saved::Count(saved.modules);
    assert_eq!(check(&saved, &records), wrong);
    for resource in [
        Resource::Modules,
        Resource::Fuel,
        Resource::MemoryBytes,
        Resource::VerifyWork,
    ] {
        let mut limit = policy.clone();
        limit.set(resource, Limit::Finite(0));
        assert_eq!(
            run(Bridge::restore(
                &mut RestoreCatalog::new(&wasm),
                limit,
                limits,
                &saved,
                &mut Reader(&stream.0)
            ))
            .err(),
            Some(SnapshotError::Runtime(Error::Limit(resource)))
        );
    }
}

/// An uninstalled service has no identity to regrant. Serialized module
/// bytes must also pass through the host codec.
#[test]
fn invalid_capture() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), Limits::default());
    let check = || {
        js.bridge
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .snapshot(&mut jillclimb_wasm_host::Bounded {
                codec: Stream::default(),
                remaining: 0,
            })
            .err()
    };
    assert_eq!(check(), Some(SnapshotError::Runtime(Error::InvalidState)));
    let _realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    assert_eq!(
        check(),
        Some(SnapshotError::Runtime(Error::Host(
            willclimb::HostError::Denied
        )))
    );
}

/// Restore reapplies the receiving host's module and live size bounds,
/// including grown sizes and compiled modules with no instances.
#[test]
fn receiving_host_controls_admission() {
    use jillclimb_extension_wasm::EmbeddingLimits;
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let bytes = wat(include_str!("cases/receiving_host_controls_admission.wat"));
    let setup = format!(
        include_str!("cases/receiving_host_controls_admission.js.in"),
        bytes = bytes
    );
    let code = run(compile(&Local, &setup, CompileOptions::default(), &policy)).unwrap();
    run(realm.execute(&code)).unwrap();
    let (saved, stream) = capture(&js);
    let exact = EmbeddingLimits {
        memories: 2,
        memory_pages: 1,
        table_elements: 1,
        ..Default::default()
    };
    for (bounds, error) in [
        (
            EmbeddingLimits {
                memories: 1,
                ..exact
            },
            Some(Resource::Modules),
        ),
        (
            EmbeddingLimits {
                memory_pages: 0,
                ..exact
            },
            Some(Resource::MemoryBytes),
        ),
        (
            EmbeddingLimits {
                table_elements: 0,
                ..exact
            },
            Some(Resource::MemoryBytes),
        ),
        (exact, None),
    ] {
        let fresh = Wasm::with_limits(bounds);
        assert_eq!(
            run(Bridge::restore(
                &mut RestoreCatalog::new(&fresh),
                policy.clone(),
                limits,
                &saved,
                &mut Reader(&stream.0)
            ))
            .err(),
            error.map(|resource| SnapshotError::Runtime(Error::Limit(resource)))
        );
    }
}

/// A store restore under a more permissive host can grow past the old host's
/// live size limits. Declared Wasm maxima still apply.
#[test]
fn receiving_host_can_allow_growth() {
    use willclimb::{EmbeddingLimits, Policy, Store, Value as WasmValue, parse};
    let wasm = Wasm::with_limits(EmbeddingLimits {
        memory_pages: 0,
        ..Default::default()
    });
    let bytes = wat(include_str!("cases/receiving_host_can_allow_growth.wat"));
    let module = parse(&wasm, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&wasm, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let mem = store.export(instance, "mem").unwrap();
    assert_eq!(run(store.memory_grow(mem, 1)), Ok(WasmValue::I32(-1)));
    let mut stream = Stream::default();
    let saved = store.snapshot(&mut stream).unwrap();
    let fresh = Wasm::default();
    let mut resumed = run(Store::restore(
        &fresh,
        Policy::default(),
        &saved,
        &[&module],
        &mut Reader(&stream.0),
        |_, _, _, _| None,
    ))
    .unwrap();
    assert_eq!(run(resumed.memory_grow(mem, 1)), Ok(WasmValue::I32(0)));
    assert_eq!(run(resumed.memory_grow(mem, 1)), Ok(WasmValue::I32(-1)));
}

/// A catalog lookup costs constant work, even for the last of many
/// separately compiled modules with identical bytes.
#[test]
fn indexed_module_capture() {
    let policy = conformance_policy();
    let mut credit = policy.clone();
    credit.set(Resource::VerifyWork, Limit::Finite(512));
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, credit, Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let (before, _) = capture(&js);
    let setup = include_str!("cases/indexed_module_capture.js");
    let code = run(compile(&Local, setup, CompileOptions::default(), &policy)).unwrap();
    run(realm.execute(&code)).unwrap();
    let (saved, stream) = capture(&js);
    assert_eq!(saved.modules, before.modules + 64);
    assert_eq!(saved.instances, before.instances + 64);
    for id in &stream.0[saved.modules + before.instances..saved.modules + saved.instances] {
        assert!(matches!(id, Saved::Count(i) if *i == saved.modules - 1));
    }
}

/// A native memory and its JS backing store have exactly one pairing, even
/// across restore. Guest properties cannot redirect a write or a detach.
#[test]
fn memory_mirror_ownership() {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let bytes = wat(include_str!("cases/memory_mirror_ownership.wat"));
    let setup = format!(
        include_str!("cases/memory_mirror_ownership.js.in"),
        bytes = bytes
    );
    let code = run(compile(&Local, &setup, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));

    let mut output = Output::new(Encoding::Fixed);
    let js_saved = realm.snapshot(&mut output).unwrap();
    let (saved, stream) = capture(&js);
    let fresh = Wasm::default();
    let mut catalog = RestoreCatalog::new(&fresh);
    let host = Javascript::new(&fresh, policy.clone(), limits);
    let bridge = run(Bridge::restore(
        &mut catalog,
        policy.clone(),
        limits,
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
    let resumed = run(Realm::restore(
        &host,
        &policy,
        &js_saved,
        &mut output.input(),
    ))
    .unwrap();
    *host.bridge.lock().unwrap() = Some(bridge.trusted_rebind(&resumed, SERVICE).unwrap());

    let check = include_str!("cases/memory_mirror_ownership.js");
    let check = run(compile(&Local, check, CompileOptions::default(), &policy)).unwrap();
    let live = run(realm.execute(&check)).unwrap();
    let restored = run(resumed.execute(&check)).unwrap();
    assert_eq!(
        (live, restored),
        (Value::Boolean(true), Value::Boolean(true))
    );
}

fn script(realm: &Realm<'_, Javascript<'_>>, source: &str) -> Value {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &conformance_policy(),
    ))
    .unwrap();
    run(realm.execute(&code)).unwrap()
}

fn with_imports(setup: &[&str], test: impl Fn(&Realm<'_, Javascript<'_>>, &Javascript<'_>)) {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits).with_imports();
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    for source in setup {
        script(&realm, source);
    }
    let mut output = Output::new(Encoding::Fixed);
    let js_saved = realm.snapshot(&mut output).unwrap();
    let (saved, stream) = capture(&js);
    let fresh = Wasm::default();
    let mut catalog = RestoreCatalog::new(&fresh);
    let host = Javascript::new(&fresh, policy.clone(), limits).with_imports();
    let bridge = run(Bridge::restore(
        &mut catalog,
        policy.clone(),
        limits,
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
    let resumed = run(Realm::restore(
        &host,
        &policy,
        &js_saved,
        &mut output.input(),
    ))
    .unwrap();
    *host.bridge.lock().unwrap() = Some(bridge.trusted_rebind(&resumed, SERVICE).unwrap());

    test(&realm, &js);
    test(&resumed, &host);
}

fn check_referrer(realm: &Realm<'_, Javascript<'_>>, source: &str) {
    assert_eq!(
        realm
            .pending_module(|r| r.referrer().source() == Some(source))
            .unwrap(),
        Some(true)
    );
}

/// Indirect eval during Wasm argument coercion must use the guest caller
/// even after the private adapter and bound functions cross a checkpoint.
#[test]
fn wasm_adapter_forwards_guest_referrer() {
    with_imports(&[TABLE_IMPORT], |realm, _| {
        let source = include_str!("cases/wasm_adapter_forwards_guest_referrer.js");
        script(realm, source);
        check_referrer(realm, source);
    });
}

/// Replacing a strict tail caller with an adapter preserves the defining
/// script, even when the older guest frame belongs to a different script.
#[test]
fn wasm_adapter_forwards_tail_referrer() {
    with_imports(&[TABLE_IMPORT], |realm, _| {
        let source = include_str!("cases/wasm_adapter_forwards_tail_referrer.js");
        script(realm, source);
        script(realm, include_str!("cases/invoke_tail.js"));
        check_referrer(realm, source);
    });
}

/// A host call has no ambient script. Private Wasm frames must not grant
/// their own loader identity to eval.
#[test]
fn wasm_adapter_cannot_supply_detached_referrer() {
    with_imports(&[TABLE_IMPORT], |realm, _| {
        let Value::Object(get) = script(
            realm,
            include_str!("cases/wasm_adapter_cannot_supply_detached_referrer.js"),
        ) else {
            panic!()
        };
        let outcome = run(realm.call(get, Value::Undefined, &[]));
        assert!(matches!(
            outcome,
            Err(jillclimb::ExecutionError::Fault(
                jillclimb::Fault::MissingCapability(jillclimb::Capability::ModuleLoader)
            ))
        ));
    });
}

/// A bound Wasm callback in a ready Promise reaction forwards the source
/// that enqueued the job.
#[test]
fn wasm_adapter_forwards_job_referrer() {
    with_imports(&[TABLE_IMPORT], |realm, _| {
        let source = include_str!("cases/wasm_adapter_forwards_job_referrer.js");
        script(realm, source);
        assert!(run(realm.run_next_job()).unwrap());
        check_referrer(realm, source);
    });
}

/// A suspended adapter uses its job's script or the strict tail caller
/// it replaced. Serializing its activation cannot change either identity.
#[test]
fn wasm_instantiation_forwards_referrer_after_await() {
    let bytes = wat(include_str!(
        "cases/wasm_instantiation_forwards_referrer_after_await.wat"
    ));
    let setup = format!(
        include_str!("cases/wasm_instantiation_forwards_referrer_after_await.js.in"),
        bytes = bytes
    );
    let direct = include_str!("cases/instantiate_direct.js");
    let tail = include_str!("cases/instantiate_tail.js");
    for (before, invoke, source) in [
        ("", direct, direct),
        (tail, include_str!("cases/invoke_make.js"), tail),
    ] {
        with_imports(&[&setup, before, invoke], |realm, _| {
            assert!(run(realm.run_next_job()).unwrap());
            check_referrer(realm, source);
        });
    }
}

/// A restored instantiation job keeps the copied bytes, reads imports once
/// and settles its public promise despite poisoned scheduling intrinsics.
#[test]
fn namespace_jobs() {
    let bytes = wat(include_str!(
        "cases/wasm_instantiation_forwards_referrer_after_await.wat"
    ));
    let setup = format!(
        include_str!("cases/wasm_instantiation_forwards_referrer_after_await.js.in"),
        bytes = bytes
    );
    with_imports(
        &[&setup, include_str!("cases/namespace_jobs.js")],
        |realm, _| {
            while run(realm.run_next_job()).unwrap() {}
            let outcome = script(realm, include_str!("cases/namespace_done.js"));
            assert_eq!(outcome, Value::Boolean(true));
        },
    );
}

/// A failed restore must not consume slots from the receiving module catalog.
#[test]
fn restore_failure_preserves_capacity() {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let (small, first) = capture(&js);
    let bytes = wat(include_str!("cases/receiving_host_controls_admission.wat"));
    let setup = format!(
        include_str!("cases/receiving_host_controls_admission.js.in"),
        bytes = bytes
    );
    script(&realm, &setup);
    let (large, all) = capture(&js);
    assert!(small.modules < large.modules);
    let mut fresh = Wasm::default();
    fresh.max_modules = Some(small.modules);
    let mut catalog = RestoreCatalog::new(&fresh);
    for late in [false, true] {
        let result = if late {
            let mut codec = jillclimb_wasm_host::Bounded {
                codec: Reader(&first.0),
                remaining: small.bytes - 1,
            };
            run(Bridge::restore(
                &mut catalog,
                policy.clone(),
                limits,
                &small,
                &mut codec,
            ))
            .err()
        } else {
            run(Bridge::restore(
                &mut catalog,
                policy.clone(),
                limits,
                &large,
                &mut Reader(&all.0),
            ))
            .err()
        };
        let error = if late {
            Error::Host(willclimb::HostError::Denied)
        } else {
            Error::Limit(Resource::Modules)
        };
        assert_eq!(result, Some(SnapshotError::Runtime(error)));
        run(Bridge::restore(
            &mut catalog,
            policy.clone(),
            limits,
            &small,
            &mut Reader(&first.0),
        ))
        .unwrap();
    }
}

/// Cancellation at the end of the store stream returns admission credit.
#[test]
fn cancelled_restore_returns_lease() {
    use std::sync::atomic::Ordering;
    use willclimb::{Record, SnapshotReader};

    struct Cancel<'a> {
        host: &'a Wasm,
        reader: Reader<'a>,
    }
    impl SnapshotReader for Cancel<'_> {
        fn read(&mut self) -> Result<Option<Record<'_>>, SnapshotError> {
            if self.reader.0.len() == 1 {
                self.host.local.cancelled.store(true, Ordering::SeqCst);
            }
            self.reader.read()
        }
    }

    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let _realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let (saved, stream) = capture(&js);
    let mut fresh = Wasm::default();
    fresh.max_modules = Some(saved.modules);
    let mut first = RestoreCatalog::new(&fresh);
    let mut other = RestoreCatalog::new(&fresh);
    let mut reader = Cancel {
        host: &fresh,
        reader: Reader(&stream.0),
    };
    assert_eq!(
        run(Bridge::restore(
            &mut first,
            policy.clone(),
            limits,
            &saved,
            &mut reader
        ))
        .err(),
        Some(SnapshotError::Runtime(Error::Cancelled)),
    );
    fresh.local.cancelled.store(false, Ordering::SeqCst);
    let active = run(Bridge::restore(
        &mut other,
        policy.clone(),
        limits,
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
    assert_eq!(
        run(Bridge::restore(
            &mut first,
            policy.clone(),
            limits,
            &saved,
            &mut Reader(&stream.0)
        ))
        .err(),
        Some(SnapshotError::Runtime(Error::Limit(Resource::Modules))),
    );
    // Abandoning the pair after a failure of the JS half also returns the slots.
    drop(active);
    drop(other);
    run(Bridge::restore(
        &mut first,
        policy,
        limits,
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
}

/// Native methods in one realm cannot justify a grant to a script binding.
#[test]
fn rejects_script_binding() {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let script_binding = run(realm.install(
        None,
        "__willclimb",
        jillclimb::HostBinding::Function {
            arity: 1,
            service: SERVICE,
        },
    ))
    .unwrap()
    .persist()
    .unwrap();
    let mut output = Output::new(Encoding::Fixed);
    let js_saved = realm.snapshot(&mut output).unwrap();
    let (mut saved, stream) = capture(&js);
    saved.binding = script_binding;
    let fresh = Wasm::default();
    let mut catalog = RestoreCatalog::new(&fresh);
    let pending = run(Bridge::restore(
        &mut catalog,
        policy.clone(),
        limits,
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
    let host = Javascript::new(&fresh, policy.clone(), limits);
    let resumed = run(Realm::restore(
        &host,
        &policy,
        &js_saved,
        &mut output.input(),
    ))
    .unwrap();
    assert!(matches!(
        pending.trusted_rebind(&resumed, SERVICE),
        Err(jillclimb::ExecutionError::Fault(
            jillclimb::Fault::InvalidState
        ))
    ));
}

/// Manual reconnection cannot override a denied key or a grant to another service.
#[test]
fn rebind_respects_denied_key() {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let key = jillclimb::HostFunctionKey(123);
    let realm = run(jillclimb_extension_wasm::realm_with_key(
        &js, &policy, SERVICE, key,
    ))
    .unwrap();
    let mut output = Output::new(Encoding::Varint);
    let js_saved = realm.snapshot(&mut output).unwrap();
    let (saved, stream) = capture(&js);
    let fresh = Wasm::default();
    for grant in [None, Some(jillclimb_wasm_js_host::ASSET)] {
        let mut catalog = RestoreCatalog::new(&fresh);
        let pending = run(Bridge::restore(
            &mut catalog,
            policy.clone(),
            limits,
            &saved,
            &mut Reader(&stream.0),
        ))
        .unwrap();
        let host = Javascript::new(&fresh, policy.clone(), limits);
        let resumed = run(Realm::restore_with_functions(
            &host,
            &policy,
            &js_saved,
            &mut output.input(),
            |_| Ok(grant),
        ))
        .unwrap();
        assert!(matches!(
            pending.trusted_rebind(&resumed, SERVICE),
            Err(jillclimb::ExecutionError::Fault(
                jillclimb::Fault::MissingCapability(jillclimb::Capability::Extension)
            ))
        ));
    }
}

include!("historical.rs");
