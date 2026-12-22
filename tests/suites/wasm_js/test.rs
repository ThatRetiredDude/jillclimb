//! Opt-in, quota and reentry invariants across both interpreters.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use jillclimb::{CompileOptions, Program, Realm, Value, compile};
use jillclimb_host::{Local, TickClock, conformance_policy, run};
use jillclimb_wasm_host::{Damage, Stream, wat};
use jillclimb_wasm_js_host::{Javascript, SERVICE, Wasm};
use willclimb::{Limit, Limits, Resource};

const ROUNDTRIP: &str = include_str!("cases/roundtrip.wat");

fn program(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &conformance_policy(),
    ))
    .unwrap()
}

fn fund<F>(host: &Wasm, task: F) -> F::Output
where
    F: Future + Send,
{
    let mut task = pin!(task);
    loop {
        match task.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(done) => return done,
            Poll::Pending => {
                let ticket = host.local.pump.request().unwrap();
                ticket.grant_minimum().unwrap();
            }
        }
    }
}

fn spent(host: &Javascript<'_>) -> usize {
    host.bridge
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .bound()
        .unwrap()
        .snapshot(&mut Stream::default())
        .unwrap()
        .store
        .fuel
}

/// Each section and decoded name is charged once, including
/// across refills. Duplicates, empty payloads and section order survive.
#[test]
fn custom_section_work() {
    let mut bytes = wat(include_str!("cases/promise_method_prototypes.wat"));
    bytes.extend_from_slice(&[0, 3, 1, b'x', 42, 0, 2, 1, b'x']);
    let setup = program(&format!(
        include_str!("cases/custom_section_work.js.in"),
        bytes = bytes
    ));
    let read = program(include_str!("cases/custom_section_work.js"));
    let missing = program(include_str!("cases/custom_section_work_2.js"));
    let policy = conformance_policy();
    let wasm = Wasm::with_limits(jillclimb_extension_wasm::WEB_LIMITS);
    let mut credit = policy.clone();
    credit.set(Resource::Fuel, Limit::Finite(0));
    let host = Javascript::new(&wasm, credit, Limits::default());
    let realm = fund(
        &wasm,
        jillclimb_extension_wasm::realm(&host, &policy, SERVICE),
    )
    .unwrap();
    fund(&wasm, realm.execute(&setup)).unwrap();
    // Entry and ToString continuation precede one walk. JavaScript pays
    // for the result buffers, so both requests visit the same Wasm data.
    let dispatches = 2;
    let sections = 2;
    for script in [&missing, &read] {
        let before = spent(&host);
        assert_eq!(
            fund(&wasm, realm.execute(script)).unwrap(),
            Value::Boolean(true)
        );
        assert_eq!(
            spent(&host) - before,
            dispatches + sections * (1 + "x".len())
        );
    }
}

/// Scored scripts and benchmark samples use only representation bounds.
#[test]
fn javascript_limits() {
    use jillclimb::{Activation, BigIntHost, JsonHost, StackHost, StringCompilationHost};

    let wasm = Wasm::default();
    let assets = [vec![]];
    for host in [
        Javascript::new(&wasm, conformance_policy(), Limits::default()),
        Javascript::for_sample(&wasm, TickClock::default(), &[]),
        Javascript::for_sample(&wasm, TickClock::default(), &assets),
    ] {
        assert_eq!(StackHost::<Activation>::call_limit(&host), None);
        assert_eq!(host.compilation_depth_limit(), None);
        assert_eq!(host.max_json_depth(), usize::MAX);
    }
    // Checking the type avoids allocating a multi-gigabyte BigInt.
    assert_eq!(Javascript::MAX_RESULT_LIMBS, Local::MAX_RESULT_LIMBS);
}

/// A two-byte parameter count preserves the last argument's type. Sharing
/// the signature must leave each tag with its own identity.
#[test]
fn long_tag() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let check = program(include_str!("cases/long_tag.js"));
    assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
}

/// Reentry preserves collected payload values and runs each coercion once.
#[test]
fn reentrant_payload() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let check = program(include_str!("cases/reentrant_payload.js"));
    assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
}

/// Enabling the Wasm API preserves the common JavaScript guest contract.
#[test]
fn shared_language_behavior() {
    let policy = conformance_policy();
    let wasm = Wasm::with_limits(jillclimb_extension_wasm::WEB_LIMITS);
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let source = std::fs::read_to_string("tests/conformance/host/behavior.js").unwrap();
    let check = program(&source);
    assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
}

/// A plain JS realm knows nothing about Wasm. One explicit grant installs
/// only the public API and a second realm cannot claim that store.
#[test]
fn explicit_grant() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let plain = Realm::new(&host, &policy);
    let enabled = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let check = program(include_str!("cases/explicit_grant.js"));
    assert_eq!(run(plain.execute(&check)).unwrap(), Value::Boolean(false));
    assert_eq!(run(enabled.execute(&check)).unwrap(), Value::Boolean(true));
    assert!(run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).is_err());
}

