//! Dynamic import expression and rejection through the public VM.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::pin::pin;

use jillclimb::{
    Capability, CompileOptions, ExecutionError, Fault, Goal, Limit, Policy, Program, Realm,
    Resource, Value, compile, export_cache, import_cache,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

struct Loader;

impl jillclimb_import_permission::ImportHost for Loader {
    type Imports = jillclimb_host::AllowImports;

    fn imports(&self) -> &Self::Imports {
        &jillclimb_host::AllowImports
    }
}

fn script(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap()
}

fn evaluate(instance: &Realm<'_, Local>, source: &str) -> Value {
    run(pin!(instance.execute(&script(source)))).unwrap()
}

fn next_job(instance: &Realm<'_, Local>) -> bool {
    run(pin!(instance.run_next_job())).unwrap()
}

/// The specifier and options expressions are evaluated before either
/// argument is converted. Their abrupt completions propagate synchronously.
#[test]
fn arguments_throw_synchronously() {
    let instance = Realm::new(&Local, &Policy::default());
    let value = evaluate(
        &instance,
        include_str!("cases/arguments_throw_synchronously.js"),
    );
    assert_eq!(value, Value::Number(3.0));
    assert!(!next_job(&instance));
}

/// Source and deferred argument failures are synchronous, including an
/// options failure before a specifier's string conversion.
#[test]
fn phase_arguments() {
    let instance = Realm::new(&Local, &Policy::default());
    assert_eq!(
        evaluate(&instance, include_str!("cases/phase_arguments.js")),
        Value::Boolean(true)
    );
    assert!(!next_job(&instance));
}

/// Conversion and attribute errors reject intrinsic promises with their
/// original values. Deferred options are evaluated before conversion.
#[test]
fn phase_rejection_order() {
    let instance = Realm::new(&Local, &Policy::default());
    assert_eq!(
        evaluate(&instance, include_str!("cases/phase_rejection_order.js")),
        Value::Boolean(true)
    );
    for _ in 0..4 {
        assert!(next_job(&instance));
    }
    assert_eq!(
        evaluate(&instance, include_str!("cases/phase_rejection_order_2.js")),
        Value::Boolean(true)
    );
    assert!(!next_job(&instance));
}

/// A live phase survives callbacks and cache reuse. Until explicitly
/// supported by the loader, it must stop execution before ordinary resolution.
#[test]
fn live_phases_cannot_request_ordinary_loads() {
    for source in [
        include_str!("cases/live_phases_cannot_request_ordinary_loads.js"),
        include_str!("cases/live_phases_cannot_request_ordinary_loads_2.js"),
        include_str!("cases/live_phases_cannot_request_ordinary_loads_3.js"),
        include_str!("cases/live_phases_cannot_request_ordinary_loads_4.js"),
    ] {
        for goal in [Goal::Module, Goal::Script] {
            let options = CompileOptions {
                goal,
                strict: false,
            };
            let program = run(compile(&Local, source, options, &Policy::default())).unwrap();
            for policy in [Policy::default(), Policy::permissive()] {
                let imported = run(import_cache(
                    &Local,
                    source,
                    options,
                    &policy,
                    &mut export_cache(&program),
                ))
                .unwrap();
                for code in [&program, &imported] {
                    let instance = Realm::new(&Local, &policy);
                    let result = run(instance.execute(code));
                    assert!(
                        matches!(result, Err(ExecutionError::Fault(Fault::Unsupported))),
                        "{source}: {result:?}"
                    );
                }
            }
        }
    }
}

/// Coercion receives the string hint after options evaluation and before
/// reading `with`. A throwing method rejects an intrinsic promise.
#[test]
fn rejection_timing_and_identity() {
    let instance = Realm::new(&Local, &Policy::default());
    let result = evaluate(
        &instance,
        include_str!("cases/rejection_timing_and_identity.js"),
    );
    assert_eq!(result, Value::Boolean(true));
    assert!(next_job(&instance));
    assert_eq!(
        evaluate(
            &instance,
            include_str!("cases/rejection_timing_and_identity_2.js")
        ),
        Value::Boolean(true)
    );
    assert!(!next_job(&instance));
}

/// Attribute collection consults own enumerable string keys in order.
/// A later throwing getter supersedes an earlier invalid attribute value.
#[test]
fn attribute_collection() {
    let instance = Realm::new(&Local, &Policy::default());
    let result = evaluate(&instance, include_str!("cases/attribute_collection.js"));
    assert_eq!(result, Value::Boolean(true));
    assert!(next_job(&instance));
    assert_eq!(
        evaluate(&instance, include_str!("cases/attribute_collection_2.js")),
        Value::Boolean(true)
    );
    assert!(!next_job(&instance));
}

/// Invalid shapes and unsupported keys are native `TypeError` rejections.
/// Specifier conversion and the options getter may throw any guest value.
#[test]
fn invalid_inputs() {
    let instance = Realm::new(&Local, &Policy::default());
    evaluate(&instance, include_str!("cases/invalid_inputs.js"));
    for _ in 0..7 {
        assert!(next_job(&instance));
    }
    assert!(!next_job(&instance));
    assert_eq!(
        evaluate(&instance, include_str!("cases/invalid_inputs_2.js")),
        Value::Boolean(true)
    );
}

/// No script, module or captured closure can infer loading authority
/// from a syntactically valid request under either preset.
#[test]
fn no_ambient_loader() {
    for source in [
        include_str!("cases/no_ambient_loader.js"),
        include_str!("cases/no_ambient_loader_2.js"),
        include_str!("cases/no_ambient_loader_3.js"),
        include_str!("cases/no_ambient_loader_4.js"),
    ] {
        for policy in [Policy::default(), Policy::permissive()] {
            for goal in [Goal::Module, Goal::Script] {
                let program = run(compile(
                    &Local,
                    source,
                    CompileOptions {
                        goal,
                        strict: false,
                    },
                    &policy,
                ))
                .unwrap();
                let instance = Realm::new(&Local, &policy);
                let imported = run(import_cache(
                    &Local,
                    source,
                    program.options(),
                    &policy,
                    &mut export_cache(&program),
                ))
                .unwrap();
                let result = run(instance.execute(&imported));
                assert!(
                    matches!(
                        result,
                        Err(ExecutionError::Fault(Fault::MissingCapability(
                            Capability::ModuleLoader
                        )))
                    ),
                    "{source}: {result:?}"
                );
            }
        }
    }
}

/// A rejected import and its queued handler retain identity in both
/// encodings. Restored closures still use the rejected import's original reason.
#[test]
fn snapshot_rejected_import() {
    let policy = Policy::default();
    let program = script(include_str!("cases/snapshot_rejected_import.js"));
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let instance = Realm::new(&Local, &policy);
        run(instance.execute(&program)).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = instance.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for realm in [&instance, &restored] {
            assert!(next_job(realm));
            assert_eq!(
                evaluate(realm, include_str!("cases/snapshot_rejected_import_2.js")),
                Value::Boolean(true)
            );
            assert!(!next_job(realm));
        }
    }
}

