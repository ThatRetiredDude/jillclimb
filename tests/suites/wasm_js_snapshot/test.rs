//! The JS heap and Wasm store must come from a single authenticated capture.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{CompileOptions, Realm, Value, ValueHandle, compile};
use jillclimb_extension_wasm::{Bridge, Checkpoint, RestoreCatalog, SnapshotError};
use jillclimb_host::{Local, conformance_policy, run};
use jillclimb_snapshot_examples::{Encoding, Output};
use jillclimb_wasm_host::{Damage, Reader, Saved, Stream, wat};
use jillclimb_wasm_js_host::{Javascript, Method, RefreshFault, SERVICE, Wasm};
use willclimb::{Error, Growth, Limit, Limits, Resource};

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
        .bound()
        .unwrap()
        .snapshot(&mut stream)
        .unwrap();
    (checkpoint, stream)
}

fn paired(
    host: &Javascript<'_>,
    realm: &Realm<'_, Javascript<'_>>,
    heap: &mut Output,
) -> (
    jillclimb::CapturedCheckpoint,
    Checkpoint<jillclimb_extension_wasm::SavedBinding>,
    Stream,
) {
    let mut stream = Stream::default();
    let checkpoint = host
        .bridge
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .bound()
        .unwrap()
        .snapshot_pair(realm, heap, &mut stream)
        .unwrap();
    let (js, wasm) = checkpoint.into_parts();
    (js, wasm, stream)
}

fn load_pair<'a>(
    catalog: &'a mut RestoreCatalog<'_, Wasm>,
    policy: jillclimb::Policy,
    limits: Limits,
    saved: &Checkpoint<jillclimb_extension_wasm::SavedBinding>,
    stream: &Stream,
) -> jillclimb_extension_wasm::RevokedBridge<'a, Wasm> {
    run(Bridge::restore(
        catalog,
        policy,
        limits,
        saved,
        &mut Reader(&stream.0),
    ))
    .unwrap()
}

fn external_keys(stream: &Stream) -> Vec<u32> {
    stream
        .0
        .iter()
        .filter_map(|record| match record {
            Saved::Value(willclimb::Value::Ref(willclimb::Reference::Extern(key))) => Some(*key),
            _ => None,
        })
        .collect()
}

/// A throwing later operand retains no external keys. A nested conversion
/// can intern the same value first and the outer call must reuse its key.
#[test]
fn external_argument_keys() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let bytes = wat(include_str!("cases/external_argument_keys.wat"));
    let code = format!(
        include_str!("cases/external_argument_keys.js.in"),
        bytes = bytes
    );
    let program = run(compile(&Local, &code, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    let (_, stream) = capture(&js);
    assert_eq!(external_keys(&stream), [0]);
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
    with_pair(&[&setup], |realm, host| {
        let check = include_str!("cases/external_import_keys.js");
        assert_eq!(script(realm, check).raw(), Value::Boolean(true));
        let (_, stream) = capture(host);
        let keys = external_keys(&stream);
        let pairs = [0, 1, 2, 3, 4, 0];
        assert_eq!(keys, [&[0, 0][..], &pairs, &pairs].concat());
    });
}

/// External references preserve binary64 payloads across linking and restore.
#[test]
fn external_number_bits() {
    let setup = format!(
        include_str!("cases/external_number_bits.js.in"),
        numbers = wat(include_str!("cases/external_number_bits.wat")),
        imports = wat(include_str!("cases/external_import_keys.wat")),
    );
    with_pair(&[&setup], |realm, host| {
        let check = include_str!("cases/external_number_bits.js");
        assert_eq!(script(realm, check).raw(), Value::Boolean(true));
        let (_, stream) = capture(host);
        // Slot zero ends at -Infinity (key 7). Slot one retains the -0
        // saved at key 3. Positive zero uses i31 and needs no external key.
        assert_eq!(external_keys(&stream), [0, 1, 2, 2, 7, 3, 1, 0]);
    });
}

/// A private external key cannot change floating-point status on later lookups.
#[test]
fn external_number_status() {
    let setup = format!(
        include_str!("cases/external_number_status.js.in"),
        numbers = wat(include_str!("cases/external_number_bits.wat")),
    );
    with_pair(&[&setup], |realm, _| {
        let source = include_str!("cases/external_number_status.js");
        let check = run(compile(
            &Local,
            source,
            CompileOptions::default(),
            &conformance_policy(),
        ))
        .unwrap();
        let result = jillclimb_float_status::assert_status_preserved(|| run(realm.execute(&check)));
        assert_eq!(result.unwrap(), Value::Boolean(true));
    });
}

/// Finite membership probes must not raise a denormal exception.
#[test]
fn external_number_subnormal() {
    with_pair(
        &[include_str!("cases/external_number_subnormal.js")],
        |realm, _| {
            let source = include_str!("cases/external_number_probe.js");
            let check = run(compile(
                &Local,
                source,
                CompileOptions::default(),
                &conformance_policy(),
            ))
            .unwrap();
            let result =
                jillclimb_float_status::assert_status_preserved(|| run(realm.execute(&check)));
            assert_eq!(result.unwrap(), Value::Boolean(true));
        },
    );
}

/// A callback throw preserves its representation when caught as an externref.
#[test]
fn external_number_exception() {
    let setup = format!(
        include_str!("cases/external_number_exception.js.in"),
        numbers = wat(include_str!("cases/external_number_bits.wat")),
        module = wat(include_str!("cases/external_number_exception.wat")),
    );
    with_pair(&[&setup], |realm, _| {
        let check = include_str!("cases/external_number_exception.js");
        assert_eq!(script(realm, check).raw(), Value::Boolean(true));
    });
}

/// A suspended Wasm import can return a host promise as an externref. Its
/// resolver reenters the same store through a thenable getter after restore.
#[test]
fn pending_import() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let keys = std::sync::OnceLock::new();
    let mut js = Javascript::new(&wasm, policy.clone(), Limits::default());
    js.request = Some(&keys);
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let method = run(realm.install(
        None,
        "request",
        jillclimb::HostBinding::Function {
            arity: 0,
            service: jillclimb_wasm_js_host::REQUEST,
        },
    ))
    .unwrap();
    let method = realm.retain_object(method).unwrap();
    let bytes = wat(include_str!("cases/pending_import.wat"));
    let source = format!(include_str!("cases/pending_import.js.in"), bytes = bytes);
    let program = run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
    let thenable = run(realm.execute_owned(&program)).unwrap();
    realm
        .bind_function(realm.object_handle(&method).unwrap(), None)
        .unwrap();
    let pair = keys.get().unwrap();
    with_restored_pair(&js, &realm, |copy, _, saved| {
        assert!(matches!(
            copy.claim(pair.resolve()),
            Err(jillclimb::ExecutionError::Fault(
                jillclimb::Fault::InvalidState
            ))
        ));
        let restored = |key| copy.restored_value(saved.object(key).unwrap()).unwrap();
        let value = restored(thenable.key());
        let resolve = restored(pair.resolve());
        let reject = restored(pair.reject());
        settle_import(copy, &resolve, &reject, &value);
        let resolve = realm.claim(pair.resolve()).unwrap();
        let reject = realm.claim(pair.reject()).unwrap();
        settle_import(&realm, &resolve, &reject, &thenable);
    });
}

fn settle_import(
    realm: &Realm<'_, Javascript<'_>>,
    resolve: &jillclimb::OwnedValue<'_>,
    reject: &jillclimb::OwnedValue<'_>,
    thenable: &jillclimb::OwnedValue<'_>,
) {
    assert!(!realm.has_ready_job().unwrap());
    run(realm.call_owned(resolve, None, &[thenable])).unwrap();
    run(realm.call_owned(reject, None, &[])).unwrap();
    assert!(realm.has_ready_job().unwrap());
    while run(realm.run_next_job()).unwrap() {}
    assert_eq!(
        script(realm, include_str!("cases/pending_import_check.js")).raw(),
        Value::Boolean(true)
    );
}

/// Active elements survive direct start traps and exceptions. Their callbacks and
/// imported externrefs survive collection, paired restore and another link.
#[test]
fn trapped_link_import_keys() {
    let bytes = wat(include_str!("cases/trapped_link.wat"));
    let setup = format!(include_str!("cases/trapped_link.js.in"), bytes = bytes);
    with_pair(&[&setup], |realm, _| {
        let check = include_str!("cases/trapped_link.js");
        assert_eq!(script(realm, check).raw(), Value::Boolean(true));
    });
}

/// Equal hashes and lengths cannot substitute a different tag signature.
/// The second cache probe wraps to zero and must survive paired restore.
#[test]
fn tag_hash_collision() {
    with_pair(
        &[include_str!("cases/tag_hash_collision.js")],
        |realm, host| {
            let before = capture(host).0.modules;
            let check = include_str!("cases/tag_hash_reuse.js");
            assert_eq!(script(realm, check).raw(), Value::Boolean(true));
            assert_eq!(capture(host).0.modules, before);
        },
    );
}

/// A refused global constructor cannot root an unreachable initializer.
#[test]
fn refused_global_keys() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let mut credit = policy.clone();
    // JSTag, a table and a global use the entire instance quota.
    credit.set(Resource::Modules, Limit::Finite(3));
    let js = Javascript::new(&wasm, credit, Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let source = include_str!("cases/refused_global_keys.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    assert_eq!(external_keys(&capture(&js).1), [0]);
}

/// A lost constructor reply cannot recycle the index of a committed global.
#[test]
fn lost_global_reply() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    *js.fault.lock().unwrap() = Some(RefreshFault::Lost(Method::Global));
    let source = include_str!("cases/committed_global_keys.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    assert_eq!(external_keys(&capture(&js).1), [0, 1]);
}

/// Zero-length and refused tables retain no initializer reference keys.
/// Function conversion still precedes instance admission for empty tables.
#[test]
fn table_initializer_keys() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let mut credit = policy.clone();
    // JSTag, a one-element table and an empty table.
    credit.set(Resource::Modules, Limit::Finite(3));
    let js = Javascript::new(&wasm, credit, Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let source = include_str!("cases/table_initializer_keys.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    let (_, stream) = capture(&js);
    assert_eq!(external_keys(&stream), [0]);
}

/// Failed writes and zero growth retain only previously used external keys.
#[test]
fn unused_table_values() {
    use willclimb::{EqRef, Reference, Value};
    with_pair(
        &[include_str!("cases/unused_table_values.js")],
        |realm, host| {
            script(realm, include_str!("cases/assigned_table_values.js"));
            let (_, stream) = capture(host);
            assert_eq!(external_keys(&stream), [0, 1]);
            let integers = stream
                .0
                .iter()
                .filter(|row| matches!(row, Saved::Value(Value::Ref(Reference::Eq(EqRef::I31(_))))))
                .count();
            assert_eq!(integers, 1);
        },
    );
}

/// A skipped assignment cannot claim success or consume the first retry key.
#[test]
fn skipped_scalar_writes() {
    for fault in [
        RefreshFault::Refused(Method::GlobalSet),
        RefreshFault::Refused(Method::TableSet),
    ] {
        with_pair(
            &[include_str!("cases/prepare_scalar_write.js")],
            |realm, host| {
                *host.fault.lock().unwrap() = Some(fault);
                let result = script(realm, include_str!("cases/skipped_scalar_write.js"));
                assert_eq!(result.raw(), Value::Boolean(true));
                // Only the other initial write used a key before the shared token.
                assert_eq!(external_keys(&capture(host).1), [1, 1]);
            },
        );
    }
}

/// Create collection pressure during a parked start. The VM may defer moving
/// native operands. It must collect by script return and again before capture.
#[test]
fn collect_during_start() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default()).with_imports();
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let bytes = wat(MODULE);
    let setup = format!(include_str!("cases/start_marker.js.in"), bytes = bytes);
    let initial = script(&realm, &setup);
    let marker = realm.retain_object(initial.object().unwrap()).unwrap();
    let current = script(&realm, include_str!("cases/collect_during_start.js"));
    assert!(matches!(
        realm.retain(initial),
        Err(jillclimb::ExecutionError::Fault(
            jillclimb::Fault::InvalidState
        ))
    ));
    assert_eq!(realm.value_handle(marker.as_value()).unwrap(), current);

    with_restored_pair(&host, &realm, |resumed, _, saved| {
        assert!(matches!(
            realm.retain(current),
            Err(jillclimb::ExecutionError::Fault(
                jillclimb::Fault::InvalidState
            ))
        ));
        assert!(matches!(
            resumed.value_handle(marker.as_value()),
            Err(jillclimb::ExecutionError::Fault(
                jillclimb::Fault::InvalidState
            ))
        ));
        let copy = resumed
            .restored_value(saved.object(marker.key()).unwrap())
            .unwrap();
        let check = include_str!("cases/check_nested_exports.js");
        assert_eq!(
            script(&realm, check),
            realm.value_handle(marker.as_value()).unwrap()
        );
        assert_eq!(script(resumed, check), resumed.value_handle(&copy).unwrap());
    });
}