/// A stop during admission must escape guest catch without consuming an instance.
#[test]
fn cancelled_constructor_admission() {
    use std::sync::atomic::Ordering::Relaxed;

    use jillclimb::{ExecutionError, Fault};
    use jillclimb_wasm_js_host::Error;

    for source in [
        include_str!("cases/cancel_memory.js"),
        include_str!("cases/cancel_global.js"),
    ] {
        let policy = conformance_policy();
        let wasm = Wasm::default();
        let mut credit = policy.clone();
        // One instance for JSTag and one successful guest construction.
        credit.set(Resource::Modules, Limit::Finite(2));
        let host = Javascript::new(&wasm, credit, Limits::default());
        let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
        let code = program(source);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
        // Native descriptor getters suspend and resume. A stop at the
        // quota check must cost exactly the same as an ordinary refusal.
        let initial = spent(&host);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(false));
        let snapshot = || {
            let mut stream = Stream::default();
            let saved = host
                .bridge
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .bound()
                .unwrap()
                .snapshot(&mut stream)
                .unwrap();
            (saved, stream)
        };
        let (before, records) = snapshot();
        // The constructor now has a cached definition. Stop when admitting it.
        wasm.local.faults().next = Some(Damage::CancelLimits);
        let result = run(realm.execute(&code));
        assert!(
            matches!(
                result,
                Err(ExecutionError::Fault(Fault::Host(Error::Wasm(
                    willclimb::Error::Cancelled
                ))))
            ),
            "{result:?}"
        );
        wasm.local.cancelled.store(false, Relaxed);
        // A host fault closes the JS realm. Only dispatch was charged and
        // the Wasm store can still be saved and recovered on a fresh host.
        let (saved, stream) = snapshot();
        let refusal_work = before.store.fuel - initial;
        assert!(refusal_work > 0);
        assert_eq!(saved.store.fuel - before.store.fuel, refusal_work);
        assert_eq!(saved.store.memory, before.store.memory);
        assert_eq!(stream.0, records.0);
        let fresh = Wasm::default();
        fund(
            &fresh,
            jillclimb_extension_wasm::Bridge::restore(
                &mut jillclimb_extension_wasm::RestoreCatalog::new(&fresh),
                policy,
                Limits::default(),
                &saved,
                &mut jillclimb_wasm_host::Reader(&stream.0),
            ),
        )
        .unwrap();
    }
}

/// Equal live slots and services in independent heaps must not share a bridge.
/// Moving the original realm preserves its authority after a foreign call fails.
#[test]
fn bridge_owner() {
    use jillclimb::{ExecutionError, Fault};
    use jillclimb_extension_wasm::{Bridge, realm};
    use jillclimb_wasm_js_host::Error;

    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let origin = run(realm(&host, &policy, SERVICE)).unwrap();
    let first = host
        .bridge
        .lock()
        .unwrap()
        .replace(Bridge::new(&wasm, policy.clone(), Limits::default()))
        .unwrap();
    let other = run(realm(&host, &policy, SERVICE)).unwrap();
    let second = host.bridge.lock().unwrap().replace(first).unwrap();
    let binding = |bridge: &Bridge<'_, Wasm>| {
        bridge
            .bound()
            .unwrap()
            .snapshot(&mut Stream::default())
            .unwrap()
            .binding
    };
    assert_eq!(
        binding(&second),
        binding(host.bridge.lock().unwrap().as_ref().unwrap())
    );
    let probe = program(include_str!("cases/bridge_owner.js"));
    assert!(matches!(
        run(other.execute(&probe)),
        Err(ExecutionError::Fault(Fault::Host(Error::Wasm(
            willclimb::Error::InvalidState
        ))))
    ));
    let moved = Box::new(origin);
    assert_eq!(run(moved.execute(&probe)).unwrap(), Value::Boolean(false));
}

/// Packed character arrays preserve every UTF-16 unit. Failed copies leave
/// the entire destination intact.
#[test]
fn string_array_transfers() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let bytes = wat(include_str!("cases/characters.wat"));
    let source = format!(include_str!("cases/characters.js.in"), bytes = bytes);
    assert_eq!(
        run(realm.execute(&program(&source))).unwrap(),
        Value::Boolean(true)
    );
}

/// Installation needs no JavaScript parser, compiler, verifier or execution credit.
#[test]
fn native_installation() {
    let mut policy = conformance_policy();
    let work = [
        Resource::ParseWork,
        Resource::CompileWork,
        Resource::VerifyWork,
        Resource::Fuel,
    ];
    for resource in work {
        policy.set(resource, Limit::Finite(0));
    }
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, conformance_policy(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    for resource in work {
        assert_eq!(realm.used(resource).unwrap(), 0);
    }
}

/// A second host function using the same service cannot impersonate the grant.
#[test]
fn private_binding() {
    use jillclimb::{ExecutionError, Fault};
    use jillclimb_wasm_js_host::Error;
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    // A public binding must not seize a new bridge. A trusted installation
    // on the same host can still succeed after that attempt.
    for installed in [false, true] {
        let realm = if installed {
            run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap()
        } else {
            Realm::new(&host, &policy)
        };
        let second = run(realm.install(
            None,
            "other",
            jillclimb::HostBinding::Function {
                arity: 0,
                service: SERVICE,
            },
        ))
        .unwrap();
        assert!(matches!(
            run(realm.call(second, jillclimb::ValueHandle::Undefined, &[])),
            Err(ExecutionError::Fault(Fault::Host(Error::Wasm(
                willclimb::Error::InvalidState
            ))))
        ));
    }
}

fn construct_in_realms(source: &str) -> Value {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default()).with_children();
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let create = jillclimb::HostBinding::Function {
        arity: 0,
        service: jillclimb_wasm_js_host::CHILD,
    };
    run(realm.install(None, "child", create)).unwrap();
    run(realm.execute(&program(source))).unwrap()
}

/// Web IDL selects the interface prototype, not Object.prototype,
/// when the new target has no object-valued prototype.
#[test]
fn interface_prototype() {
    let result = with_legacy_callable(include_str!("cases/interface_prototype.js"));
    assert_eq!(result.unwrap(), Value::Boolean(true));
}

/// Dictionary conversion propagates abrupt coercion without closing the
/// iterator and checks normalized names using the original intrinsics.
#[test]
fn compile_options_order() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let check = program(include_str!("cases/compile_options_order.js"));
    // The optional bridge polls both interpreters. Keep construction and
    // cleanup on this thread and exercise the complete guest callback path.
    let task = pin!(realm.execute(&check));
    let result = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(192 * 1024)
            .spawn_scoped(scope, move || run(task))
            .unwrap()
            .join()
            .unwrap()
    });
    assert_eq!(result.unwrap(), Value::Boolean(true));
}

/// A host object with `[[IsHTMLDDA]]` is still an options dictionary, not a
/// missing argument or a primitive. Read its members on each conversion.
#[test]
fn legacy_options_dictionary() {
    let result = with_legacy_callable(include_str!("cases/legacy_options_dictionary.js"));
    assert_eq!(result.unwrap(), Value::Boolean(true));
}

/// Error construction reads the new target's prototype once before message
/// conversion, with or without an object-valued result. Calls remain valid.
#[test]
fn wasm_error_prototype() {
    let result = construct_in_realms(include_str!("cases/wasm_error_prototype.js"));
    assert_eq!(result, Value::Boolean(true));
}

