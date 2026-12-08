//! Dynamic import expression and rejection through the public VM.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::pin::pin;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Capability, CompileOptions, ExecutionError, Fault, Goal, Limit, Policy, Program, Realm,
    Resource, Value, compile, export_cache, import_cache,
};
use jillclimb_snapshot_examples::{Encoding, Output};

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
        "
        let log = 0, marker = {};
        function fail() { throw marker; }
        try { import(fail(), log = 100); }
        catch (e) { if (e === marker) log++; }
        let specifier = { toString() { log = 100; } };
        try { import(specifier, fail()); }
        catch (e) { if (e === marker) log++; }
        try { import(unknown, log = 100); }
        catch (e) { if (e instanceof ReferenceError) log++; }
        log;
    ",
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
        evaluate(
            &instance,
            "
            let trace = '', marker = {};
            let spec = { toString() { throw 12; } };
            function fail() { throw marker; }
            if (false) import.source('unused');
            false && import.defer('unused');
            try { import.source(fail()); }
            catch (e) { if (e === marker) trace += 'a'; }
            try { import.defer(fail(), trace = 'unexpected'); }
            catch (e) { if (e === marker) trace += 'b'; }
            try { import.defer(spec, fail()); }
            catch (e) { if (e === marker) trace += 'c'; }
            try { import.source(absentName); }
            catch (e) { if (e instanceof ReferenceError) trace += 'd'; }
            trace === 'abcd';
            "
        ),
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
        evaluate(
            &instance,
            "
        let trace = '', marker = {}, intrinsic = Promise;
        let source = { [Symbol.toPrimitive](hint) { trace += hint; throw marker; } };
        let deferred = { toString() { trace += 'c'; return 'dep'; } };
        let options = { get with() { trace += 'd'; return {
            get first() { trace += 'e'; return 1; },
            get last() { trace += 'f'; throw marker; }
        }; } };
        Promise = function() { throw 1; };
        let a = import.source(source);
        let b = import.defer((trace += 'a', deferred), (trace += 'b', options),);
        a.catch(e => { if (e === marker) trace += 'A'; });
        b.catch(e => { if (e === marker) trace += 'B'; });
        import.source(Symbol()).catch(e => { if (e instanceof TypeError) trace += 'C'; });
        import.defer('dep', null).catch(e => { if (e instanceof TypeError) trace += 'D'; });
        a instanceof intrinsic && b instanceof intrinsic && trace === 'stringabcdef';
    "
        ),
        Value::Boolean(true)
    );
    for _ in 0..4 {
        assert!(next_job(&instance));
    }
    assert_eq!(
        evaluate(&instance, "trace === 'stringabcdefABCD'"),
        Value::Boolean(true)
    );
    assert!(!next_job(&instance));
}

/// A live phase survives callbacks and cache reuse. Until explicitly
/// supported by the loader, it must stop execution before ordinary resolution.
#[test]
fn live_phases_cannot_request_ordinary_loads() {
    for source in [
        "try { import.source('dep'); } catch(e) {}",
        "import.source({ toString() { return 'dep'; }, get with() { throw 1; } })",
        "import.defer('dep')",
        "(() => import.defer({toString(){return 'dep'}}, {get with(){return {}}}))()",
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
        "
        let trace = '', marker = {}, intrinsic = Promise;
        let spec = { [Symbol.toPrimitive](hint) { trace += hint; throw marker; } };
        let options = { get with() { trace += 'unexpected'; } };
        Promise = function(){ throw 1; };
        let p = import((trace += 'a', spec), (trace += 'b', options),);
        if (!(p instanceof intrinsic)) throw 2;
        p.catch(e => { if (e === marker) trace += '!'; });
        trace === 'abstring';
    ",
    );
    assert_eq!(result, Value::Boolean(true));
    assert!(next_job(&instance));
    assert_eq!(
        evaluate(&instance, "trace === 'abstring!'"),
        Value::Boolean(true)
    );
    assert!(!next_job(&instance));
}