/// Refusal and retry of a second instance must preserve the first memory.
#[test]
fn refused_second_instance() {
    let bytes = wat(include_str!("cases/receiving_host_can_allow_growth.wat"));
    let setup = format!(include_str!("cases/first_instance.js.in"), bytes = bytes);
    let fault = RefreshFault::Refused(Method::Instance);
    with_pair(&[&setup], |realm, host| {
        *host.fault.lock().unwrap() = Some(fault);
        let result = script(realm, include_str!("cases/skipped_instance.js"));
        assert_eq!(result.raw(), Value::Boolean(true));
    });
}

/// A refused constructor cannot refill an earlier table.
#[test]
fn refused_table_constructor() {
    let fault = RefreshFault::Refused(Method::Table);
    with_pair(
        &[include_str!("cases/prepare_scalar_write.js")],
        |realm, host| {
            *host.fault.lock().unwrap() = Some(fault);
            let result = script(realm, include_str!("cases/skipped_table_constructor.js"));
            assert_eq!(external_keys(&capture(host).1), [0]);
            assert_eq!(result.raw(), Value::Boolean(true));
        },
    );
}

/// A trapped start can expose an earlier table without a wrapper.
#[test]
fn trapped_table_survives_refusal() {
    let module = wat(include_str!("cases/trapped_table_reader.wat"));
    let setup = format!(
        include_str!("cases/trapped_table_reader.js.in"),
        module = module
    );
    with_pair(&[&setup], |realm, host| {
        *host.fault.lock().unwrap() = Some(RefreshFault::Refused(Method::Table));
        let result = script(realm, include_str!("cases/skipped_table_constructor.js"));
        assert_eq!(result.raw(), Value::Boolean(true));
        assert_eq!(external_keys(&capture(host).1), [0]);
    });
}

/// A refused constructor cannot publish a cell or retain its initializer.
#[test]
fn refused_initializer() {
    let fault = RefreshFault::Refused(Method::Table);
    with_pair(&[], |realm, host| {
        *host.fault.lock().unwrap() = Some(fault);
        let result = script(realm, include_str!("cases/skipped_initializer_write.js"));
        assert_eq!(result.raw(), Value::Boolean(true));
        assert_eq!(external_keys(&capture(host).1), [0, 0]);
    });
}

/// A refusal before coercion cannot take a key or hide a later nested write.
#[test]
fn refused_indexed_writes() {
    for (source, method) in [
        (include_str!("cases/confirm_new_global.js"), Method::Global),
        (
            include_str!("cases/confirm_table_growth.js"),
            Method::TableGrow,
        ),
    ] {
        let fault = RefreshFault::Refused(method);
        with_pair(
            &[include_str!("cases/prepare_scalar_write.js")],
            |realm, host| {
                *host.fault.lock().unwrap() = Some(fault);
                let result = script(realm, source);
                assert_eq!(result.raw(), Value::Boolean(true));
                assert_eq!(external_keys(&capture(host).1), [0]);
            },
        );
    }
}

/// The guest can read the committed reference after a lost setter reply.
#[test]
fn lost_table_reply() {
    let fault = RefreshFault::Lost(Method::TableSet);
    with_pair(&[], |realm, host| {
        *host.fault.lock().unwrap() = Some(fault);
        let result = script(realm, include_str!("cases/unused_table_values.js"));
        assert_eq!(result.raw(), Value::Boolean(true));
        assert!(host.fault.lock().unwrap().is_none());
        script(realm, include_str!("cases/assigned_table_values.js"));
    });
}