/// A prototype trap runs in the constructor's global, not in the realm of
/// Reflect.construct. Web IDL argument conversion precedes this single read.
#[test]
fn wasm_prototype_lookup() {
    let result = construct_in_realms(include_str!("cases/wasm_prototype_lookup.js"));
    assert_eq!(result, Value::Boolean(true));
}

/// Conversion checks the buffer-source brand, not its current byte range.
/// Both options and prototype getters may bring an out-of-bounds view back
/// into range. A detached view still supplies an empty byte sequence.
#[test]
fn module_view_after_getters() {
    let result = construct_in_realms(include_str!("cases/module_view_after_getters.js"));
    assert_eq!(result, Value::Boolean(true));
}

/// Even without a second Wasm grant, primitive prototype fallbacks must
/// be realm-local, distinct between interfaces and stable across wrappers.
#[test]
fn wasm_foreign_fallback() {
    let result = construct_in_realms(include_str!("cases/wasm_foreign_fallback.js"));
    assert_eq!(result, Value::Boolean(true));
}

/// Every refill can suspend while a guest callback or nested invocation is
/// active. A minimum grant resumes the same operation and preserves writes.
#[test]
fn roundtrip() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let mut credit = policy.clone();
    credit.set(Resource::Fuel, Limit::Finite(0));
    credit.set(Resource::MemoryBytes, Limit::Finite(0));
    let host = Javascript::new(&wasm, credit, Limits::default());
    let realm = fund(
        &wasm,
        jillclimb_extension_wasm::realm(&host, &policy, SERVICE),
    )
    .unwrap();
    let test = program(&format!(
        include_str!("cases/with_bytes.js.in"),
        wat(ROUNDTRIP),
        include_str!("roundtrip.js")
    ));
    assert_eq!(
        fund(&wasm, realm.execute(&test)).unwrap(),
        Value::Boolean(true)
    );
}

/// One dispatch unit must not start reading the module. Validation also
/// needs scratch credit even though it will not retain the result.
#[test]
fn parse_admission() {
    use willclimb::module::{Layout, parse_metered};

    let exports: String = (0..128)
        .map(|i| format!(include_str!("cases/export.wat.in"), i = i))
        .collect();
    let bytes = wat(&format!(
        include_str!("cases/parse_admission.wat.in"),
        exports = exports
    ));
    let test = program(&format!(
        include_str!("cases/parse_admission.js.in"),
        bytes = bytes
    ));
    for resource in [Resource::Fuel, Resource::MemoryBytes] {
        let policy = conformance_policy();
        let wasm = Wasm::with_limits(jillclimb_extension_wasm::WEB_LIMITS);
        let mut credit = policy.clone();
        credit.set(resource, Limit::Finite(0));
        let host = Javascript::new(&wasm, credit, Limits::default());
        let realm = fund(
            &wasm,
            jillclimb_extension_wasm::realm(&host, &policy, SERVICE),
        )
        .unwrap();
        let snapshot = || {
            host.bridge
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .bound()
                .unwrap()
                .snapshot(&mut Stream::default())
                .unwrap()
                .into_parts()
                .store
        };
        let mut remaining = Limits::default();
        let start = wasm.local.reservations();
        drop(parse_metered(&wasm, &bytes, &mut remaining, &Layout::default()).unwrap());
        let before = wasm.local.reservations();
        let initial = snapshot();
        let mut task = pin!(realm.execute(&test));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(task.as_mut().poll(&mut cx).is_pending(), "{resource:?}");
        if resource == Resource::Fuel {
            let ticket = wasm.local.pump.request().unwrap();
            ticket.grant(std::num::NonZeroUsize::MIN).unwrap();
            assert!(task.as_mut().poll(&mut cx).is_pending());
        }
        assert_eq!(wasm.local.reservations(), before, "{resource:?}");
        let ticket = wasm.local.pump.request().unwrap();
        assert_eq!(ticket.request().resource(), resource);
        ticket.grant_minimum().unwrap();
        assert_eq!(fund(&wasm, task).unwrap(), Value::Boolean(true));
        // The bridge adds one dispatch unit. All parser work and allocation
        // requests must be identical to one fully funded parse.
        let after = snapshot();
        assert_eq!(after.memory, initial.memory);
        assert_eq!(after.fuel - initial.fuel - 1, usize::MAX - remaining.work);
        assert_eq!(wasm.local.reservations() - before, before - start);
    }
}

/// Validation and rejected construction inspect imports but never publish
/// a module, even when the binary parses and a builtin has the wrong type.
#[test]
fn validate_with_options_does_not_retain_modules() {
    let policy = conformance_policy();
    let wasm = Wasm::with_limits(jillclimb_extension_wasm::WEB_LIMITS);
    let mut credit = policy.clone();
    credit.set(Resource::Fuel, Limit::Finite(0));
    credit.set(Resource::MemoryBytes, Limit::Finite(0));
    let host = Javascript::new(&wasm, credit, Limits::default());
    let realm = fund(
        &wasm,
        jillclimb_extension_wasm::realm(&host, &policy, SERVICE),
    )
    .unwrap();
    let snapshot = || {
        host.bridge
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .bound()
            .unwrap()
            .snapshot(&mut Stream::default())
            .unwrap()
    };
    let valid = wat(include_str!("cases/valid_options.wat"));
    let invalid = wat(include_str!("cases/invalid_options.wat"));
    let check = program(&format!(
        include_str!("cases/validate_with_options_does_not_retain_modules.js.in"),
        valid = valid,
        invalid = invalid
    ));
    let before = snapshot();
    assert_eq!(
        fund(&wasm, realm.execute(&check)).unwrap(),
        Value::Boolean(true)
    );
    // A comparison costs one visit plus the namespace byte length.
    // Rejecting the first import must not inspect or charge the second.
    let first = 1 + "wasm:js-string".len();
    let both = first + 1 + "strings".len();
    for (bytes, accepted, extra) in [("good", true, both), ("bad", false, first)] {
        let fuel = |source: &str, expected| {
            let script = program(source);
            let before = snapshot().store.fuel;
            assert_eq!(
                fund(&wasm, realm.execute(&script)).unwrap(),
                Value::Boolean(expected)
            );
            snapshot().store.fuel - before
        };
        let plain = format!(
            include_str!("cases/validate_without_options.js.in"),
            bytes = bytes
        );
        let builtins = format!(
            include_str!("cases/validate_with_options_does_not_retain_modules_2.js.in"),
            bytes = bytes
        );
        let parse = fuel(&plain, true);
        // Reading one built-in dispatches options four times, the iterator
        // eleven times, the key mapper twice and validation once.
        let options_dispatches = 4 + 11 + 2 + 1;
        assert_eq!(
            fuel(&builtins, accepted),
            parse + options_dispatches + extra
        );
    }
    let after = snapshot();
    assert!(after.store.fuel > before.store.fuel);
    assert_eq!(after.modules, before.modules);
    assert_eq!(after.store.memory, before.store.memory);
    assert_eq!(after.bytes, before.bytes);
}