/// Attribute collection consults own enumerable string keys in order.
/// A later throwing getter supersedes an earlier invalid attribute value.
#[test]
fn attribute_collection() {
    let instance = Realm::new(&Local, &Policy::default());
    let result = evaluate(
        &instance,
        "
        let trace = '', reason = {};
        let spec = { toString(){ trace += 'a'; return 'dep'; } };
        let attrs = {
            get first() { trace += 'c'; return false; },
            get last() { trace += 'd'; throw reason; }
        };
        let opts = Object.create({ get with() { if (this === opts) trace += 'b'; return attrs; } });
        import(spec, opts).catch(e => { if (e === reason) trace += '!'; });
        trace === 'abcd';
    ",
    );
    assert_eq!(result, Value::Boolean(true));
    assert!(next_job(&instance));
    assert_eq!(
        evaluate(&instance, "trace === 'abcd!'"),
        Value::Boolean(true)
    );
    assert!(!next_job(&instance));
}

/// Invalid shapes and unsupported keys are native `TypeError` rejections.
/// Specifier conversion and the options getter may throw any guest value.
#[test]
fn invalid_inputs() {
    let instance = Realm::new(&Local, &Policy::default());
    evaluate(
        &instance,
        "
        let types = 0, raw = 0;
        function typed(e) { if (e instanceof TypeError) types++; }
        import('dep', null).catch(typed);
        import('dep', 0).catch(typed);
        import('dep', {with: 'json'}).catch(typed);
        import('dep', {with: {invalid: 'value'}}).catch(typed);
        import(Symbol()).catch(typed);
        import({ toString() { throw 42; } }).catch(e => raw += e);
        import('dep', { get with() { throw 17; } }).catch(e => raw += e);
    ",
    );
    for _ in 0..7 {
        assert!(next_job(&instance));
    }
    assert!(!next_job(&instance));
    assert_eq!(
        evaluate(&instance, "types === 5 && raw === 59"),
        Value::Boolean(true)
    );
}

/// No script, module or captured closure can infer loading authority
/// from a syntactically valid request under either preset.
#[test]
fn no_ambient_loader() {
    for source in [
        "try { import('dep'); } catch(e) {}",
        "import('dep', { get assert() { throw 1; } });",
        "import('dep', { with: Object.create({ inherited: true }) });",
        "(()=>import('dep', { with: { get [Symbol()]() { throw 2; } } }))();",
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
    let program = script(
        "
        let reason={}, seen;
        function f(){ return import('dep', { get with(){ throw reason; } }); }
        let pending=f().catch(e => { seen=e; });
    ",
    );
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
            assert_eq!(evaluate(realm, "seen===reason"), Value::Boolean(true));
            assert!(!next_job(realm));
        }
    }
}

/// Guest-frame exhaustion in a conversion never becomes a catchable
/// exception or a promise rejection, even under an otherwise unlimited preset.
#[test]
fn limits_bypass_handlers() {
    let program = script("try { import({ toString() { throw 1; } }).catch(() => 0); } catch(e) {}");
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
            let value = evaluate(
                &instance,
                "
                let left=256;
                let attrs = { get key() { if (--left) go(); return null; } };
                let spec = { toString() { return 'dep'; } };
                function go() { return import(spec, { get with() { return attrs; } }); }
                go(); left;
            ",
            );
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
    evaluate(&instance, "
        let log='', reason={}, ok=false;
        let attrs=new Proxy({}, {
            ownKeys() { log+='K'; return [Symbol(),'hidden','a','b']; },
            getOwnPropertyDescriptor(t,k) { log+='D'+k; return {configurable:true,enumerable:k!=='hidden'}; },
            get(t,k,r) {
                if(r!==attrs) throw 1;
                log+='G'+k;
                if (k==='b') throw reason;
                return 13;
            }
        });
        let options=new Proxy({}, {
            get(t,k,r) { if(r!==options || k!=='with') throw 2; log+='W'; return attrs; }
        });
        import('dep',options).catch(e=>{ ok=e===reason; });
    ");
    assert!(next_job(&instance));
    assert_eq!(
        evaluate(&instance, "ok && log === 'WKDhiddenDaGaDbGb'"),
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