/// A replacement job checkpoint cannot interleave a second write between
/// the native commit and JS publication of the first reference.
#[test]
fn committed_table_write_precedes_jobs() {
    with_pair(&[], |realm, host| {
        *host.fault.lock().unwrap() = Some(RefreshFault::JobsAfterTableWrite);
        let result = script(realm, include_str!("cases/committed_table_jobs.js"));
        assert_eq!(result.raw(), Value::Boolean(true));
        assert!(host.fault.lock().unwrap().is_none());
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
    let (js_saved, saved, stream) = paired(&js, &realm, &mut output);
    let keys: Vec<_> = stream
        .0
        .iter()
        .filter_map(|record| match record {
            Saved::Binding(willclimb::Binding::Host(key)) => Some(*key),
            _ => None,
        })
        .collect();
    assert_eq!(keys, [keys[0], keys[0] + 1, keys[0] + 2]);

    let fresh = Wasm::default();
    let mut images = RestoreCatalog::new(&fresh);
    let host = Javascript::new(&fresh, policy.clone(), limits);
    let bridge = run(Bridge::restore(
        &mut images,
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
    // An unkeyed method still requires a native service. A refused grant
    // must leave its one-time claim available on this same restored realm.
    let mut denied = RestoreCatalog::new(&fresh);
    let wrong = run(Bridge::restore(
        &mut denied,
        policy.clone(),
        limits,
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
    assert!(matches!(
        wrong.trusted_rebind(&resumed, jillclimb_wasm_js_host::CHILD),
        Err(jillclimb::ExecutionError::Fault(
            jillclimb::Fault::MissingCapability(jillclimb::Capability::Extension)
        ))
    ));
    let stopped = run(Bridge::restore(
        &mut denied,
        policy.clone(),
        limits,
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
    host.stop_native
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(matches!(
        stopped.trusted_rebind(&resumed, SERVICE),
        Err(jillclimb::ExecutionError::Fault(
            jillclimb::Fault::Cancelled
        ))
    ));
    assert!(
        host.cancelled
            .swap(false, std::sync::atomic::Ordering::SeqCst)
    );
    *host.bridge.lock().unwrap() = Some(bridge.trusted_rebind(&resumed, SERVICE).unwrap());
    let read = include_str!("cases/failed_imports_leave_nested_callbacks_intact.js");
    let check = run(compile(&Local, read, CompileOptions::default(), &policy)).unwrap();
    run(realm.execute(&check)).unwrap();
    // Lose the first guest callback reply after restore. The suspended
    // invocation must finish and the pair must be checkpointable again.
    *host.fault.lock().unwrap() = Some(RefreshFault::LoseCallback);
    run(resumed.execute(&check)).unwrap();
    assert!(host.fault.lock().unwrap().is_none());
    paired(&host, &resumed, &mut Output::new(Encoding::Fixed));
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
    let (js_saved, saved, stream) = paired(&js, &realm, &mut output);

    // A raw store borrow after regrant cannot publish bytes missing from
    // the catalog. Even one extra byte would make this capture unrestorable.
    {
        use jillclimb_extension_snapshot as catalog;
        let fresh = Wasm::default();
        let mut images = RestoreCatalog::new(&fresh);
        let host = Javascript::new(&fresh, policy.clone(), limits);
        let resumed = run(Realm::restore_with_functions(
            &host,
            &policy,
            &js_saved,
            &mut output.input(),
            |candidate| Ok((candidate == key).then_some(SERVICE)),
        ))
        .unwrap();
        let restored = run(catalog::restore(
            &mut images,
            policy.clone(),
            limits,
            &saved,
            &mut Reader(&stream.0),
        ))
        .unwrap();
        let (catalog, mut store) = restored.trusted_rebind(&resumed, SERVICE).unwrap();
        let (_, peer) = willclimb::Store::with_retention(&fresh, policy.clone()).unwrap();
        assert!(matches!(
            run(store.admit_retention(&peer, 1, 1)),
            Err(Error::InvalidState)
        ));
        let mut next = Stream::default();
        let (_, header) = catalog::save_pair(
            &store,
            &catalog,
            &resumed,
            &mut Output::new(Encoding::Fixed),
            &mut next,
        )
        .unwrap()
        .into_parts();
        assert_eq!(saved.store, header.store);
        run(Bridge::restore(
            &mut RestoreCatalog::new(&fresh),
            policy.clone(),
            limits,
            &header,
            &mut Reader(&next.0),
        ))
        .unwrap();
    }

    let fresh = Wasm::default();
    let mut images = RestoreCatalog::new(&fresh);
    let host = Javascript::new(&fresh, policy.clone(), limits);
    let bridge = run(Bridge::restore(
        &mut images,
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
    let mut rejected_images = RestoreCatalog::new(&fresh);
    let rejected = run(Bridge::restore(
        &mut rejected_images,
        policy.clone(),
        limits,
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
    assert!(rejected.trusted_rebind(&realm, SERVICE).is_err());
    assert!(realm.extension_owner().unwrap() != resumed.extension_owner().unwrap());
    // A resolver's grant cannot be widened by the next bridge rebind.
    let mut denied = RestoreCatalog::new(&fresh);
    let wrong = run(Bridge::restore(
        &mut denied,
        policy.clone(),
        limits,
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
    assert!(
        wrong
            .trusted_rebind(&resumed, jillclimb_wasm_js_host::CHILD)
            .is_err()
    );
    let live = bridge.trusted_rebind(&resumed, SERVICE).unwrap();
    *host.bridge.lock().unwrap() = Some(live);
    let (copy, _) = capture(&host);
    assert_eq!(saved.store, copy.store);
    let read = include_str!("cases/paired_restore.js");
    let check = run(compile(&Local, read, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(realm.execute(&check)).unwrap(), Value::Number(42.0));
    assert_eq!(run(resumed.execute(&check)).unwrap(), Value::Number(42.0));
    assert_eq!(capture(&js).0.store, capture(&host).0.store);
    // A skipped callback cannot complete the JS turn with Wasm still
    // parked. The authenticated copy continues independently.
    let next = run(compile(
        &Local,
        include_str!("cases/invoke_plus.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    *js.fault.lock().unwrap() = Some(RefreshFault::SkipResume);
    assert!(matches!(
        run(realm.execute(&next)),
        Err(jillclimb::ExecutionError::Fault(
            jillclimb::Fault::InvalidState
        ))
    ));
    assert!(js.fault.lock().unwrap().is_none());
    assert_eq!(run(resumed.execute(&next)).unwrap(), Value::Number(43.0));
    drop(paired(&host, &resumed, &mut Output::new(Encoding::Fixed)));
}

/// Cancellation while seeding the images or their references must return
/// all reserved slots. Retry the same snapshot at exact capacity.
#[test]
fn stop_catalog_restore() {
    use jillclimb_wasm_host::AppendStop;
    use std::sync::{Arc, atomic::Ordering::SeqCst};

    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let bytes = wat(include_str!("cases/empty_module.wat"));
    let setup = format!(
        include_str!("cases/cancelled_catalog_writes.js.in"),
        bytes = bytes
    );
    let code = run(compile(&Local, &setup, CompileOptions::default(), &policy)).unwrap();
    run(realm.execute(&code)).unwrap();
    let (saved, stream) = capture(&js);
    for slot in [saved.modules - 1, 2 * saved.modules - 1] {
        for event in [AppendStop::Vacancy, AppendStop::Write] {
            let mut fresh = Wasm::default();
            fresh.max_modules = Some(saved.modules);
            let signal = &fresh.local.cancelled;
            fresh.local.faults().resume_read = Some(Arc::clone(signal));
            fresh.local.faults().cancel_append = Some((slot, event, Arc::clone(signal)));
            let mut images = RestoreCatalog::new(&fresh);
            let mut restore = || {
                run(Bridge::restore(
                    &mut images,
                    policy.clone(),
                    limits,
                    &saved,
                    &mut Reader(&stream.0),
                ))
                .map(drop)
            };
            assert_eq!(
                restore().err(),
                Some(SnapshotError::Runtime(Error::Cancelled))
            );
            assert_eq!(fresh.retained_modules(), 0);
            assert!(fresh.local.faults().cancel_append.is_none());
            signal.store(false, SeqCst);
            restore().unwrap();
            assert_eq!(fresh.retained_modules(), 0);
        }
    }
}

/// The operand reservation can cancel restore after the last input record.
/// A retry starts from the original checkpoint.
#[test]
fn cancel_final_reservation() {
    use std::sync::atomic::Ordering::SeqCst;

    struct Stop<'a>(Reader<'a>, &'a Wasm);
    impl willclimb::SnapshotReader for Stop<'_> {
        fn read(&mut self) -> Result<Option<willclimb::Record<'_>>, SnapshotError> {
            let row = self.0.read()?;
            if row.is_none() {
                self.1.local.faults().cancel_reserve =
                    Some(std::sync::Arc::clone(&self.1.local.cancelled));
            }
            Ok(row)
        }
    }

    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let _realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let (saved, stream) = capture(&js);
    let fresh = Wasm::default();
    let mut images = RestoreCatalog::new(&fresh);
    let restored = run(Bridge::restore(
        &mut images,
        policy.clone(),
        limits,
        &saved,
        &mut Stop(Reader(&stream.0), &fresh),
    ));
    assert!(fresh.local.cancelled.swap(false, SeqCst));
    assert_eq!(
        restored.err(),
        Some(SnapshotError::Runtime(Error::Cancelled))
    );
    run(Bridge::restore(
        &mut RestoreCatalog::new(&fresh),
        policy,
        limits,
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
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
    for version in [0, 8, 9, saved.version - 1, saved.version + 1, u32::MAX] {
        let mut bad = saved.clone().into_parts();
        bad.version = version;
        assert_eq!(
            Checkpoint::from_trusted_parts(bad).err(),
            Some(SnapshotError::Version)
        );
    }
    let mut nested = saved.store.clone().into_parts();
    nested.version += 1;
    assert_eq!(
        willclimb::Checkpoint::from_trusted_parts(nested),
        Err(SnapshotError::Version)
    );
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
    let disagree = |parts| {
        let header = Checkpoint::from_trusted_parts(parts).unwrap();
        assert_eq!(check(&header, &stream.0), wrong);
    };
    let mut bad = saved.clone().into_parts();
    bad.capacity += 1;
    disagree(bad);
    let mut bad = saved.clone().into_parts();
    bad.bytes += 1;
    disagree(bad);
    for memory in [0, 8 * (saved.modules + saved.instances)] {
        let mut bad = saved.clone().into_parts();
        let mut nested = bad.store.into_parts();
        nested.memory = memory;
        bad.store = willclimb::Checkpoint::from_trusted_parts(nested).unwrap();
        disagree(bad);
    }
    let mut bad = saved.clone().into_parts();
    bad.modules = usize::MAX / 16;
    disagree(bad);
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
        let mut reader = Reader(&stream.0);
        assert_eq!(
            run(Bridge::restore(
                &mut RestoreCatalog::new(&wasm),
                limit,
                limits,
                &saved,
                &mut reader
            ))
            .err(),
            Some(SnapshotError::Runtime(Error::Limit(resource)))
        );
        assert_eq!(reader.0.len(), stream.0.len());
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
            .bound()
            .unwrap()
            .snapshot(&mut jillclimb_wasm_host::Bounded {
                codec: Stream::default(),
                remaining: 0,
            })
            .err()
    };
    assert!(
        js.bridge
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .bound()
            .is_none()
    );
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
    use willclimb::{EmbeddingLimits, Policy, Store, parse};
    let wasm = Wasm::with_limits(EmbeddingLimits {
        memory_pages: 0,
        ..Default::default()
    });
    let bytes = wat(include_str!("cases/receiving_host_can_allow_growth.wat"));
    let module = parse(&wasm, &bytes, Limits::default()).unwrap();
    let mut store = Store::new(&wasm, Policy::default());
    let instance = run(store.instantiate(&module, |_, _, _| None)).unwrap();
    let mem = store.memory_entry(instance, "mem").unwrap();
    assert_eq!(run(store.memory_grow(mem, 1)), Ok(Growth::Refused));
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
    let mem = resumed
        .memory_entry(resumed.instance(instance.index()).unwrap(), "mem")
        .unwrap();
    assert_eq!(run(resumed.memory_grow(mem, 1)), Ok(Growth::Previous(0)));
    assert_eq!(run(resumed.memory_grow(mem, 1)), Ok(Growth::Refused));
}

/// The final instance list must name the module from each count even when
/// the first two modules contain the same bytes.
#[test]
fn preserve_instance_prefix() {
    struct Swap<'a>(Reader<'a>, &'a Wasm, bool);
    impl willclimb::SnapshotReader for Swap<'_> {
        fn read(&mut self) -> Result<Option<willclimb::Record<'_>>, SnapshotError> {
            let row = self.0.read()?;
            if !self.2 && matches!(row, Some(willclimb::Record::Count(_))) {
                self.1.local.faults().next = Some(Damage::SwapPrefix);
                self.2 = true;
            }
            Ok(row)
        }
    }

    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    // Compile separate copies of the initial JSTag module.
    let (_, initial) = capture(&js);
    let Saved::Bytes(tag) = &initial.0[0] else {
        panic!("missing initial module");
    };
    let src = format!(
        include_str!("cases/preserve_instance_prefix.js.in"),
        tag = tag
    );
    let code = run(compile(&Local, &src, CompileOptions::default(), &policy)).unwrap();
    run(realm.execute(&code)).unwrap();
    let mut output = Output::new(Encoding::Fixed);
    let (js_saved, saved, stream) = paired(&js, &realm, &mut output);
    let ids = |s: &Stream| {
        s.0[saved.modules..saved.modules + saved.instances]
            .iter()
            .map(|r| match r {
                Saved::Count(n) => *n,
                _ => panic!(),
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&stream), [0, 1, 2]);
    let fresh = Wasm::default();
    let mut images = RestoreCatalog::new(&fresh);
    let host = Javascript::new(&fresh, policy.clone(), limits);
    let bridge = run(Bridge::restore(
        &mut images,
        policy.clone(),
        limits,
        &saved,
        &mut Swap(Reader(&stream.0), &fresh, false),
    ));
    assert!(fresh.local.faults().next.is_none());
    let bridge = bridge.unwrap();
    let resumed = run(Realm::restore(
        &host,
        &policy,
        &js_saved,
        &mut output.input(),
    ))
    .unwrap();
    *host.bridge.lock().unwrap() = Some(bridge.trusted_rebind(&resumed, SERVICE).unwrap());
    let (restored, stream2) = capture(&host);
    assert_eq!(saved.store, restored.store);
    assert_eq!(ids(&stream), ids(&stream2));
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

/// Rejecting stable host storage spends parse fuel but leaves the
/// snapshotted module count and the store's memory balance in sync.
#[test]
fn refused_constructor_can_restore() {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let (before, _) = capture(&js);
    wasm.reject_modules
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let source = include_str!("cases/refused_constructor_can_restore.js");
    let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    assert!(matches!(
        run(realm.execute(&code)),
        Err(jillclimb::ExecutionError::Fault(jillclimb::Fault::Host(
            jillclimb_wasm_js_host::Error::Wasm(Error::Allocation)
        )))
    ));
    let (saved, stream) = capture(&js);
    assert_eq!(saved.modules, before.modules);
    let fresh = Wasm::default();
    run(Bridge::restore(
        &mut RestoreCatalog::new(&fresh),
        policy,
        limits,
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
}

/// A valid exception denied operand storage must retain no scratch charge
/// and leave the original tag available in a restorable snapshot.
#[test]
fn refused_operands_can_restore() {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let setup = include_str!("cases/refused_operands_can_restore.js");
    let setup = run(compile(&Local, setup, CompileOptions::default(), &policy)).unwrap();
    run(realm.execute(&setup)).unwrap();
    let source = include_str!("cases/refused_operands_can_restore_2.js");
    let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    wasm.local.faults().next = Some(Damage::RefuseReserve);
    assert!(matches!(
        run(realm.execute(&code)),
        Err(jillclimb::ExecutionError::Fault(jillclimb::Fault::Host(
            jillclimb_wasm_js_host::Error::Wasm(Error::Allocation)
        )))
    ));
    let (saved, stream) = capture(&js);
    assert_eq!(saved.capacity, 0);
    let fresh = Wasm::default();
    run(Bridge::restore(
        &mut RestoreCatalog::new(&fresh),
        policy,
        limits,
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
}

/// Two catalogs can use the same index for different code. Arena replay
/// must fail in a constructor and cannot replace a restored image.
#[test]
fn reject_arena_replay() {
    reject_catalog_fault(false);
}

/// An omitted slot must never publish a reusable module identifier or
/// leak uncharged permanent arena storage on construction or import.
#[test]
fn reject_missing_module_slot() {
    reject_catalog_fault(true);
}

fn reject_catalog_fault(omit: bool) {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let guest = |n| {
        let bytes = wat(&format!(
            include_str!("cases/reject_catalog_fault.wat.in"),
            n = n
        ));
        let src = format!(
            include_str!("cases/reject_catalog_fault.js.in"),
            bytes = bytes
        );
        run(compile(&Local, &src, CompileOptions::default(), &policy)).unwrap()
    };
    let fault = |enabled: bool| {
        if omit {
            wasm.local.faults().omit_row =
                enabled.then(std::any::type_name::<Option<&willclimb::Module<Wasm>>>);
        } else {
            wasm.replay_module
                .store(enabled, std::sync::atomic::Ordering::Relaxed);
        }
    };
    let first = guest(27);
    let second = guest(42);
    let other = Javascript::new(&wasm, policy.clone(), limits);
    let receiver = run(jillclimb_extension_wasm::realm(&other, &policy, SERVICE)).unwrap();
    let (before, _) = capture(&other);
    assert_eq!(run(realm.execute(&first)).unwrap(), Value::Number(27.0));
    let retained = wasm.retained_modules();
    fault(true);
    let result = run(receiver.execute(&second));
    assert!(
        matches!(
            result,
            Err(jillclimb::ExecutionError::Fault(jillclimb::Fault::Host(
                jillclimb_wasm_js_host::Error::Wasm(Error::InvalidState)
            )))
        ),
        "{result:?}"
    );
    let (saved, stream) = capture(&other);
    assert_eq!(saved.modules, before.modules);
    assert_eq!(wasm.retained_modules(), retained);
    assert_eq!(saved.store.memory, before.store.memory);
    assert!(saved.store.fuel > before.store.fuel);
    let fresh = Wasm::default();
    run(Bridge::restore(
        &mut RestoreCatalog::new(&fresh),
        policy.clone(),
        limits,
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
    fault(false);
    // A host fault retires the receiving JS realm. The arena and the
    // independent original realm must still accept a fresh constructor.
    let mut heap = Output::new(Encoding::Fixed);
    let (header, original, source) = paired(&js, &realm, &mut heap);
    assert_eq!(run(realm.execute(&second)).unwrap(), Value::Number(42.0));
    if omit {
        // Restore all module images before omitting the first ordered
        // reference. Constructors can retain more than one image.
        struct OmitInstance<'a>(Reader<'a>, &'a Wasm);
        impl willclimb::SnapshotReader for OmitInstance<'_> {
            fn read(&mut self) -> Result<Option<willclimb::Record<'_>>, SnapshotError> {
                let row = self.0.read()?;
                if matches!(row, Some(willclimb::Record::Count(_))) {
                    self.1.local.faults().skip_after = Some(0);
                }
                Ok(row)
            }
        }
        assert!(original.instances > 0);
        assert_eq!(
            run(Bridge::restore(
                &mut RestoreCatalog::new(&wasm),
                policy.clone(),
                limits,
                &original,
                &mut OmitInstance(Reader(&source.0), &wasm)
            ))
            .err(),
            Some(SnapshotError::Runtime(Error::InvalidState)),
        );
    }
    let retained = wasm.retained_modules();
    fault(true);
    let mut images = RestoreCatalog::new(&wasm);
    let restored = run(Bridge::restore(
        &mut images,
        policy.clone(),
        limits,
        &original,
        &mut Reader(&source.0),
    ));
    if omit {
        assert_eq!(
            restored.err(),
            Some(SnapshotError::Runtime(Error::InvalidState))
        );
    } else {
        // A restored catalog owns its code. Replay in the permanent arena
        // cannot change a captured image or its instance assignment.
        let host = Javascript::new(&wasm, policy.clone(), limits);
        let copy = run(Realm::restore(&host, &policy, &header, &mut heap.input())).unwrap();
        *host.bridge.lock().unwrap() =
            Some(restored.unwrap().trusted_rebind(&copy, SERVICE).unwrap());
        let (checked, records) = capture(&host);
        assert_eq!(checked.modules, original.modules);
        assert_eq!(checked.instances, original.instances);
        let prefix = original.modules + original.instances;
        assert_eq!(records.0[..prefix], source.0[..prefix]);
    }
    assert_eq!(wasm.retained_modules(), retained);
}

/// Catalog parsing and store verification spend one restore allowance.
#[test]
fn one_restore_allowance() {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let source = include_str!("cases/one_restore_allowance.js");
    let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    run(realm.execute(&code)).unwrap();
    let (saved, stream) = capture(&js);
    let mut remaining = limits;
    let mut comparisons = 0;
    for record in &stream.0[..saved.modules] {
        let Saved::Bytes(bytes) = record else {
            panic!("expected catalog image")
        };
        comparisons += bytes.len();
        willclimb::module::parse_metered(
            &wasm,
            bytes,
            &mut remaining,
            &willclimb::CacheLayout::default(),
        )
        .unwrap();
    }
    let catalog = limits.work - remaining.work;
    // Each instance uses a distinct image and has no value records.
    // Restore compares each original image with its saved binary.
    assert_eq!(saved.modules, saved.instances);
    let required = catalog + comparisons;
    let fresh = Wasm::default();
    let restore = |work| {
        let mut credit = policy.clone();
        credit.set(Resource::VerifyWork, Limit::Finite(work));
        run(Bridge::restore(
            &mut RestoreCatalog::new(&fresh),
            credit,
            limits,
            &saved,
            &mut Reader(&stream.0),
        ))
        .err()
    };
    for work in [catalog, required - 1] {
        assert_eq!(
            restore(work),
            Some(SnapshotError::Runtime(Error::Limit(Resource::VerifyWork))),
            "{catalog} catalog units and {comparisons} image comparison units"
        );
    }
    assert_eq!(restore(required), None);
}

/// Losing an uninstantiated catalog entry cannot yield an unrestorable
/// checkpoint. Instance checks alone would miss the lost module.
#[test]
fn reject_erased_catalog() {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let bytes = wat(include_str!("cases/empty_module.wat"));
    let src = format!(
        include_str!("cases/reject_erased_catalog.js.in"),
        bytes = bytes
    );
    let guest = run(compile(&Local, &src, CompileOptions::default(), &policy)).unwrap();
    let (before, _) = capture(&js);
    run(realm.execute(&guest)).unwrap();
    let (saved, stream) = capture(&js);
    assert_eq!(saved.instances, before.instances);
    assert_eq!(saved.modules, before.modules + 1);
    // A temporary short view also omits a module. Reject it before
    // writing any bytes and keep the intact catalog available for retry.
    let mut short = Stream::default();
    wasm.local.faults().shift_on_length = Some(saved.modules);
    let hidden = js
        .bridge
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .bound()
        .unwrap()
        .snapshot(&mut short);
    wasm.local.faults().shift_on_length = None;
    assert_eq!(
        hidden.err(),
        Some(SnapshotError::Runtime(Error::InvalidState))
    );
    assert!(short.0.is_empty());
    let (retry, _) = capture(&js);
    assert_eq!(retry.modules, saved.modules);
    assert_eq!(retry.store, saved.store);
    wasm.local.faults().next = Some(Damage::LoseLast);
    let result = run(realm.execute(&guest));
    assert!(
        matches!(
            result,
            Err(jillclimb::ExecutionError::Fault(jillclimb::Fault::Host(
                jillclimb_wasm_js_host::Error::Wasm(Error::InvalidState)
            )))
        ),
        "{result:?}"
    );
    let mut bad = Stream::default();
    let after = js
        .bridge
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .bound()
        .unwrap()
        .snapshot(&mut bad);
    assert_eq!(
        after.err(),
        Some(SnapshotError::Runtime(Error::InvalidState))
    );
    assert!(bad.0.is_empty());
    let fresh = Wasm::default();
    run(Bridge::restore(
        &mut RestoreCatalog::new(&fresh),
        policy,
        limits,
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
}

/// Uninstantiated handles must also survive a permutation during admission.
#[test]
fn restore_unused_images() {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let bytes = wat(include_str!("cases/empty_module.wat"));
    let src = format!(
        include_str!("cases/restore_unused_images.js.in"),
        bytes = bytes
    );
    let code = run(compile(&Local, &src, CompileOptions::default(), &policy)).unwrap();
    run(realm.execute(&code)).unwrap();
    let mut output = Output::new(Encoding::Fixed);
    let (js_saved, saved, stream) = paired(&js, &realm, &mut output);
    // JSTag is instantiated in slot zero. Exchange only unused slots.
    assert_eq!(saved.instances, 1);
    assert_eq!(saved.modules, 4);
    let fresh = Wasm::default();
    let mut images = RestoreCatalog::new(&fresh);
    let host = Javascript::new(&fresh, policy.clone(), limits);
    // Omission of the last slot must leave the permanent arena empty.
    fresh.local.faults().next = Some(Damage::OmitFourth);
    let mut omitted = RestoreCatalog::new(&fresh);
    let rejected = run(Bridge::restore(
        &mut omitted,
        policy.clone(),
        limits,
        &saved,
        &mut Reader(&stream.0),
    ));
    assert_eq!(
        rejected.err(),
        Some(SnapshotError::Runtime(Error::InvalidState))
    );
    assert_eq!(fresh.retained_modules(), 0);
    fresh.local.faults().next = Some(Damage::SwapMiddle);
    let bridge = run(Bridge::restore(
        &mut images,
        policy.clone(),
        limits,
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
    assert!(fresh.local.faults().next.is_none());
    let resumed = run(Realm::restore(
        &host,
        &policy,
        &js_saved,
        &mut output.input(),
    ))
    .unwrap();
    *host.bridge.lock().unwrap() = Some(bridge.trusted_rebind(&resumed, SERVICE).unwrap());
    let (restored, _) = capture(&host);
    assert_eq!(saved.store, restored.store);
    let load = run(compile(
        &Local,
        include_str!("cases/restore_unused_images.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    run(resumed.execute(&load)).unwrap();
}

/// Reordering unused images cannot silently redirect a guest handle or
/// authenticate a checkpoint containing those images under the wrong IDs.
#[test]
fn recover_reordered_catalog() {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let mut js = Javascript::new(&wasm, policy.clone(), limits);
    js.throw_invalid_state = true;
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let image = |n| {
        wat(&format!(
            include_str!("cases/reject_catalog_fault.wat.in"),
            n = n
        ))
    };
    let guest = |src: &str| run(compile(&Local, src, CompileOptions::default(), &policy)).unwrap();
    let setup = guest(&format!(
        include_str!("cases/recover_reordered_catalog.js.in"),
        image(27),
        image(42)
    ));
    run(realm.execute(&setup)).unwrap();
    let append = guest(include_str!("cases/refused_constructor_can_restore.js"));
    let execute = guest(include_str!("cases/recover_reordered_catalog.js"));
    // Rejecting a short slot must restore the older handles before rollback.
    let (before, _) = capture(&js);
    wasm.local.faults().next = Some(Damage::SwapPair);
    wasm.local.faults().hide_last = Some(before.modules + 1);
    assert!(matches!(
        run(realm.execute(&append)),
        Err(jillclimb::ExecutionError::Exception(v)) if v.raw() == Value::Null
    ));
    assert!(wasm.local.faults().next.is_none());
    assert!(wasm.local.faults().hide_last.is_none());
    // Matching suffix loans must not authorize removing the last issued image.
    wasm.local.faults().hide_leading_append =
        Some(std::any::type_name::<Option<&willclimb::Module<Wasm>>>());
    assert!(matches!(
        run(realm.execute(&append)),
        Err(jillclimb::ExecutionError::Exception(v)) if v.raw() == Value::Null
    ));
    assert!(wasm.local.faults().hide_leading_append.is_none());
    let (saved, _) = capture(&js);
    assert_eq!(before.modules, saved.modules);
    assert_eq!(before.store.memory, saved.store.memory);
    assert!(before.store.fuel < saved.store.fuel);
    assert_eq!(wasm.retained_modules(), before.modules);
    wasm.local.faults().next = Some(Damage::SwapPair);
    run(realm.execute(&append)).unwrap();
    assert!(wasm.local.faults().next.is_none());
    let mut output = Output::new(Encoding::Fixed);
    let (js_saved, saved, stream) = paired(&js, &realm, &mut output);
    let fresh = Wasm::default();
    let mut images = RestoreCatalog::new(&fresh);
    let host = Javascript::new(&fresh, policy.clone(), limits);
    let bridge = run(Bridge::restore(
        &mut images,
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
    assert_eq!(run(realm.execute(&execute)).unwrap(), Value::Number(27.0));
    assert_eq!(run(resumed.execute(&execute)).unwrap(), Value::Number(27.0));
}

/// A complete view at the instance check cannot vouch for a shorter binary
/// when writing the catalog. Reject before serialization and permit retry.
#[test]
fn shortened_catalog_binary() {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let bytes = wat(include_str!("cases/shortened_catalog_binary.wat"));
    let src = format!(
        include_str!("cases/shortened_catalog_binary.js.in"),
        bytes = bytes
    );
    let guest = run(compile(&Local, &src, CompileOptions::default(), &policy)).unwrap();
    run(realm.execute(&guest)).unwrap();
    let (before, initial) = capture(&js);
    let index = initial
        .0
        .iter()
        .position(|record| matches!(record, Saved::Bytes(binary) if binary == &bytes))
        .unwrap();
    let mut short = Stream::default();
    wasm.local.faults().short_once = Some(bytes.len());
    let result = js
        .bridge
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .bound()
        .unwrap()
        .snapshot(&mut short);
    wasm.local.faults().short_once = None;
    assert_eq!(
        result.err(),
        Some(SnapshotError::Runtime(Error::InvalidState))
    );
    assert_eq!(short.0.len(), index);
    let (retry, stream) = capture(&js);
    assert_eq!(before.store, retry.store);
    assert!(matches!(stream.0.get(index), Some(Saved::Bytes(binary)) if *binary == bytes));
    let fresh = Wasm::default();
    run(Bridge::restore(
        &mut RestoreCatalog::new(&fresh),
        policy,
        limits,
        &retry,
        &mut Reader(&stream.0),
    ))
    .unwrap();
}

/// Refusing both a clear and an append must not replay a previous argument.
#[test]
fn no_input_replay() {
    check_replay(include_str!("cases/no_input_replay.js"), 3.0, false);
}

/// Exception payloads cannot retain stale arguments from another invocation.
#[test]
fn no_payload_replay() {
    check_replay(include_str!("cases/no_payload_replay.js"), 2.0, false);
}

/// A failed clear cannot leave an enlarged allocation without a matching charge.
#[test]
fn no_growth_replay() {
    check_replay(include_str!("cases/no_growth_replay.js"), 5.0, true);
}

fn check_replay(source: &str, expected: f64, growth: bool) {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let bytes = wat(include_str!("cases/check_replay.wat"));
    let setup = format!(include_str!("cases/check_replay.js.in"), bytes = bytes);
    let guest = |src: &str| run(compile(&Local, src, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(
        run(realm.execute(&guest(&setup))).unwrap(),
        Value::Number(1.0)
    );
    let mut output = Output::new(Encoding::Fixed);
    let (js_saved, before, original) = paired(&js, &realm, &mut output);
    let reservations = || wasm.local.reservations();
    let count = reservations();
    wasm.local.faults().next = Some(Damage::Replay);
    let result = run(realm.execute(&guest(source)));
    assert_ne!(wasm.local.faults().next.take(), Some(Damage::Replay));
    if !growth {
        assert_eq!(result.unwrap(), Value::Number(expected));
        return;
    }
    assert!(
        matches!(
            result,
            Err(jillclimb::ExecutionError::Fault(jillclimb::Fault::Host(
                jillclimb_wasm_js_host::Error::Wasm(Error::InvalidState)
            )))
        ),
        "{result:?}"
    );
    assert_eq!(reservations(), count);
    let (after, stream) = capture(&js);
    assert_eq!(original.0, stream.0);
    assert_eq!(after.capacity, before.capacity);
    assert_eq!(after.store.memory, before.store.memory);
    assert!(after.store.fuel > before.store.fuel);
    let fresh = Wasm::default();
    run(Bridge::restore(
        &mut RestoreCatalog::new(&fresh),
        policy.clone(),
        limits,
        &after,
        &mut Reader(&stream.0),
    ))
    .unwrap();
    // A host fault retires the JS realm. Retry from its original capture pair.
    let mut images = RestoreCatalog::new(&fresh);
    let host = Javascript::new(&fresh, policy.clone(), limits);
    let bridge = run(Bridge::restore(
        &mut images,
        policy.clone(),
        limits,
        &before,
        &mut Reader(&original.0),
    ))
    .unwrap();
    let realm = run(Realm::restore(
        &host,
        &policy,
        &js_saved,
        &mut output.input(),
    ))
    .unwrap();
    *host.bridge.lock().unwrap() = Some(bridge.trusted_rebind(&realm, SERVICE).unwrap());
    assert_eq!(
        run(realm.execute(&guest(source))).unwrap(),
        Value::Number(expected)
    );
}

/// A matching private function slot in a different restored JS heap cannot authorize this store.
#[test]
fn foreign_js_checkpoint() {
    let policy = conformance_policy();
    let limits = Limits::default();
    let [a, b, fresh] = [Wasm::default(), Wasm::default(), Wasm::default()];
    let host = Javascript::new(&a, policy.clone(), limits);
    let peer = Javascript::new(&b, policy.clone(), limits);
    let original = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let other = run(jillclimb_extension_wasm::realm(&peer, &policy, SERVICE)).unwrap();
    let mut data = Output::new(Encoding::Fixed);
    let js_saved = other.snapshot(&mut data).unwrap();
    let mut local = Output::new(Encoding::Fixed);
    let (_, saved, stream) = paired(&host, &original, &mut local);
    let mut rejected_heap = Output::new(Encoding::Fixed);
    let mut rejected = Stream::default();
    assert!(matches!(
        host.bridge
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .bound()
            .unwrap()
            .snapshot_pair(&other, &mut rejected_heap, &mut rejected),
        Err(jillclimb_extension_wasm::PairError::Wasm(
            SnapshotError::Identity
        ))
    ));
    assert_eq!(rejected_heap.bytes().len(), 0);
    assert!(rejected.0.is_empty());
    assert_eq!(saved.binding, capture(&peer).0.binding);
    let mut images = RestoreCatalog::new(&fresh);
    let destination = Javascript::new(&fresh, policy.clone(), limits);
    let copy = run(Realm::restore(
        &destination,
        &policy,
        &js_saved,
        &mut data.input(),
    ))
    .unwrap();
    assert!(original.extension_owner().unwrap() != copy.extension_owner().unwrap());
    let bridge = run(Bridge::restore(
        &mut images,
        policy.clone(),
        limits,
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
    assert!(bridge.trusted_rebind(&copy, SERVICE).is_err());
}

/// Two captures may be byte-identical, but a grant is specific to one capture.
#[test]
fn same_host_wrong_capture() {
    let policy = conformance_policy();
    let limits = Limits::default();
    let [wasm, fresh] = [Wasm::default(), Wasm::default()];
    let host = Javascript::new(&wasm, policy.clone(), limits);
    let original = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let mut data = Output::new(Encoding::Fixed);
    let (first, saved, stream) = paired(&host, &original, &mut data);
    let mut next = Output::new(Encoding::Fixed);
    let second = original.snapshot(&mut next).unwrap();
    assert_eq!(data.bytes(), next.bytes());
    assert_eq!(first.bytes(), second.bytes());
    let mut images = RestoreCatalog::new(&fresh);
    let destination = Javascript::new(&fresh, policy.clone(), limits);
    let copy = run(Realm::restore(
        &destination,
        &policy,
        &second,
        &mut next.input(),
    ))
    .unwrap();
    let bridge = run(Bridge::restore(
        &mut images,
        policy.clone(),
        limits,
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
    assert!(bridge.trusted_rebind(&copy, SERVICE).is_err());
}

/// A persisted grant belongs to one decode of the authenticated pair.
/// In-memory headers cannot use the raw-slot recovery path.
#[test]
fn persisted_service_pair() {
    let policy = conformance_policy();
    let limits = Limits::default();
    let [wasm, fresh] = [Wasm::default(), Wasm::default()];
    let host = Javascript::new(&wasm, policy.clone(), limits);
    let original = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let mut data = Output::new(Encoding::Varint);
    let (js, saved, stream) = paired(&host, &original, &mut data);
    let parts = saved.into_parts();
    let mut images = RestoreCatalog::new(&fresh);
    let dest = Javascript::new(&fresh, policy.clone(), limits);
    let decode =
        || jillclimb::Checkpoint::from_trusted_parts(&dest, js.budget(), js.bytes()).unwrap();
    let recovered = decode();
    let copy = run(Realm::restore(
        &dest,
        &policy,
        &recovered,
        &mut data.input(),
    ))
    .unwrap();
    let pair = |metadata: &jillclimb::StoredCheckpoint| {
        Checkpoint::from_trusted_pair(parts.clone(), metadata).unwrap()
    };
    let mut rejected = RestoreCatalog::new(&fresh);
    let mut cancelled = RestoreCatalog::new(&fresh);
    assert!(
        load_pair(
            &mut rejected,
            policy.clone(),
            limits,
            &pair(&decode()),
            &stream
        )
        .trusted_rebind(&copy, SERVICE)
        .is_err()
    );
    // A stopped peer cannot consume the only JS service grant.
    let stopped = load_pair(
        &mut cancelled,
        policy.clone(),
        limits,
        &pair(&recovered),
        &stream,
    );
    let signal = &fresh.local.cancelled;
    signal.store(true, std::sync::atomic::Ordering::SeqCst);
    let refused = stopped.trusted_rebind(&copy, SERVICE);
    signal.store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(matches!(
        refused,
        Err(jillclimb::ExecutionError::Fault(
            jillclimb::Fault::Cancelled
        ))
    ));
    let live = load_pair(
        &mut images,
        policy.clone(),
        limits,
        &pair(&recovered),
        &stream,
    )
    .trusted_rebind(&copy, SERVICE)
    .unwrap();
    *dest.bridge.lock().unwrap() = Some(live);
    let check = run(compile(
        &Local,
        include_str!("cases/persisted_service_pair.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(run(copy.execute(&check)).unwrap(), Value::Boolean(true));
}

/// Replaying an earlier Wasm store in a running JS heap would rewind guest
/// writes. Another restore of the same pair can independently claim its service.
#[test]
fn reject_second_service_claim() {
    let policy = conformance_policy();
    let limits = Limits::default();
    let [wasm, fresh] = [Wasm::default(), Wasm::default()];
    let host = Javascript::new(&wasm, policy.clone(), limits);
    let original = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let program = |s: &str| run(compile(&Local, s, CompileOptions::default(), &policy)).unwrap();
    let module = wat(include_str!("cases/reject_second_service_claim.wat"));
    let init = program(&format!(
        include_str!("cases/reject_second_service_claim.js.in"),
        module = module
    ));
    let inc = program(include_str!("cases/reject_second_service_claim.js"));
    run(original.execute(&init)).unwrap();
    let mut data = Output::new(Encoding::Fixed);
    let (js, saved, stream) = paired(&host, &original, &mut data);
    for _ in 0..2 {
        let mut images = RestoreCatalog::new(&fresh);
        let mut replay = RestoreCatalog::new(&fresh);
        let dest = Javascript::new(&fresh, policy.clone(), limits);
        let copy = run(Realm::restore(&dest, &policy, &js, &mut data.input())).unwrap();
        let first = load_pair(&mut images, policy.clone(), limits, &saved, &stream)
            .trusted_rebind(&copy, SERVICE)
            .unwrap();
        *dest.bridge.lock().unwrap() = Some(first);
        assert_eq!(run(copy.execute(&inc)).unwrap(), Value::Number(1.0));
        if let Ok(old) = load_pair(&mut replay, policy.clone(), limits, &saved, &stream)
            .trusted_rebind(&copy, SERVICE)
        {
            *dest.bridge.lock().unwrap() = Some(old);
            panic!("replayed service returned {:?}", run(copy.execute(&inc)));
        }
        assert_eq!(run(copy.execute(&inc)).unwrap(), Value::Number(2.0));
    }
}

/// An omitted catalog row cannot supply code after a retry at the same index.
#[test]
fn reject_abandoned_catalog_image() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let mut js = Javascript::new(&wasm, policy.clone(), Limits::default());
    js.throw_invalid_state = true;
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let guest = |src: &str| run(compile(&Local, src, CompileOptions::default(), &policy)).unwrap();
    let image = |n| {
        let bytes = wat(&format!(
            include_str!("cases/reject_catalog_fault.wat.in"),
            n = n
        ));
        guest(&format!(
            include_str!("cases/reject_abandoned_catalog_image.js.in"),
            bytes = bytes
        ))
    };
    let extra = guest(include_str!("cases/refused_constructor_can_restore.js"));
    run(realm.execute(&extra)).unwrap();
    let (before, _) = capture(&js);
    assert_eq!(before.modules, 2);
    wasm.local.faults().omit_row = Some(std::any::type_name::<Option<&willclimb::Module<Wasm>>>());
    wasm.local.faults().late_replay = true;
    assert!(matches!(
        run(realm.execute(&image(27))),
        Err(jillclimb::ExecutionError::Exception(v)) if v.raw() == Value::Null
    ));
    let (after, _) = capture(&js);
    assert_eq!(after.modules, before.modules);
    assert_eq!(after.store.memory, before.store.memory);
    assert!(after.store.fuel > before.store.fuel);

    run(realm.execute(&image(42))).unwrap();
    let execute = guest(include_str!("cases/reject_abandoned_catalog_image.js"));
    let (saved, stream) = capture(&js);
    // The replay destroys an earlier image. Refuse before permanent storage.
    let retained = wasm.retained_modules();
    assert!(matches!(
        run(realm.execute(&extra)),
        Err(jillclimb::ExecutionError::Exception(v)) if v.raw() == Value::Null
    ));
    assert_eq!(wasm.retained_modules(), retained);
    assert!(!wasm.local.faults().late_replay);
    let result = run(realm.execute(&execute));
    assert!(
        matches!(
            &result,
            Err(jillclimb::ExecutionError::Exception(v)) if v.raw() == Value::Null
        ),
        "{result:?}"
    );
    let bad = js
        .bridge
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .bound()
        .unwrap()
        .snapshot(&mut Stream::default());
    assert_eq!(bad.err(), Some(SnapshotError::Runtime(Error::InvalidState)));
    let fresh = Wasm::default();
    run(Bridge::restore(
        &mut RestoreCatalog::new(&fresh),
        policy.clone(),
        Limits::default(),
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
}

/// A newly allocated externref cannot replace one held across restore.
#[test]
fn stale_externrefs() {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let guest = |src: &str| run(compile(&Local, src, CompileOptions::default(), &policy)).unwrap();
    run(realm.execute(&guest(include_str!("cases/stale_externrefs.js")))).unwrap();
    let mut data = Output::new(Encoding::Fixed);
    let _earlier = realm.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
    run(realm.execute(&guest(include_str!("cases/stale_externrefs_2.js")))).unwrap();
    let (first, saved, stream) = paired(&js, &realm, &mut data);
    let fresh = Wasm::default();
    let mut images = RestoreCatalog::new(&fresh);
    let dest = Javascript::new(&fresh, policy.clone(), limits);
    let copy = run(Realm::restore(&dest, &policy, &first, &mut data.input())).unwrap();
    let bridge = run(Bridge::restore(
        &mut images,
        policy.clone(),
        limits,
        &saved,
        &mut Reader(&stream.0),
    ))
    .unwrap();
    *dest.bridge.lock().unwrap() = Some(bridge.trusted_rebind(&copy, SERVICE).unwrap());
    let r = run(copy.execute(&guest(include_str!("cases/stale_externrefs_3.js")))).unwrap();
    assert_eq!(r, Value::Number(2.0));
}

/// The private mirror from before growth must not overwrite the newer Wasm
/// bytes. Even zero growth detaches the old view while keeping its size.
#[test]
fn growth_preserves_paired_mirrors() {
    for delta in [0, 1] {
        check_growth_mirror(delta);
    }
}

fn check_growth_mirror(delta: u32) {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let guest = |src: &str| run(compile(&Local, src, CompileOptions::default(), &policy)).unwrap();
    let bytes = wat(include_str!("cases/check_growth_mirror.wat"));
    let setup = guest(&format!(
        include_str!("cases/check_growth_mirror.js.in"),
        bytes = bytes
    ));
    assert_eq!(run(realm.execute(&setup)).unwrap(), Value::Number(1011.0));
    let mut old_js = Output::new(Encoding::Fixed);
    let early = paired(&js, &realm, &mut old_js);
    let change = guest(&format!(
        include_str!("cases/check_growth_mirror_2.js.in"),
        delta = delta
    ));
    assert_eq!(run(realm.execute(&change)).unwrap(), Value::Number(2022.0));
    let mut new_js = Output::new(Encoding::Fixed);
    let late = paired(&js, &realm, &mut new_js);
    let read = guest(include_str!("cases/check_growth_mirror.js"));
    for ((selected, saved, stream), data, other, expected) in [
        (&early, &old_js, &late, 1011.0),
        (&late, &new_js, &early, 2022.0),
    ] {
        let fresh = Wasm::default();
        let mut images = RestoreCatalog::new(&fresh);
        let host = Javascript::new(&fresh, policy.clone(), limits);
        let restored = run(Realm::restore(&host, &policy, selected, &mut data.input())).unwrap();
        let (_, mismatched, wrong) = other;
        let mut rejected_images = RestoreCatalog::new(&fresh);
        let rejected = run(Bridge::restore(
            &mut rejected_images,
            policy.clone(),
            limits,
            mismatched,
            &mut Reader(&wrong.0),
        ))
        .unwrap();
        assert!(rejected.trusted_rebind(&restored, SERVICE).is_err());
        let bridge = run(Bridge::restore(
            &mut images,
            policy.clone(),
            limits,
            saved,
            &mut Reader(&stream.0),
        ))
        .unwrap();
        *host.bridge.lock().unwrap() = Some(bridge.trusted_rebind(&restored, SERVICE).unwrap());
        assert_eq!(
            run(restored.execute(&read)).unwrap(),
            Value::Number(expected)
        );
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
    let realm = Realm::new(&js, &policy);
    let binding = jillclimb::HostBinding::Function {
        arity: 1,
        service: SERVICE,
    };
    // Leave an unreachable slot before the service so collection moves it.
    let discard = include_str!("cases/discard_buffer.js");
    let code = run(compile(&Local, discard, CompileOptions::default(), &policy)).unwrap();
    run(realm.execute(&code)).unwrap();
    // Keep a second slot until restore so the service moves again before regrant.
    let temporary = run(realm.execute_owned_object(&code)).unwrap().unwrap();
    let function = run(realm.install_extension("WebAssembly", binding)).unwrap();
    let old = realm.object_handle(&function).unwrap();
    let bytes = wat(include_str!("cases/memory_mirror_ownership.wat"));
    let setup = format!(
        include_str!("cases/memory_mirror_ownership.js.in"),
        bytes = bytes
    );
    let code = run(compile(&Local, &setup, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));

    let mut output = Output::new(Encoding::Fixed);
    // The host can transfer its own alias without consuming the service.
    let transfer = function.try_clone().unwrap().persist().unwrap();
    assert_eq!(transfer, function.key());
    drop(realm.claim_object(transfer).unwrap());
    assert!(matches!(
        realm.claim(transfer),
        Err(jillclimb::ExecutionError::Fault(
            jillclimb::Fault::InvalidState
        ))
    ));
    // Save one transfer in addition to the live alias and the private service.
    assert_eq!(function.try_clone().unwrap().persist().unwrap(), transfer);
    let (js_saved, saved, stream) = paired(&js, &realm, &mut output);
    let alias = js_saved.object(function.key()).unwrap();
    assert_ne!(old.id(), realm.object_handle(&function).unwrap().id());
    assert!(matches!(
        realm.retain_object(old),
        Err(jillclimb::ExecutionError::Fault(
            jillclimb::Fault::InvalidState
        ))
    ));
    drop(function);
    let fresh = Wasm::default();
    let mut images = RestoreCatalog::new(&fresh);
    let release_key = std::sync::OnceLock::new();
    let mut host = Javascript::new(&fresh, policy.clone(), limits);
    host.release = Some(&release_key);
    let bridge = run(Bridge::restore(
        &mut images,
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
    let early = resumed.restored_object(alias).unwrap();
    // Neither live key may take the saved alias or the service's regrant.
    for key in [transfer, early.key()] {
        assert!(matches!(
            resumed.claim_object(key),
            Err(jillclimb::ExecutionError::Fault(
                jillclimb::Fault::InvalidState
            ))
        ));
    }
    // A host cancellation may remove only the local transfer, even if a
    // saved alias and the service regrant name the same root.
    release_key.set(early.key()).unwrap();
    let cancel = install_cancel(&resumed);
    assert_eq!(early.try_clone().unwrap().persist().unwrap(), early.key());
    assert_eq!(cancel(), Value::Boolean(true));
    assert_eq!(cancel(), Value::Boolean(false));
    let before = resumed.object_handle(&early).unwrap().id();
    let temporary = js_saved.object(temporary.key()).unwrap();
    drop(resumed.restored_object(temporary).unwrap());
    resumed.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
    assert_ne!(resumed.object_handle(&early).unwrap().id(), before);
    drop(early);
    *host.bridge.lock().unwrap() = Some(bridge.trusted_rebind(&resumed, SERVICE).unwrap());

    // The captured host reference and the service each needed one claim.
    drop(resumed.restored_value(alias).unwrap());
    assert_eq!(cancel(), Value::Boolean(false));
    assert!(matches!(
        resumed.restored_value(alias),
        Err(jillclimb::ExecutionError::Fault(
            jillclimb::Fault::InvalidState
        ))
    ));
    let check = include_str!("cases/memory_mirror_ownership.js");
    let check = run(compile(&Local, check, CompileOptions::default(), &policy)).unwrap();
    let live = run(realm.execute(&check)).unwrap();
    let restored = run(resumed.execute(&check)).unwrap();
    assert_eq!(
        (live, restored),
        (Value::Boolean(true), Value::Boolean(true))
    );
}

fn install_cancel(realm: &Realm<'_, Javascript<'_>>) -> impl Fn() -> Value {
    let release = run(realm.install(
        None,
        "cancel",
        jillclimb::HostBinding::Function {
            arity: 0,
            service: jillclimb_wasm_js_host::RELEASE,
        },
    ))
    .unwrap();
    let release = realm.retain_object(release).unwrap();
    move || {
        run(realm.call(
            realm.object_handle(&release).unwrap(),
            ValueHandle::Undefined,
            &[],
        ))
        .unwrap()
        .raw()
    }
}

/// An unchanged size still retires the view before returning to the host.
#[test]
fn forged_retirement_reply() {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let guest = |src: &str| run(compile(&Local, src, CompileOptions::default(), &policy)).unwrap();
    let setup = guest(include_str!(
        "cases/discarded_retirement_cannot_resume_with_a_stale_peer.js"
    ));
    run(realm.execute(&setup)).unwrap();
    let mut output = Output::new(Encoding::Fixed);
    let (heap, store, stream) = paired(&js, &realm, &mut output);
    let grow = guest(include_str!(
        "cases/discarded_retirement_cannot_resume_with_a_stale_peer_2.js"
    ));
    // A plausible uncommitted size cannot acknowledge growth.
    *js.fault.lock().unwrap() = Some(RefreshFault::SkipGrowth);
    assert!(matches!(
        run(realm.execute(&grow)),
        Err(jillclimb::ExecutionError::Fault(
            jillclimb::Fault::InvalidState
        ))
    ));
    assert!(js.fault.lock().unwrap().is_none());
    let wasm = Wasm::default();
    let mut images = RestoreCatalog::new(&wasm);
    let dest = Javascript::new(&wasm, policy.clone(), limits);
    let bridge = run(Bridge::restore(
        &mut images,
        policy.clone(),
        limits,
        &store,
        &mut Reader(&stream.0),
    ))
    .unwrap();
    let copy = run(Realm::restore(&dest, &policy, &heap, &mut output.input())).unwrap();
    *dest.bridge.lock().unwrap() = Some(bridge.trusted_rebind(&copy, SERVICE).unwrap());
    // After commit, replacing the reply cannot change the result or revive the alias.
    *dest.fault.lock().unwrap() = Some(RefreshFault::ReplaceGrowth);
    assert_eq!(run(copy.execute(&grow)).unwrap(), Value::Number(19.0));
    assert!(dest.fault.lock().unwrap().is_none());
}

fn script(realm: &Realm<'_, Javascript<'_>>, source: &str) -> ValueHandle {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &conformance_policy(),
    ))
    .unwrap();
    run(realm.execute_value(&code)).unwrap()
}

fn with_imports(setup: &[&str], test: impl Fn(&Realm<'_, Javascript<'_>>)) {
    with_pair(setup, |realm, _| test(realm));
}

fn with_pair(setup: &[&str], test: impl Fn(&Realm<'_, Javascript<'_>>, &Javascript<'_>)) {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits).with_imports();
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    for source in setup {
        script(&realm, source);
    }
    with_restored_pair(&js, &realm, |resumed, host, _| {
        test(&realm, &js);
        test(resumed, host);
    });
}

fn with_restored_pair(
    js: &Javascript<'_>,
    realm: &Realm<'_, Javascript<'_>>,
    test: impl FnOnce(&Realm<'_, Javascript<'_>>, &Javascript<'_>, &jillclimb::CapturedCheckpoint),
) {
    let policy = conformance_policy();
    let limits = Limits::default();
    let mut output = Output::new(Encoding::Fixed);
    let (js_saved, saved, stream) = paired(js, realm, &mut output);
    let fresh = Wasm::default();
    let mut images = RestoreCatalog::new(&fresh);
    let host = Javascript::new(&fresh, policy.clone(), limits).with_imports();
    let bridge = run(Bridge::restore(
        &mut images,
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

    test(&resumed, &host, &js_saved);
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
    with_imports(&[TABLE_IMPORT], |realm| {
        let source = include_str!("cases/wasm_adapter_forwards_guest_referrer.js");
        script(realm, source);
        check_referrer(realm, source);
    });
}

/// Replacing a strict tail caller with an adapter preserves the defining
/// script, even when the older guest frame belongs to a different script.
#[test]
fn wasm_adapter_forwards_tail_referrer() {
    with_imports(&[TABLE_IMPORT], |realm| {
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
    with_imports(&[TABLE_IMPORT], |realm| {
        let ValueHandle::Object(get) = script(
            realm,
            include_str!("cases/wasm_adapter_cannot_supply_detached_referrer.js"),
        ) else {
            panic!()
        };
        let outcome = run(realm.call(get, ValueHandle::Undefined, &[]));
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
    with_imports(&[TABLE_IMPORT], |realm| {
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
        (include_str!("cases/empty.js"), direct, direct),
        (tail, include_str!("cases/invoke_make.js"), tail),
    ] {
        with_imports(&[&setup, before, invoke], |realm| {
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
    with_pair(
        &[&setup, include_str!("cases/namespace_jobs.js")],
        |realm, _| {
            while run(realm.run_next_job()).unwrap() {}
            let outcome = script(realm, include_str!("cases/namespace_done.js"));
            assert_eq!(outcome.raw(), Value::Boolean(true));
        },
    );
}

fn skipped_read(fault: RefreshFault) {
    let policy = conformance_policy();
    let compile = |s: &str| run(compile(&Local, s, CompileOptions::default(), &policy)).unwrap();
    let prime = compile(include_str!("cases/prime_scalar_read.js"));
    let check = compile(include_str!("cases/skipped_scalar_read.js"));
    with_pair(
        &[include_str!("cases/prepare_scalar_read.js")],
        |realm, host| {
            assert_eq!(run(realm.execute(&prime)).unwrap(), Value::Boolean(true));
            *host.fault.lock().unwrap() = Some(fault);
            assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
        },
    );
}

/// A skipped read of a null table entry cannot return its neighbor's externref.
#[test]
fn skipped_table_read() {
    skipped_read(RefreshFault::Refused(Method::TableGet));
}

/// A skipped i32 global read cannot return the last table entry.
#[test]
fn skipped_global_read() {
    skipped_read(RefreshFault::Refused(Method::GlobalValue));
}

/// A refused refresh after shared growth preserves the new Wasm suffix,
/// later writes to old JS aliases and the ability to retry after restore.
#[test]
fn refused_shared_refresh() {
    shared_refresh(RefreshFault::Refused(Method::MemoryBuffer));
}

/// Restoring after a lost reply preserves later writes through the old shared view.
#[test]
fn lost_shared_refresh_reply() {
    shared_refresh(RefreshFault::Lost(Method::MemoryBuffer));
}

/// Old shared aliases and the new page remain writable after a lost getter.
#[test]
fn shared_suffix_after_lost_getter() {
    let module = wat(include_str!("cases/shared_refresh.wat"));
    let setup = format!(include_str!("cases/shared_refresh.js.in"), module = module);
    retry_refresh(
        RefreshFault::Lost(Method::MemoryBuffer),
        &setup,
        include_str!("cases/write_shared_suffix.js"),
        include_str!("cases/write_shared_suffix_resume.js"),
    );
}

/// A skipped first link cannot register a local buffer as a shared group.
#[test]
fn skipped_initial_shared_alias() {
    let module = wat(include_str!("cases/skipped_initial_shared_alias.wat"));
    let setup = format!(
        include_str!("cases/skipped_initial_shared_alias.js.in"),
        module = module
    );
    retry_refresh(
        RefreshFault::Refused(Method::MemoryBuffer),
        &setup,
        include_str!("cases/refused_memory_buffer.js"),
        include_str!("cases/skipped_initial_shared_alias_retry.js"),
    );
}

fn shared_refresh(fault: RefreshFault) {
    let module = wat(include_str!("cases/shared_refresh.wat"));
    let setup = format!(include_str!("cases/shared_refresh.js.in"), module = module);
    let failure = include_str!("cases/shared_refresh_2.js");
    retry_refresh(
        fault,
        &setup,
        failure,
        include_str!("cases/shared_refresh_3.js"),
    );
}

/// After a completed refresh loses its reply, a private edit survives
/// retry through the getter or the next entry, including after restore.
#[test]
fn lost_private_refresh_reply() {
    let module = wat(include_str!("cases/lost_private_refresh_reply.wat"));
    let setup = format!(
        include_str!("cases/skipped_transfer_around_guest_entry.js.in"),
        module = module
    );
    retry_refresh(
        RefreshFault::Lost(Method::Function),
        &setup,
        include_str!("cases/lost_private_refresh_reply.js"),
        include_str!("cases/lost_private_refresh_reply_2.js"),
    );
}

/// An active element may expose a callback even if the embedding host
/// loses the instance reply. A new import cannot reuse that callback slot.
#[test]
fn lost_instance_reply_keeps_callback() {
    let module = wat(include_str!("cases/lost_instance_reply_keeps_callback.wat"));
    let setup = format!(
        include_str!("cases/lost_instance_reply_keeps_callback.js.in"),
        module = module
    );
    let fault = RefreshFault::Lost(Method::Instance);
    retry_refresh(
        fault,
        &setup,
        include_str!("cases/lost_instance_reply_keeps_callback.js"),
        include_str!("cases/lost_instance_reply_keeps_callback_2.js"),
    );
}

/// A refusal before native entry consumes neither a callback nor an external key.
#[test]
fn refused_instance_preserves_keys() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let bytes = wat(include_str!("cases/refused_instance_preserves_keys.wat"));
    let setup = format!(
        include_str!("cases/refused_instance_preserves_keys.js.in"),
        bytes = bytes
    );
    let compile = |s: &str| run(compile(&Local, s, CompileOptions::default(), &policy)).unwrap();
    run(realm.execute(&compile(&setup))).unwrap();
    *js.fault.lock().unwrap() = Some(RefreshFault::Refused(Method::Instance));
    let retry = compile(include_str!("cases/refused_instance_preserves_keys.js"));
    run(realm.execute(&retry)).unwrap();
    let (_, stream) = capture(&js);
    let mut callbacks = Vec::new();
    let mut refs = Vec::new();
    for record in &stream.0 {
        match record {
            Saved::Binding(willclimb::Binding::Host(key)) => callbacks.push(*key),
            Saved::Value(willclimb::Value::Ref(willclimb::Reference::Extern(key))) => {
                refs.push(*key)
            }
            _ => {}
        }
    }
    assert_eq!(callbacks, [callbacks[0], callbacks[0] + 1]);
    assert_eq!(refs, [0, 1]);
}

/// The first table still names its own external object after another
/// instantiation and after the pair is restored without the original host.
#[test]
fn lost_instance_reply_keeps_externref() {
    let module = wat(include_str!(
        "cases/lost_instance_reply_keeps_externref.wat"
    ));
    let setup = format!(
        include_str!("cases/lost_instance_reply_keeps_externref.js.in"),
        module = module
    );
    retry_refresh(
        RefreshFault::Lost(Method::Instance),
        &setup,
        include_str!("cases/lost_instance_reply_keeps_externref.js"),
        include_str!("cases/lost_instance_reply_keeps_externref_2.js"),
    );
}

/// A host exception after a committed call must also refresh and detach.
#[test]
fn lost_entry_reply() {
    interrupted_entry(RefreshFault::Lost(Method::Function));
}

/// A private zero grow retires the old view before the caller sees a throw.
#[test]
fn wasm_zero_growth_before_lost_reply() {
    let module = wat(include_str!(
        "cases/refused_private_detach_after_zero_growth.wat"
    ));
    let setup = format!(
        include_str!("cases/refused_private_detach_after_zero_growth.js.in"),
        module = module
    );
    retry_refresh(
        RefreshFault::Lost(Method::Function),
        &setup,
        include_str!("cases/refused_private_detach_after_zero_growth.js"),
        include_str!("cases/refused_private_detach_after_zero_growth_2.js"),
    );
}

/// Guest properties cannot authorize a stale alias after a lost growth reply.
#[test]
fn lost_growth_with_shadowed_detached() {
    let module = wat(include_str!(
        "cases/skipped_private_detach_after_growth.wat"
    ));
    let setup = format!(
        include_str!("cases/skipped_private_detach_after_growth.js.in"),
        module = module
    );
    retry_refresh(
        RefreshFault::Lost(Method::MemoryGrow),
        &setup,
        include_str!("cases/skipped_private_detach_after_growth.js"),
        include_str!("cases/skipped_private_detach_after_growth_2.js"),
    );
}

fn interrupted_entry(fault: RefreshFault) {
    let module = wat(include_str!("cases/interrupted_entry.wat"));
    let setup = format!(
        include_str!("cases/interrupted_entry.js.in"),
        module = module
    );
    retry_refresh(
        fault,
        &setup,
        include_str!("cases/interrupted_entry.js"),
        include_str!("cases/interrupted_entry_2.js"),
    );
}

fn retry_refresh(fault: impl Into<Option<RefreshFault>>, setup: &str, fail: &str, retry: &str) {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let compile = |s: &str| run(compile(&Local, s, CompileOptions::default(), &policy)).unwrap();
    let setup = compile(setup);
    run(realm.execute(&setup)).unwrap();
    *js.fault.lock().unwrap() = fault.into();
    let fail = compile(fail);
    run(realm.execute(&fail)).unwrap();
    assert!(js.fault.lock().unwrap().is_none());
    let mut output = Output::new(Encoding::Fixed);
    let (js_saved, saved, stream) = paired(&js, &realm, &mut output);
    let fresh = Wasm::default();
    let mut images = RestoreCatalog::new(&fresh);
    let host = Javascript::new(&fresh, policy.clone(), limits);
    let bridge = run(Bridge::restore(
        &mut images,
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
    assert_eq!(capture(&host).0.store.fuel, saved.store.fuel);
    let retry = compile(retry);
    assert_eq!(run(realm.execute(&retry)).unwrap(), Value::Number(42.0));
    let read = compile(include_str!("cases/retry_refresh.js"));
    assert_eq!(run(resumed.execute(&read)).unwrap(), Value::Number(42.0));
    assert_eq!(run(resumed.execute(&retry)).unwrap(), Value::Number(42.0));
}

/// Refusal and lost zero-growth replies have different detachment outcomes.
#[test]
fn interrupted_wide_growth() {
    let module = wat(include_str!(
        "cases/lost_private_generation_after_growth.wat"
    ));
    let setup = format!(
        include_str!("cases/lost_private_generation_after_growth.js.in"),
        module = module
    );
    // Preserve the native RangeError and the return value on a zero grow.
    retry_refresh(
        None,
        &setup,
        include_str!("cases/lost_private_generation_after_growth_failure.js"),
        include_str!("cases/lost_private_generation_after_growth_retry.js"),
    );
    retry_refresh(
        None,
        &setup,
        include_str!("cases/lost_private_generation_after_growth_second_failure.js"),
        include_str!("cases/lost_private_generation_after_growth_second_retry.js"),
    );
    retry_refresh(
        RefreshFault::Refused(Method::MemoryGrow),
        &setup,
        include_str!("cases/refused_growth.js"),
        include_str!("cases/lost_private_generation_after_growth_retry.js"),
    );
    retry_refresh(
        RefreshFault::Lost(Method::MemoryGrow),
        &setup,
        include_str!("cases/thrown_private_generation.js"),
        include_str!("cases/lost_private_generation_after_growth_second_retry.js"),
    );
}

/// A refused getter after Wasm growth cannot revive the detached private view.
#[test]
fn refused_getter_after_wasm_growth() {
    let module = wat(include_str!("cases/stale_page_count_after_growth.wat"));
    let setup = format!(
        include_str!("cases/stale_page_count_after_growth.js.in"),
        module = module
    );
    retry_refresh(
        RefreshFault::Refused(Method::MemoryBuffer),
        &setup,
        include_str!("cases/refused_memory_buffer.js"),
        include_str!("cases/stale_page_count_after_growth_retry.js"),
    );
}

/// A refusal leaves writes pending. A lost reply keeps the committed effect.
#[test]
fn interrupted_entry_mirrors() {
    let module = wat(include_str!(
        "cases/skipped_transfer_around_guest_entry.wat"
    ));
    let setup = format!(
        include_str!("cases/skipped_transfer_around_guest_entry.js.in"),
        module = module
    );
    retry_refresh(
        RefreshFault::Refused(Method::Function),
        &setup,
        include_str!("cases/skipped_transfer_around_guest_entry_failure.js"),
        include_str!("cases/skipped_transfer_around_guest_entry_retry.js"),
    );
    retry_refresh(
        RefreshFault::Lost(Method::Function),
        &setup,
        include_str!("cases/skipped_transfer_around_guest_entry_second_failure.js"),
        include_str!("cases/skipped_transfer_around_guest_entry_second_retry.js"),
    );
}

/// A failed first getter retries the same native binding even when the
/// host completed the transfer before throwing. Growth must work too.
#[test]
fn first_refresh_retry() {
    retry_first_getter(
        [
            RefreshFault::Refused(Method::MemoryBuffer),
            RefreshFault::Lost(Method::MemoryBuffer),
        ],
        include_str!("cases/refresh_null.raw.js"),
    );
}

fn retry_first_getter<const N: usize>(faults: [RefreshFault; N], expected: &str) {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    for shared in [false, true] {
        let source = format!(
            include_str!("cases/retry_first_getter.js.in"),
            shared = shared,
            expected = expected
        );
        let code = run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
        for fault in faults {
            *js.fault.lock().unwrap() = Some(fault);
            assert_eq!(run(realm.execute(&code)).unwrap(), Value::Number(42.0));
        }
    }
}

#[test]
fn lost_growth_reply_retires_private_view_before_paired_restore() {
    // Native retirement must finish even if the host loses the reply.
    growth_reply(
        RefreshFault::Lost(Method::MemoryGrow),
        include_str!("cases/refresh_null.raw.js"),
    );
}

// A host reporting failure after the commit must not keep the obsolete view alive.
#[test]
fn false_growth_rejection_retires_private_view() {
    growth_reply(
        RefreshFault::RejectGrowth,
        include_str!("cases/refresh_range_error.raw.js"),
    );
}

/// A refusal before growth leaves the old view attached until retry.
#[test]
fn refused_growth_preserves_private_view() {
    // A skipped dispatch leaves the original view attached and growth retryable.
    growth_reply(
        RefreshFault::Refused(Method::MemoryGrow),
        include_str!("cases/successful_growth_reply_agrees_with_the_admitted_private_view.raw.js"),
    );
}

fn growth_reply(fault: RefreshFault, expected: &str) {
    recover_growth(
        fault,
        &include_str!("cases/growth_reply.js.in").replace("expected", expected),
        Value::Number(0.0),
        include_str!("cases/growth_reply.js"),
    );
}

/// Use the committed size after a lost reply, including without a private alias.
#[test]
fn growth_without_private_mirror() {
    let probe = |shared: bool, fault, pages: u8, delta: u8| {
        let setup =
            include_str!("cases/unconfirmed_growth.js.in").replace("SHARED", &shared.to_string());
        let retry = include_str!("cases/retry_growth.js.in")
            .replace("PAGES", &pages.to_string())
            .replace("DELTA", &delta.to_string());
        recover_growth(fault, &setup, Value::Boolean(true), &retry);
    };
    for shared in [false, true] {
        // A skipped dispatch is retryable. A lost reply preserves the growth.
        probe(shared, RefreshFault::Refused(Method::MemoryGrow), 1, 0);
        probe(shared, RefreshFault::Lost(Method::MemoryGrow), 2, 0);
    }
}

fn recover_growth(fault: RefreshFault, setup: &str, expected: Value, retry: &str) {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let compile = |s: &str| run(compile(&Local, s, CompileOptions::default(), &policy)).unwrap();
    let fail = compile(setup);
    *js.fault.lock().unwrap() = Some(fault);
    assert_eq!(run(realm.execute(&fail)).unwrap(), expected);
    let mut output = Output::new(Encoding::Fixed);
    let (js_saved, saved, stream) = paired(&js, &realm, &mut output);
    let fresh = Wasm::default();
    let mut images = RestoreCatalog::new(&fresh);
    let host = Javascript::new(&fresh, policy.clone(), limits);
    let bridge = run(Bridge::restore(
        &mut images,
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
    let retry = compile(retry);
    for result in [run(realm.execute(&retry)), run(resumed.execute(&retry))] {
        assert_eq!(result.unwrap(), Value::Boolean(true));
    }
}

/// Cancellation during the peer writer cannot publish a paired capture.
#[test]
fn peer_writer_cancels_js() {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

    struct Cancel<'a> {
        stop: &'a AtomicBool,
        at: usize,
        records: usize,
    }
    impl willclimb::SnapshotWriter for Cancel<'_> {
        fn write(&mut self, _: willclimb::Record<'_>) -> Result<(), SnapshotError> {
            self.records += 1;
            if self.records == self.at {
                self.stop.store(true, SeqCst);
            }
            Ok(())
        }
    }

    let policy = conformance_policy();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let setup = include_str!("cases/one_restore_allowance.js");
    let code = run(compile(&Local, setup, CompileOptions::default(), &policy)).unwrap();
    run(realm.execute(&code)).unwrap();
    let (initial, before, stream) = paired(&js, &realm, &mut Output::new(Encoding::Fixed));
    // A read of the catalog or store can erase the peer's stop. A successful
    // writer must still lose the capture before the next host view.
    for at in 1..=stream.0.len() {
        wasm.local.faults().resume_read = Some(std::sync::Arc::clone(&js.cancelled));
        let mut output = Output::new(Encoding::Fixed);
        let mut writer = Cancel {
            stop: &js.cancelled,
            at,
            records: 0,
        };
        let result = js
            .bridge
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .bound()
            .unwrap()
            .snapshot_pair(&realm, &mut output, &mut writer);
        assert!(js.cancelled.swap(false, SeqCst), "record {at}");
        wasm.local.faults().resume_read = None;
        assert!(matches!(
            result,
            Err(jillclimb_extension_wasm::PairError::JavaScript(
                jillclimb::SnapshotError::Fault(jillclimb::Fault::Cancelled)
            ))
        ));
        assert_eq!(writer.records, at);
        let (resumed, after, retry) = paired(&js, &realm, &mut Output::new(Encoding::Fixed));
        assert_eq!(retry.0, stream.0);
        assert_eq!(before.store, after.store);
        for &resource in Resource::ALL {
            assert_eq!(
                initial.budget().used(resource),
                resumed.budget().used(resource)
            );
        }
    }
}

/// An unavailable store admits neither writer. A cancellation during
/// catalog output cannot expose the next module or commit a partial pair.
#[test]
fn cancelled_catalog_writes() {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    struct Cancel<'a>(&'a AtomicBool, usize, usize);
    impl willclimb::SnapshotWriter for Cancel<'_> {
        fn write(&mut self, record: willclimb::Record<'_>) -> Result<(), SnapshotError> {
            assert!(matches!(record, willclimb::Record::Bytes(_)));
            self.1 += 1;
            if self.1 == self.2 {
                self.0.store(true, SeqCst);
            }
            Ok(())
        }
    }
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let bytes = wat(include_str!("cases/empty_module.wat"));
    let text = format!(
        include_str!("cases/cancelled_catalog_writes.js.in"),
        bytes = bytes
    );
    let code = run(compile(&Local, &text, CompileOptions::default(), &policy)).unwrap();
    run(realm.execute(&code)).unwrap();
    let (before, initial) = capture(&js);
    // Reading the first instance after the last module can clear a stop.
    for position in [0, 1, 2] {
        let stopped = position == 0;
        if position == 2 {
            wasm.local.faults().resume_read = Some(std::sync::Arc::clone(&wasm.local.cancelled));
        }
        wasm.local.cancelled.store(stopped, SeqCst);
        let mut writer = Cancel(&wasm.local.cancelled, 0, position);
        let mut output = Output::new(Encoding::Fixed);
        let result = js
            .bridge
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .bound()
            .unwrap()
            .snapshot_pair(&realm, &mut output, &mut writer);
        assert!(wasm.local.cancelled.swap(false, SeqCst));
        assert!(matches!(
            result,
            Err(jillclimb_extension_wasm::PairError::Wasm(
                SnapshotError::Runtime(Error::Cancelled)
            ))
        ));
        assert_eq!(output.bytes().is_empty(), stopped);
        assert_eq!(writer.1, position);
        let (_, after, _) = paired(&js, &realm, &mut Output::new(Encoding::Fixed));
        assert_eq!(after.store, before.store);
    }

    // Stop on either module or the instance source. The next column would resume it.
    // JSTag precedes the two modules and again precedes the instance.
    for (flag, peer) in [(&wasm.local.cancelled, false), (&js.cancelled, true)] {
        for (skip, end) in [1, 2, 4].into_iter().enumerate() {
            wasm.local.faults().resume_read = Some(std::sync::Arc::clone(flag));
            wasm.local.faults().cancel_read =
                Some((bytes.len(), skip, std::sync::Arc::clone(flag)));
            let mut stream = Stream::default();
            let result = js
                .bridge
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .bound()
                .unwrap()
                .snapshot_pair(&realm, &mut Output::new(Encoding::Fixed), &mut stream);
            assert!(wasm.local.faults().cancel_read.is_none());
            assert!(flag.swap(false, SeqCst));
            if peer {
                assert!(matches!(
                    result,
                    Err(jillclimb_extension_wasm::PairError::JavaScript(
                        jillclimb::SnapshotError::Fault(jillclimb::Fault::Cancelled)
                    ))
                ));
            } else {
                assert!(matches!(
                    result,
                    Err(jillclimb_extension_wasm::PairError::Wasm(
                        SnapshotError::Runtime(Error::Cancelled)
                    ))
                ));
            }
            assert_eq!(stream.0, initial.0[..end]);
            let (_, after, retry) = paired(&js, &realm, &mut Output::new(Encoding::Fixed));
            assert_eq!(after.store, before.store);
            assert_eq!(retry.0, initial.0);
        }
    }
}

/// Stopping the store during heap output cannot disclose another atom.
#[test]
fn heap_writer_cancels_wasm() {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

    struct Writer<'a> {
        stop: &'a AtomicBool,
        writes: usize,
        refuse: bool,
    }
    impl jillclimb::SnapshotWriter for Writer<'_> {
        type Error = core::fmt::Error;

        fn write(&mut self, _: jillclimb::Atom) -> Result<(), Self::Error> {
            self.writes += 1;
            if self.refuse {
                return Err(core::fmt::Error);
            }
            // A second callback would erase the stop before publication.
            self.stop.store(self.writes == 1, SeqCst);
            Ok(())
        }
    }

    let policy = conformance_policy();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let (initial, before, _) = paired(&js, &realm, &mut Output::new(Encoding::Fixed));
    for refuse in [false, true] {
        let mut heap = Writer {
            stop: &wasm.local.cancelled,
            writes: 0,
            refuse,
        };
        let mut stream = Stream::default();
        let result = js
            .bridge
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .bound()
            .unwrap()
            .snapshot_pair(&realm, &mut heap, &mut stream);
        // A codec refusal retains its own error and issuing engine.
        if refuse {
            assert!(matches!(
                result,
                Err(jillclimb_extension_wasm::PairError::JavaScript(
                    jillclimb::SnapshotError::Codec(core::fmt::Error)
                ))
            ));
        } else {
            assert!(matches!(
                result,
                Err(jillclimb_extension_wasm::PairError::Wasm(
                    SnapshotError::Runtime(Error::Cancelled)
                ))
            ));
        }
        assert_eq!(wasm.local.cancelled.swap(false, SeqCst), !refuse);
        assert_eq!(heap.writes, 1);
        assert!(stream.0.is_empty());
        let (resumed, after, _) = paired(&js, &realm, &mut Output::new(Encoding::Fixed));
        assert_eq!(before.store, after.store);
        for &resource in Resource::ALL {
            assert_eq!(
                initial.budget().used(resource),
                resumed.budget().used(resource)
            );
        }
    }
}

/// A refused larger table cannot corrupt a retained smaller definition.
#[test]
fn refused_larger_table() {
    let fault = RefreshFault::Refused(Method::Table);
    with_pair(
        &[include_str!("cases/prepare_scalar_write.js")],
        |realm, host| {
            let before = capture(host).0;
            *host.fault.lock().unwrap() = Some(fault);
            let result = script(realm, include_str!("cases/skipped_table_parse.js"));
            assert_eq!(result.raw(), Value::Boolean(true));
            let after = capture(host).0;
            assert_eq!(after.modules, before.modules + 1);
            assert_eq!(after.instances, before.instances + 1);
        },
    );
}

/// Retrying malformed bytes after a refusal cannot reuse a valid module.
#[test]
fn refused_module() {
    with_pair(
        &[include_str!("cases/prepare_scalar_write.js")],
        |realm, host| {
            let before = capture(host).0.modules;
            *host.fault.lock().unwrap() = Some(RefreshFault::Refused(Method::Module));
            let result = script(realm, include_str!("cases/skipped_module_parse.js"));
            assert_eq!(result.raw(), Value::Boolean(true));
            assert_eq!(capture(host).0.modules, before);
        },
    );
}

/// Skipping an invocation cannot expose the previous call's externref.
#[test]
fn skipped_invocation() {
    let bytes = wat(include_str!("cases/external_argument_keys.wat"));
    let setup = format!(include_str!("cases/prime_call.js.in"), bytes = bytes);
    with_pair(&[&setup], |realm, host| {
        *host.fault.lock().unwrap() = Some(RefreshFault::Refused(Method::Function));
        let result = script(realm, include_str!("cases/skipped_call.js"));
        assert_eq!(result.raw(), Value::Number(1.0));
    });
}

/// Pressure during construction triggers VM collection by script return.
/// The parked generator, owned handle and both tables must keep the same value.
#[test]
fn collect_during_table_constructor() {
    with_pair(
        &[include_str!("cases/park_table_reference.js")],
        |realm, host| {
            let before = script(realm, include_str!("cases/invoke_make.js"));
            let owned = realm.retain(before).unwrap();
            let result = script(
                realm,
                include_str!("cases/collect_during_table_constructor.js"),
            );
            assert!(matches!(
                realm.retain(before),
                Err(jillclimb::ExecutionError::Fault(
                    jillclimb::Fault::InvalidState
                ))
            ));
            assert_eq!(realm.value_handle(&owned).unwrap().raw(), result.raw());
            assert_eq!(external_keys(&capture(host).1), [0, 0, 0]);
        },
    );
}

/// A Wasm externref retains a parked generator's request order and
/// payload identity across collection and paired restore.
#[test]
fn queued_externref() {
    with_imports(&[include_str!("cases/queued_externref.js")], |realm| {
        script(realm, include_str!("cases/resume_queued_externref.js"));
        while run(realm.run_next_job()).unwrap() {}
        assert_eq!(
            script(realm, include_str!("cases/check_queued_externref.js")).raw(),
            Value::Boolean(true)
        );
        assert_eq!(realm.used(jillclimb::Resource::Jobs).unwrap(), 0);
    });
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
    .unwrap();
    let script_binding = realm
        .retain_object(script_binding)
        .unwrap()
        .persist()
        .unwrap();
    let mut output = Output::new(Encoding::Fixed);
    let (header, saved, stream) = paired(&js, &realm, &mut output);
    let js_saved =
        jillclimb::Checkpoint::from_trusted_parts(&Local, header.budget(), header.bytes()).unwrap();
    let mut parts = saved.into_parts();
    parts.binding = script_binding.id();
    let saved = Checkpoint::from_trusted_pair(parts, &js_saved).unwrap();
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
    let (js_saved, saved, stream) = paired(&js, &realm, &mut output);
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

/// A constructor prototype reply cannot turn validation into a permanent
/// catalog grant. After the host fault, retry from the paired checkpoint.
#[test]
fn validation_cannot_construct() {
    let bytes = wat(include_str!("cases/empty_module.wat"));
    let source = format!(
        include_str!("cases/validation_callback.js.in"),
        bytes = bytes
    );
    reject_prototype(Method::Validate, &source);
}

/// Lost duplicate status cannot authorize retention. On retry, the actual
/// options conversion sees both names and the constructor rejects them.
#[test]
fn constructor_requires_duplicate_status() {
    let bytes = wat(include_str!("cases/empty_module.wat"));
    let source = format!(
        include_str!("cases/duplicate_callback.js.in"),
        bytes = bytes
    );
    reject_prototype(Method::Module, &source);
}

fn reject_prototype(method: Method, source: &str) {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    with_restored_pair(&js, &realm, |resumed, host, _| {
        let retained = wasm.retained_modules();
        *js.fault.lock().unwrap() = Some(RefreshFault::Prototype(method));
        let result = run(realm.execute(&program));
        assert_eq!(wasm.retained_modules(), retained);
        assert!(matches!(
            result,
            Err(jillclimb::ExecutionError::Fault(jillclimb::Fault::Host(
                jillclimb_wasm_js_host::Error::Wasm(Error::InvalidState)
            )))
        ));
        let before = capture(host).0.modules;
        assert_eq!(
            run(resumed.execute(&program)).unwrap(),
            Value::Boolean(true)
        );
        assert_eq!(capture(host).0.modules, before);
    });
}

include!("historical.rs");

/// Dropping all public methods cannot turn a native grant into a script grant.
#[test]
fn collect_namespace_before_regrant() {
    let policy = conformance_policy();
    let limits = Limits::default();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), limits);
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    let (full, _, _) = paired(&js, &realm, &mut Output::new(Encoding::Fixed));
    let code = run(compile(
        &Local,
        include_str!("cases/remove_namespace.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    let mut output = Output::new(Encoding::Fixed);
    let (header, bridge, stream) = paired(&js, &realm, &mut output);
    assert!(header.bytes() < full.bytes());
    let fresh = Wasm::default();
    let mut receiver_catalog = RestoreCatalog::new(&fresh);
    let host = Javascript::new(&fresh, policy.clone(), limits);
    let pending = run(Bridge::restore(
        &mut receiver_catalog,
        policy.clone(),
        limits,
        &bridge,
        &mut Reader(&stream.0),
    ))
    .unwrap();
    let resumed = run(Realm::restore(&host, &policy, &header, &mut output.input())).unwrap();
    *host.bridge.lock().unwrap() = Some(pending.trusted_rebind(&resumed, SERVICE).unwrap());
    // Reconnecting the store does not reinstall a deleted namespace.
    assert_eq!(run(resumed.execute(&code)).unwrap(), Value::Boolean(false));
    let mut out = Output::new(Encoding::Fixed);
    let (_, again, _) = paired(&host, &resumed, &mut out);
    assert_eq!(again.modules, bridge.modules);
}