/// A hard instance limit is a catchable bounds error. Neither the realm
/// nor earlier instances should be lost when another constructor fails.
/// Both import getters and concrete type checks precede that failure.
#[test]
fn instance_admission() {
    let policy = conformance_policy();
    let wasm = Wasm::with_limits(jillclimb_extension_wasm::WEB_LIMITS);
    let mut credit = policy.clone();
    // One instance for JSTag, one for the guest.
    credit.set(Resource::Modules, Limit::Finite(2));
    let host = Javascript::new(&wasm, credit, Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let bytes = wat(include_str!("cases/instance_admission.wat"));
    let imports = wat(include_str!("cases/instance_admission_imports.wat"));
    let test = program(&format!(
        include_str!("cases/instance_admission.js.in"),
        bytes = bytes,
        imports = imports
    ));
    assert_eq!(run(realm.execute(&test)).unwrap(), Value::Number(42.0));
}

/// Even without an embedding size limit, impossible Rust allocations
/// reject at instantiation with a catchable error and leave the realm live.
#[test]
fn impossible_memory_layout() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let huge = wat(include_str!("cases/impossible_memory.wat"));
    let bytes = wat(include_str!("cases/instance_admission.wat"));
    let test = program(&format!(
        include_str!("cases/impossible_memory_layout.js.in"),
        bytes = bytes,
        huge = huge
    ));
    assert_eq!(run(realm.execute(&test)).unwrap(), Value::Number(42.0));
}

/// The JS profile counts repeated locals plus parameters, enforces runtime
/// growth limits inside guest code and accepts multiple memories.
#[test]
fn embedding_limits() {
    let policy = conformance_policy();
    let wasm = Wasm::with_limits(jillclimb_extension_wasm::WEB_LIMITS);
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    for (input, accepted) in [
        (
            format!(
                include_str!("cases/local_limit.wat.in"),
                "i32 ".repeat(49_999)
            ),
            true,
        ),
        (
            format!(
                include_str!("cases/local_limit.wat.in"),
                "i32 ".repeat(50_000)
            ),
            false,
        ),
        (
            format!(
                include_str!("cases/result_limit.wat.in"),
                "i32 ".repeat(1001)
            ),
            false,
        ),
        (
            format!(
                include_str!("cases/memory_limit.wat.in"),
                include_str!("cases/memory.wat").repeat(100)
            ),
            true,
        ),
        (
            format!(
                include_str!("cases/memory_limit.wat.in"),
                include_str!("cases/memory.wat").repeat(101)
            ),
            false,
        ),
        (include_str!("cases/oversized_memory64.wat").into(), false),
        (include_str!("cases/table_at_limit.wat").into(), true),
        (include_str!("cases/table_over_limit.wat").into(), false),
    ] {
        let test = program(&format!(
            include_str!("cases/embedding_limits.js.in"),
            wat(&input)
        ));
        assert_eq!(run(realm.execute(&test)).unwrap(), Value::Boolean(accepted));
    }
    let input = wat(include_str!("cases/growth_limits.wat"));
    let test = program(&format!(
        include_str!("cases/growth_limits.js.in"),
        input = input
    ));
    assert_eq!(run(realm.execute(&test)).unwrap(), Value::Boolean(true));
    // An overwide memory64 growth refuses without invalidating the view.
    let test = program(include_str!("cases/overwide_growth.js"));
    assert_eq!(run(realm.execute(&test)).unwrap(), Value::Boolean(true));
    // Oversized table64 writes and growth must leave the table usable.
    let test = program(include_str!("cases/overwide_table.js"));
    assert_eq!(run(realm.execute(&test)).unwrap(), Value::Boolean(true));
}

/// Replacing guest intrinsics must never expose the private store service.
#[test]
fn poisoned_intrinsics() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let test = program(&format!(
        include_str!("cases/with_bytes.js.in"),
        wat(ROUNDTRIP),
        include_str!("poison.js")
    ));
    assert_eq!(run(realm.execute(&test)).unwrap(), Value::Boolean(true));
}

/// Shared imports retain their type, and both engines see atomic writes through
/// every alias of a memory before and after growth. This agent cannot block.
#[test]
fn shared_memory() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let shared = wat(include_str!("cases/shared_import.wat"));
    let defined = wat(include_str!("cases/shared_export.wat"));
    let invalid = wat(include_str!("cases/misaligned_atomic_load.wat"));
    let test = program(&format!(
        include_str!("cases/shared_memory.js.in"),
        include_str!("shared.js"),
        shared = shared,
        defined = defined,
        invalid = invalid
    ));
    assert_eq!(run(realm.execute(&test)).unwrap(), Value::Boolean(true));
}