/// Guest-frame exhaustion in a conversion never becomes a catchable
/// exception or a promise rejection, even under an otherwise unlimited preset.
#[test]
fn limits_bypass_handlers() {
    let program = script(include_str!("cases/limits_bypass_handlers.js"));
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Frames, Limit::Finite(1));
        let instance = Realm::new(&Local, &policy);
        assert!(matches!(
            run(instance.execute(&program)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
        ));
    }
}

/// Guest callbacks through the conversion and attribute phases fit a
/// 64 KiB native stack even with hundreds of nested guest imports.
#[test]
fn bounded_stack() {
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            let instance = Realm::new(&Local, &Policy::permissive());
            let value = evaluate(&instance, include_str!("cases/bounded_stack.js"));
            assert_eq!(value, Value::Number(0.0));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Proxy reads enumerate descriptors after own keys and skip symbols and
/// hidden properties. The rejection receives the original thrown value.
#[test]
fn proxy_attributes() {
    let instance = Realm::new(&Local, &Policy::default());
    evaluate(&instance, include_str!("cases/proxy_attributes.js"));
    assert!(next_job(&instance));
    assert_eq!(
        evaluate(&instance, include_str!("cases/proxy_attributes_2.js")),
        Value::Boolean(true)
    );
    assert!(!next_job(&instance));
}

/// Prototype lookup, promise jobs and Proxy dispatch through import
/// intermediates share a bounded host stack.
#[test]
fn callback_stack() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            attribute_collection();
            proxy_attributes();
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Equal slot numbers cannot transfer a referrer across specifier conversions.
#[test]
fn suspended_referrer_belongs_to_its_heap() {
    use jillclimb_bigint_store::BigInts;
    use jillclimb_bytecode::ImportPhase;
    use jillclimb_call::CallStep;
    use jillclimb_import_permission::ImportGrant;
    use jillclimb_intrinsic::Intrinsic;
    use jillclimb_jobs::{Job, OwnedJobs};
    use jillclimb_module_import::{Caller, Request, begin, resume};
    use jillclimb_programs::Programs;

    let code = script(include_str!(
        "cases/suspended_referrer_belongs_to_its_heap.js"
    ));
    let start = |allowed| {
        let mut budget = jillclimb::Budget::new(&Policy::default());
        let mut heap = run(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let mut jobs = OwnedJobs::new();
        let mut programs = Programs::new();
        let id = run(programs.retain(&Local, &mut budget, &code)).unwrap();
        programs.link_heap(&budget, &mut heap).unwrap();
        let grant = if allowed {
            ImportGrant::sample(&Loader)
        } else {
            None
        };
        run(heap.reserve(&Local, &mut budget, 2, 1)).unwrap();
        let name = heap.intern_str(&Local, &mut budget, "x").unwrap();
        let specifier = Value::Object(heap.intrinsic(Intrinsic::ObjectPrototype).unwrap());
        let caller = Caller::new(
            &mut jobs,
            &mut heap,
            &budget,
            grant.as_ref(),
            &programs,
            Some(id),
        )
        .unwrap();
        let request = Request {
            phase: ImportPhase::Evaluation,
            specifier,
            options: Value::Undefined,
        };
        let mut integers = BigInts::new();
        let step = run(pin!(begin(
            &Local,
            &mut budget,
            &mut heap,
            &mut integers,
            caller,
            request
        )))
        .unwrap();
        let (CallStep::Call { resume, .. } | CallStep::Forward { resume, .. }) = step else {
            panic!("expected a specifier conversion")
        };
        (resume, heap, jobs, budget, integers, programs, name)
    };

    let (yes, mut source, mut loads, mut budget, mut integers, _programs, name) = start(true);
    let (no, mut peer, mut jobs, mut other, mut values, _images, key) = start(false);
    assert_eq!(name, key);
    assert_eq!(source.slot_count().unwrap(), peer.slot_count().unwrap());
    let fuel = other.used(Resource::Fuel);
    // Even a throwing reply must use the issuing heap's payer before conversion.
    assert!(matches!(
        run(pin!(resume(
            &Local,
            &mut other,
            &mut source,
            &mut integers,
            &mut loads,
            yes,
            Err(Value::Null)
        ))),
        Err(Fault::InvalidState)
    ));
    assert_eq!(other.used(Resource::Fuel), fuel);
    assert!(loads.peek().unwrap().is_none());
    let reply = Ok(Value::String(key));
    assert!(matches!(
        run(pin!(resume(
            &Local,
            &mut other,
            &mut peer,
            &mut values,
            &mut jobs,
            yes,
            reply
        ))),
        Err(Fault::InvalidState)
    ));
    assert_eq!(other.used(Resource::Fuel), fuel);
    assert!(jobs.peek().unwrap().is_none());
    assert!(matches!(
        run(pin!(resume(
            &Local,
            &mut other,
            &mut peer,
            &mut values,
            &mut jobs,
            no,
            reply
        ))),
        Err(Fault::MissingCapability(Capability::ModuleLoader))
    ));
    run(pin!(resume(
        &Local,
        &mut budget,
        &mut source,
        &mut integers,
        &mut loads,
        yes,
        reply
    )))
    .unwrap();
    assert!(matches!(loads.peek().unwrap(), Some(Job::Import(_))));
}

/// A peer registry can give identical generated code a different loader referrer.
#[test]
fn inherited_referrer_keeps_the_callers_registry() {
    use jillclimb_bigint_store::BigInts;
    use jillclimb_bytecode::ImportPhase;
    use jillclimb_import_permission::ImportGrant;
    use jillclimb_jobs::OwnedJobs;
    use jillclimb_module_import::{Caller, Request, begin};
    use jillclimb_programs::Programs;

    let policy = Policy::permissive();
    let mut budget = jillclimb::Budget::new(&policy);
    let mut heap = run(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let units = include_str!("cases/inherited_referrer_keeps_the_callers_registry.js")
        .encode_utf16()
        .collect::<Vec<_>>();
    let eval = jillclimb_dynamic::Source::Eval {
        units: &units,
        strict: false,
        scope: jillclimb_dynamic::EvalScope::Global,
    };
    let mut table = |peer| {
        let mut programs = Programs::new();
        let first = run(programs.retain(
            &Local,
            &mut budget,
            &script(include_str!(
                "cases/inherited_referrer_keeps_the_callers_registry_2.js"
            )),
        ))
        .unwrap();
        let second = run(programs.retain(
            &Local,
            &mut budget,
            &script(include_str!(
                "cases/inherited_referrer_keeps_the_callers_registry_3.js"
            )),
        ))
        .unwrap();
        let source = if peer { second } else { first };
        let copy = run(eval.compile(&Local, &mut budget))
            .unwrap()
            .unwrap()
            .image;
        let caller = run(programs.adopt_from(&Local, copy, Some(source))).unwrap();
        (programs, source, caller)
    };
    let (local, source, caller) = table(false);
    let (foreign, other, same) = table(true);
    assert_eq!(caller, same);
    assert_ne!(source, other);
    local.link_heap(&budget, &mut heap).unwrap();
    let mut jobs = OwnedJobs::new();
    let grant = ImportGrant::sample(&Loader);
    run(heap.reserve(&Local, &mut budget, 2, 1)).unwrap();
    let name = heap.intern_str(&Local, &mut budget, "x").unwrap();
    let mut integers = BigInts::new();
    let fuel = budget.used(Resource::Fuel);
    assert!(matches!(
        Caller::new(
            &mut jobs,
            &mut heap,
            &budget,
            grant.as_ref(),
            &foreign,
            Some(caller)
        ),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::Fuel), fuel);
    assert!(jobs.peek().unwrap().is_none());
    let caller = Caller::new(
        &mut jobs,
        &mut heap,
        &budget,
        grant.as_ref(),
        &local,
        Some(caller),
    )
    .unwrap();
    let request = Request {
        phase: ImportPhase::Evaluation,
        specifier: Value::String(name),
        options: Value::Undefined,
    };
    run(pin!(begin(
        &Local,
        &mut budget,
        &mut heap,
        &mut integers,
        caller,
        request
    )))
    .unwrap();
    let pending = jillclimb_module_jobs::pending(&jobs, grant.as_ref())
        .unwrap()
        .unwrap();
    assert_eq!(pending.import().referrer, source.0);
    let request = jillclimb_module_jobs::request(&local, &heap, &budget, &pending).unwrap();
    assert_eq!(
        request.referrer().source(),
        Some(include_str!(
            "cases/inherited_referrer_keeps_the_callers_registry_2.js"
        ))
    );
}