/// Charge the visible prefix under minimum refills, regardless of pending
/// writes or shared growth.
#[test]
fn memory_transfer_work() {
    const PAGE: usize = 65_536;
    for shared in [false, true] {
        let policy = conformance_policy();
        let wasm = Wasm::default();
        let mut credit = policy.clone();
        credit.set(Resource::Fuel, Limit::Finite(0));
        let host = Javascript::new(&wasm, credit, Limits::default());
        let realm = fund(
            &wasm,
            jillclimb_extension_wasm::realm(&host, &policy, SERVICE),
        )
        .unwrap();
        let mode = if shared { "shared" } else { "" };
        let bytes = wat(&format!(
            include_str!("cases/memory_transfer_work.wat.in"),
            mode = mode
        ));
        let setup = program(&format!(
            include_str!("cases/memory_transfer_work.js.in"),
            bytes = bytes
        ));
        fund(&wasm, realm.execute(&setup)).unwrap();
        let measure = |source: &str| {
            let before = spent(&host);
            assert_eq!(
                fund(&wasm, realm.execute(&program(source))).unwrap(),
                Value::Boolean(true)
            );
            spent(&host) - before
        };
        let hidden = measure(include_str!("cases/memory_transfer_work.js"));
        let expose = program(include_str!("cases/memory_transfer_work_2.js"));
        fund(&wasm, realm.execute(&expose)).unwrap();
        let exposed = hidden + 2 * PAGE;
        // An untouched mirror must not request a native payload write loan.
        wasm.local.faults().hide_last = Some(PAGE);
        assert_eq!(
            measure(include_str!("cases/memory_transfer_work.js")),
            exposed
        );
        assert_eq!(wasm.local.faults().hide_last.take(), Some(PAGE));
        assert_eq!(
            measure(include_str!("cases/memory_transfer_work_3.js")),
            exposed
        );
        if shared {
            measure(include_str!("cases/memory_transfer_work_4.js"));
            assert_eq!(
                measure(include_str!("cases/memory_transfer_work_5.js")),
                exposed
            );
            measure(include_str!("cases/memory_transfer_work_6.js"));
            assert_eq!(
                measure(include_str!("cases/memory_transfer_work_7.js")),
                exposed + 2 * PAGE
            );
        }
    }
}

/// A Wasm storage view must latch a JavaScript stop before the next view clears it.
#[test]
fn transfer_observes_dispatch_stop() {
    use jillclimb::{ExecutionError, Fault};
    use std::sync::Arc;

    const PAGE: usize = 65_536;
    let policy = conformance_policy();
    let bytes = wat(&format!(
        include_str!("cases/memory_transfer_work.wat.in"),
        mode = ""
    ));
    let setup = program(&format!(
        include_str!("cases/memory_transfer_work.js.in"),
        bytes = bytes
    ));
    let expose = program(include_str!("cases/memory_transfer_work_2.js"));
    let publish = program(include_str!("cases/memory_transfer_work_3.js"));
    let interrupted = |refresh: Option<usize>| {
        let wasm = Wasm::default();
        let host = Javascript::new(&wasm, policy.clone(), Limits::default());
        let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
        run(realm.execute(&setup)).unwrap();

        let signal = Arc::clone(&host.cancelled);
        let guest = if let Some(skip) = refresh {
            wasm.local.faults().cancel_read = Some((PAGE, skip, signal));
            &expose
        } else {
            run(realm.execute(&expose)).unwrap();
            wasm.local.faults().cancel_write = Some((PAGE, signal));
            &publish
        };
        wasm.local.faults().resume_read = Some(Arc::clone(&host.cancelled));
        wasm.local.faults().resume_write = Some(Arc::clone(&host.cancelled));
        let result = run(realm.execute(guest));
        let faults = wasm.local.faults();
        if faults.cancel_read.is_some() || faults.cancel_write.is_some() {
            result.unwrap();
            return false;
        }
        assert!(
            matches!(result, Err(ExecutionError::Fault(Fault::Cancelled))),
            "refresh {refresh:?} returned {result:?}"
        );
        true
    };
    assert!(interrupted(None));
    // Include the page reads that authorize its length and charge.
    for skip in 0.. {
        if !interrupted(Some(skip)) {
            assert_ne!(skip, 0);
            break;
        }
    }
}

/// Each exposed memory accumulates its own writes. Bulk operations, unaligned
/// scalar and lane stores before a trap must survive the next transition.
#[test]
fn exposed_memory_ranges() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let input = wat(include_str!("cases/exposed_memory_ranges.wat"));
    let source = format!(
        include_str!("cases/exposed_memory_ranges.js.in"),
        input = input
    );
    assert_eq!(
        run(realm.execute(&program(&source))).unwrap(),
        Value::Boolean(true)
    );
}

/// All seven integer atomic widths return the old low bits, wrap writes at
/// that width and zero-extend narrow loads. Unshared storage is legal too.
#[test]
fn integer_atomics() {
    use std::fmt::Write as _;

    let mut body = String::new();
    for (ty, width, max) in [
        ("i32", "", -1_i64),
        ("i64", "", -1),
        ("i32", "8", 255),
        ("i32", "16", 65535),
        ("i64", "8", 255),
        ("i64", "16", 65535),
        ("i64", "32", 4_294_967_295),
    ] {
        let unsigned = if width.is_empty() { "" } else { "_u" };
        writeln!(
            body,
            include_str!("cases/atomic_store.wat.in"),
            ty = ty,
            width = width
        )
        .unwrap();
        for (op, arg, old) in [
            ("add", 2, max),
            ("or", 6, 1),
            ("xor", 2, 7),
            ("and", 6, 5),
            ("sub", 5, 4),
            ("xchg", 21, max),
        ] {
            writeln!(
                body,
                include_str!("cases/atomic_rmw.wat.in"),
                ty = ty,
                arg = arg,
                width = width,
                op = op,
                unsigned = unsigned,
                old = old
            )
            .unwrap();
        }
        writeln!(
            body,
            include_str!("cases/atomic_cmpxchg.wat.in"),
            ty = ty,
            width = width,
            unsigned = unsigned,
            max = max
        )
        .unwrap();
    }
    let bytes = wat(&format!(include_str!("cases/integer_atomics.wat.in"), body));
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let check = program(&format!(
        include_str!("cases/integer_atomics.js.in"),
        bytes = bytes
    ));
    run(realm.execute(&check)).unwrap();
}

/// Promise-returning methods inherit from `Function.prototype`, not
/// `AsyncFunction.prototype`.
#[test]
fn promise_method_prototypes() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let bytes = wat(include_str!("cases/promise_method_prototypes.wat"));
    let test = program(&format!(
        include_str!("cases/promise_method_prototypes.js.in"),
        bytes = bytes
    ));
    assert_eq!(run(realm.execute(&test)).unwrap(), Value::Number(2.0));
}

fn check_gc_objects(body: &str) {
    let bytes = wat(include_str!("cases/check_gc_objects.wat"));
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default()).with_children();
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let child = jillclimb::HostBinding::Function {
        arity: 0,
        service: jillclimb_wasm_js_host::CHILD,
    };
    run(realm.install(None, "child", child)).unwrap();
    let code = program(&format!(
        include_str!("cases/check_gc_objects.js.in"),
        bytes = bytes,
        body = body
    ));
    assert_eq!(
        run(realm.execute(&code)).unwrap(),
        Value::Boolean(true),
        "{body}"
    );
}

/// Sloppy assignment and deletion throw the executing realm's intrinsic error.
#[test]
fn gc_mutation_errors() {
    check_gc_objects(include_str!("cases/gc_mutation_errors.js"));
}

/// Bound calls must not expose the bridge's private error prototype either.
#[test]
fn gc_bound_mutation_errors() {
    check_gc_objects(include_str!("cases/gc_bound_mutation_errors.js"));
}

/// Even a no-op prototype update fails on an exported GC object.
#[test]
fn gc_prototype() {
    check_gc_objects(include_str!("cases/gc_prototype.js"));
}

/// `Reflect.preventExtensions` returns false; `Object.preventExtensions` throws.
#[test]
fn gc_prevent_extensions() {
    check_gc_objects(include_str!("cases/gc_prevent_extensions.js"));
}

/// Without an embedding policy, JS validation and descriptor construction
/// accept Core-valid memory counts and address ranges above the web profile.
#[test]
fn unrestricted_embedding() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let bytes = wat(&format!(
        include_str!("cases/memory_limit.wat.in"),
        include_str!("cases/memory.wat").repeat(101)
    ));
    let test = program(&format!(
        include_str!("cases/unrestricted_embedding.js.in"),
        bytes = bytes
    ));
    assert_eq!(run(realm.execute(&test)).unwrap(), Value::Boolean(true));
}

/// JS constructors and growth both respect per-store live size bounds.
#[test]
fn live_limits() {
    let policy = conformance_policy();
    let wasm = Wasm::with_limits(jillclimb_extension_wasm::EmbeddingLimits {
        memory_pages: 1,
        table_elements: 1,
        ..Default::default()
    });
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let test = program(include_str!("cases/live_limits.js"));
    assert_eq!(run(realm.execute(&test)).unwrap(), Value::Boolean(true));
}

/// Neither a cache image nor a validated module from a permissive store
/// bypasses module size or syntax bounds chosen by the receiving host.
#[test]
fn module_admission() {
    use willclimb::{
        CacheError, EmbeddingLimits, Error, ParseError, Store, export_cache, import_cache, parse,
    };
    let limits = Limits::default();
    assert_eq!((limits.bytes, limits.work), (usize::MAX, usize::MAX));
    let bytes = wat(include_str!("cases/module_admission.wat"));
    let wasm = Wasm::default();
    let module = parse(&wasm, &bytes, limits).unwrap();
    let cached = export_cache(&module.metadata().unwrap());
    let exact = EmbeddingLimits {
        module_bytes: bytes.len(),
        locals: 1,
        ..Default::default()
    };
    for bounds in [
        EmbeddingLimits {
            module_bytes: 0,
            ..exact
        },
        EmbeddingLimits { locals: 0, ..exact },
        EmbeddingLimits {
            function_bytes: 0,
            ..exact
        },
    ] {
        let other = Wasm::with_limits(bounds);
        assert_eq!(
            parse(&other, &bytes, limits).err(),
            Some(ParseError::Disallowed)
        );
        assert_eq!(
            import_cache(&other, &bytes, &cached, limits).err(),
            Some(CacheError::Module(ParseError::Disallowed))
        );
        let mut store = Store::new(&other, conformance_policy());
        assert_eq!(
            run(store.instantiate(&module, |_, _, _| None)).err(),
            Some(Error::Limit(Resource::Modules))
        );
    }
    let other = Wasm::with_limits(exact);
    import_cache(&other, &bytes, &cached, limits).unwrap();
}

/// Each syntax limit can be set independently, including disabling an
/// individual construct by setting its bound to zero.
#[test]
fn syntax_limits() {
    use willclimb::{EmbeddingLimits, parse};
    let wasm = Wasm::default();
    let bytes = wat(include_str!("cases/syntax_limits.wat"));
    let module = parse(&wasm, &bytes, Limits::default()).unwrap();
    module
        .checked_image(&Wasm::with_limits(EmbeddingLimits::default()))
        .unwrap();
    let deny: &[fn(&mut EmbeddingLimits)] = &[
        |l| l.types = 0,
        |l| l.recursion_groups = 0,
        |l| l.subtype_depth = 0,
        |l| l.struct_fields = 0,
        |l| l.functions = 0,
        |l| l.imports = 0,
        |l| l.exports = 0,
        |l| l.globals = 0,
        |l| l.tags = 0,
        |l| l.parameters = 0,
        |l| l.results = 0,
        |l| l.fixed_array_elements = 0,
        |l| l.tables = 0,
        |l| l.memories = 0,
        |l| l.data_segments = 0,
        |l| l.table_minimum = 0,
        |l| l.segment_elements = 0,
        |l| l.declared_memory_pages = 0,
    ];
    for set in deny {
        let mut limits = EmbeddingLimits::default();
        set(&mut limits);
        assert_eq!(
            module.checked_image(&Wasm::with_limits(limits)).err(),
            Some(willclimb::module::AdmissionError::Limit),
            "{limits:?}"
        );
    }
}

/// The callback service can refuse a nested Wasm-to-JS call before dispatch.
#[test]
fn callback_admission() {
    use jillclimb::{ExecutionError, Fault};
    use jillclimb_wasm_js_host::Error;
    use willclimb::{Error as WasmError, HostError};

    let bytes = wat(include_str!("cases/callback_admission.wat"));
    let code = program(&format!(
        include_str!("cases/callback_admission.js.in"),
        bytes = bytes
    ));
    for n in [0, 1, 2, usize::MAX] {
        let policy = conformance_policy();
        let mut wasm = Wasm::default();
        wasm.max_callbacks = Some(n);
        let js = Javascript::new(&wasm, policy.clone(), Limits::default());
        let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
        let result = run(realm.execute(&code));
        if n < 2 {
            assert!(matches!(
                result,
                Err(ExecutionError::Fault(Fault::Host(Error::Wasm(
                    WasmError::Host(HostError::Denied)
                ))))
            ));
        } else {
            assert_eq!(result.unwrap(), Value::Number(42.0));
        }
    }
}

/// A reference of the right general kind but the wrong signature fails
/// inside the import adapter, before later results and Wasm cleanup run.
#[test]
fn callback_result_validation() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let bytes = wat(include_str!("cases/callback_result_validation.wat"));
    let code = program(&format!(
        include_str!("cases/callback_result_validation.js.in"),
        bytes = bytes
    ));
    assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
}

fn concrete_refs(script: &str) {
    let bytes = wat(include_str!("cases/concrete_refs.wat"));
    let code = program(&format!(
        include_str!("cases/concrete_refs.js.in"),
        bytes = bytes,
        script = script
    ));
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let js = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&js, &policy, SERVICE)).unwrap();
    assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
}

/// Mutable globals reject raw values during linking, after import getters have run.
#[test]
fn import_global_mutability() {
    let bytes = wat(include_str!("cases/import_global_mutability.wat"));
    let result = construct_in_realms(&format!(
        include_str!("cases/import_global_mutability.js.in"),
        bytes = bytes
    ));
    assert_eq!(result, Value::Boolean(true));
}

/// Convert raw references against the importing module before reading the next property.
#[test]
fn import_global_concrete_reference() {
    let bytes = wat(include_str!("cases/import_global_concrete_reference.wat"));
    concrete_refs(&format!(
        include_str!("cases/import_global_concrete_reference.js.in"),
        bytes = bytes
    ));
}

/// An imported externref can wrap an integer even in the first instance.
#[test]
fn import_global_externref() {
    let bytes = wat(include_str!("cases/import_global_externref.wat"));
    let result = construct_in_realms(&format!(
        include_str!("cases/import_global_externref.js.in"),
        bytes = bytes
    ));
    assert_eq!(result, Value::Boolean(true));
}

/// Active segments can expose an externref even if the start function traps.
#[test]
fn externrefs_survive_start_trap() {
    let bytes = wat(include_str!("cases/externrefs_survive_start_trap.wat"));
    let result = construct_in_realms(&format!(
        include_str!("cases/externrefs_survive_start_trap.js.in"),
        bytes = bytes
    ));
    assert_eq!(result, Value::Boolean(true));
}

/// Active segments can expose a callback even if the start function traps.
#[test]
fn callbacks_survive_start_trap() {
    let bytes = wat(include_str!("cases/callbacks_survive_start_trap.wat"));
    let result = construct_in_realms(&format!(
        include_str!("cases/callbacks_survive_start_trap.js.in"),
        bytes = bytes
    ));
    assert_eq!(result, Value::Boolean(true));
}

/// A mismatched function signature blocks subsequent argument conversions.
#[test]
fn concrete_argument() {
    concrete_refs(include_str!("cases/concrete_argument.js"));
}

/// Exported objects match their declared supertypes across instances, not just their kind.
#[test]
fn concrete_subtype() {
    concrete_refs(include_str!("cases/concrete_subtype.js"));
}

/// A bad payload reference stops before coercing a later payload element.
#[test]
fn concrete_payload() {
    concrete_refs(include_str!("cases/concrete_payload.js"));
}

/// An invalid element is rejected even when the table64 size is unrepresentable.
#[test]
fn concrete_table() {
    concrete_refs(include_str!("cases/concrete_table.js"));
}

/// Imported callbacks use the callable's realm for argument lists, implicit
/// coercions and adapter errors, without trusting the guest's global bindings.
#[test]
fn callback_realm() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default()).with_children();
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    run(realm.install(
        None,
        "child",
        jillclimb::HostBinding::Function {
            arity: 0,
            service: jillclimb_wasm_js_host::CHILD,
        },
    ))
    .unwrap();
    let bytes = wat(include_str!("cases/callback_realm.wat"));
    let code = program(&format!(
        include_str!("cases/callback_realm.js.in"),
        include_str!("callbacks.js"),
        bytes = bytes
    ));
    assert_eq!(run(realm.execute(&code)).unwrap(), Value::Number(0.0));
}

fn with_legacy_callable(
    source: &str,
) -> Result<Value, jillclimb::ExecutionError<jillclimb_wasm_js_host::Error>> {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let binding = jillclimb::HostBinding::HtmlDda {
        service: jillclimb::ExtensionId::new(0),
    };
    run(realm.install(None, "legacy", binding)).unwrap();
    run(realm.execute(&program(source)))
}

/// `ToBigInt` must reject a Number returned by an HTMLDDA object's `valueOf`.
#[test]
fn wide_size_rejects_number() {
    let result = with_legacy_callable(include_str!("cases/wide_size_rejects_number.js"));
    assert_eq!(result.unwrap(), Value::Boolean(true));
}

/// An HTMLDDA result from `@@toPrimitive` is an object, not a second
/// conversion target. Ordinary `valueOf` instead falls through to `toString`.
#[test]
fn wide_index_rejects_object_result() {
    let result = with_legacy_callable(include_str!("cases/wide_index_rejects_object_result.js"));
    assert_eq!(result.unwrap(), Value::Boolean(true));
}

/// A callable HTMLDDA `valueOf` must reach the host even if its service is
/// unavailable. Falling through to `toString` would mask the missing grant.
#[test]
fn wide_index_calls_legacy_method() {
    use jillclimb::{Capability, ExecutionError, Fault};

    let result = with_legacy_callable(include_str!("cases/wide_index_calls_legacy_method.js"));
    assert!(matches!(
        result,
        Err(ExecutionError::Fault(Fault::MissingCapability(
            Capability::Extension
        )))
    ));
}

/// A function reference first exposed to a callback acquires its realm.
/// Later exposures reuse that function, even when they cross back.
#[test]
fn callback_function_realm() {
    let bytes = wat(include_str!("cases/callback_function_realm.wat"));
    let result = construct_in_realms(&format!(
        include_str!("cases/callback_function_realm.js.in"),
        bytes = bytes
    ));
    assert_eq!(result, Value::Number(0.0));
}

/// Equal slot numbers in distinct Wasm address spaces must not alias.
/// Reject a wrong-kind import without disturbing a later valid instance.
#[test]
fn reexport_imports() {
    let producer = wat(include_str!("cases/reexport_imports.wat"));
    let consumer = wat(include_str!("cases/reexport_imports_2.wat"));
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let test = program(&format!(
        include_str!("cases/reexport_imports.js.in"),
        producer = producer,
        consumer = consumer
    ));
    assert_eq!(run(realm.execute(&test)).unwrap(), Value::Boolean(true));
}

/// A bridge scratch writer cannot reorder the decoded operands of a guest call.
#[test]
fn argument_order() {
    let bytes = wat(include_str!("cases/argument_order.wat"));
    let setup = program(&format!(
        include_str!("cases/argument_order.js.in"),
        bytes = bytes
    ));
    let call = program(include_str!("cases/argument_order.js"));
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = fund(
        &wasm,
        jillclimb_extension_wasm::realm(&host, &policy, SERVICE),
    )
    .unwrap();
    fund(&wasm, realm.execute(&setup)).unwrap();
    // Only the first call appends to bridge scratch. Once it is funded,
    // neither the bridge nor the operand stack appends live arguments.
    for remaining in [None, Some(Damage::ReversePair)] {
        wasm.local.faults().next = Some(Damage::ReversePair);
        let result = fund(&wasm, realm.execute(&call)).unwrap();
        assert_eq!(wasm.local.faults().next.take(), remaining);
        assert_eq!(result, Value::Number(11.0));
    }
}

/// An incomplete operand buffer cannot invoke Wasm. Its funded capacity
/// remains checkpointable even when the host drops an initialized row.
#[test]
fn incomplete_arguments() {
    let bytes = wat(include_str!("cases/incomplete_arguments.wat"));
    let setup = program(&format!(
        include_str!("cases/argument_order.js.in"),
        bytes = bytes
    ));
    let call = program(include_str!("cases/incomplete_arguments.js"));
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let limits = Limits::default();
    let host = Javascript::new(&wasm, policy.clone(), limits);
    let realm = fund(
        &wasm,
        jillclimb_extension_wasm::realm(&host, &policy, SERVICE),
    )
    .unwrap();
    fund(&wasm, realm.execute(&setup)).unwrap();
    wasm.local.faults().skip_after = Some(1);
    assert!(matches!(
        fund(&wasm, realm.execute(&call)),
        Err(jillclimb::ExecutionError::Fault(jillclimb::Fault::Host(
            jillclimb_wasm_js_host::Error::Wasm(willclimb::Error::InvalidState)
        )))
    ));
    let mut stream = Stream::default();
    let saved = host
        .bridge
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .bound()
        .unwrap()
        .snapshot(&mut stream)
        .unwrap();
    assert_eq!(saved.capacity, 2);
    let fresh = Wasm::default();
    fund(
        &fresh,
        jillclimb_extension_wasm::Bridge::restore(
            &mut jillclimb_extension_wasm::RestoreCatalog::new(&fresh),
            policy,
            limits,
            &saved,
            &mut jillclimb_wasm_host::Reader(&stream.0),
        ),
    )
    .unwrap();
}

/// A private exception can propagate out of Wasm without granting its payload.
#[test]
fn bridge_private_payload() {
    let bytes = wat(include_str!("cases/bridge_private_payload.wat"));
    let result = construct_in_realms(&format!(
        include_str!("cases/bridge_private_payload.js.in"),
        bytes = bytes
    ));
    assert_eq!(result, Value::Boolean(true));
}

/// A caller cannot nominate an exposed mirror as a custom section destination.
#[test]
fn metadata_cannot_overwrite_an_exposed_mirror() {
    let mut bytes = wat(include_str!(
        "cases/rejected_metadata_keeps_the_mirror_clean.wat"
    ));
    bytes.extend_from_slice(&[0, 3, 1, b'x', 42]);
    let result = construct_in_realms(&format!(
        include_str!("cases/metadata_cannot_overwrite_an_exposed_mirror.js.in"),
        bytes = bytes
    ));
    assert_eq!(result, Value::Boolean(true));
}

/// Reflection compares exact UTF-16 names and copies each matching payload
/// into fresh storage without consulting guest prototypes.
#[test]
fn custom_section_identity() {
    assert_eq!(
        construct_in_realms(include_str!("cases/custom_section_identity.js")),
        Value::Boolean(true)
    );
}

/// Refusing an initializer must not retain the standalone table definition.
#[test]
fn rejected_table_initializer_preserves_catalog() {
    let wasm = Wasm::with_limits(jillclimb_extension_wasm::WEB_LIMITS);
    let policy = conformance_policy();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let before = wasm.retained_modules();
    let rejected = program(include_str!("cases/rejected_table_initializer.js"));
    assert_eq!(run(realm.execute(&rejected)).unwrap(), Value::Boolean(true));
    assert_eq!(wasm.retained_modules(), before);
    let retry = program(include_str!("cases/retry_table_initializer.js"));
    assert_eq!(run(realm.execute(&retry)).unwrap(), Value::Boolean(true));
    // A matching cached definition still requires a valid initializer.
    assert_eq!(run(realm.execute(&rejected)).unwrap(), Value::Boolean(true));
    assert_eq!(wasm.retained_modules(), before + 1);
}

/// Failed sequence conversion stops without exposing the iterator to a return hook.
#[test]
fn conversion_failure_keeps_iterator_private() {
    let policy = conformance_policy();
    let wasm = Wasm::default();
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(jillclimb_extension_wasm::realm(&host, &policy, SERVICE)).unwrap();
    let check = program(include_str!("cases/conversion_failure.js"));
    assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
}
