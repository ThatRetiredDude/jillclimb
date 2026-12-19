//! Tail position calls through the public compiler and VM.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::bytecode::{
    Builder, Function, FunctionId, FunctionKind, Instruction, Layout, Register, Sections, Target,
};
use jillclimb::{
    Budget, CompileOptions, ExecutionError, Fault, Limit, Policy, Program, Realm, Resource, Value,
    ValueHandle, compile, export_cache, import_cache,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

/// Ordinary returns reuse private scopes, including nested lexical
/// blocks. A closure or mapped argument still keeps its own bindings.
#[test]
fn synchronous_calls_reuse_only_unescaped_scopes() {
    let policy = Policy::permissive();
    let realm = Realm::new(&Local, &policy);
    let setup = include_str!("cases/synchronous_calls_reuse_only_unescaped_scopes_setup.js");
    let setup = run(compile(&Local, setup, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(realm.execute(&setup)).unwrap(), Value::Number(13.0));
    let work = include_str!("cases/synchronous_calls_reuse_only_unescaped_scopes.js");
    let p = run(compile(&Local, work, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(realm.execute(&p)).unwrap(), Value::Number(19.0));
    let used = realm.used(Resource::MemoryBytes).unwrap();
    assert_eq!(run(realm.execute(&p)).unwrap(), Value::Number(20.0));
    assert_eq!(realm.used(Resource::MemoryBytes).unwrap(), used);
}

/// Returning from a caller must preserve scopes kept by its callees,
/// even when their first read happens in a later job.
#[test]
fn nested_calls_can_retain_or_suspend_their_bindings() {
    let policy = Policy::permissive();
    let realm = Realm::new(&Local, &policy);
    let source = include_str!("cases/nested_calls_can_retain_or_suspend_their_bindings.js");
    let p = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let ValueHandle::Object(promise) = run(realm.execute_value(&p)).unwrap() else {
        panic!("expected a promise");
    };
    while run(realm.run_next_job()).unwrap() {}
    assert_eq!(
        realm.promise_result(promise).unwrap(),
        Some(ValueHandle::Boolean(true))
    );
}

/// Strict tail calls transfer the pending return register across different
/// functions, receivers, control-flow joins and lexical depths.
#[test]
fn strict_returns() {
    for source in [
        include_str!("cases/strict_returns.js"),
        include_str!("cases/strict_returns_2.js"),
        include_str!("cases/strict_returns_3.js"),
        include_str!("cases/strict_returns_4.js"),
        include_str!("cases/strict_returns_5.js"),
        include_str!("cases/strict_returns_6.js"),
        include_str!("cases/strict_returns_7.js"),
    ] {
        let p = run(compile(
            &Local,
            source,
            CompileOptions::default(),
            &Policy::default(),
        ))
        .unwrap();
        for mut policy in [Policy::default(), Policy::permissive()] {
            policy.set(Resource::Frames, Limit::Finite(2));
            let realm = Realm::new(&Local, &policy);
            let value = run(realm.execute(&p)).unwrap_or_else(|e| panic!("{source}: {e}"));
            assert_eq!(value, Value::Number(7.0), "{source}");
        }
    }
}

/// A lexical loop can tail-call through 100,000 strict returns without
/// growing the guest stack. The final value and effect arrive exactly once.
#[test]
fn lexical_loop_tail_return() {
    let source = include_str!("cases/lexical_loop_tail_return.js");
    let mut policy = Policy::default();
    policy.set(Resource::Frames, Limit::Finite(2));
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Sloppy calls, post-call work and protected returns keep their frame.
/// A guest catch cannot intercept the frame limit.
#[test]
fn protected_calls() {
    for source in [
        include_str!("cases/protected_calls.js"),
        include_str!("cases/protected_calls_2.js"),
        include_str!("cases/protected_calls_3.js"),
        include_str!("cases/protected_calls_4.js"),
        include_str!("cases/protected_calls_5.js"),
    ] {
        let mut policy = Policy::permissive();
        policy.set(Resource::Frames, Limit::Finite(8));
        let p = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let realm = Realm::new(&Local, &policy);
        assert!(
            matches!(
                run(realm.execute(&p)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ),
            "{source}"
        );
    }
}

/// An apparent tail call cannot replace a constructor's receiver rules
/// or a generator's completion record.
#[test]
fn pending_completion() {
    let source = include_str!("cases/pending_completion.js");
    let policy = Policy::default();
    let p = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(
        run(Realm::new(&Local, &policy).execute(&p)).unwrap(),
        Value::Boolean(true)
    );
}

/// Forwarding wrappers can hand off the original destination once their
/// last effect finishes. Getter and trap invocations still run in order.
#[test]
fn forwarded_calls() {
    for (call, effects) in [
        (include_str!("cases/forwarded_calls.js"), 0),
        (include_str!("cases/forwarded_calls_2.js"), 64),
        (include_str!("cases/forwarded_calls_3.js"), 0),
        (include_str!("cases/forwarded_calls_4.js"), 0),
        (include_str!("cases/forwarded_calls_5.js"), 64),
        (include_str!("cases/forwarded_calls_6.js"), 64),
    ] {
        let source = format!(include_str!("cases/forwarded_calls.js.in"), call = call);
        let mut policy = Policy::default();
        policy.set(Resource::Frames, Limit::Finite(5));
        let p = run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
        let realm = Realm::new(&Local, &policy);
        let value = run(realm.execute(&p)).unwrap_or_else(|e| panic!("{call}: {e}"));
        assert_eq!(value, Value::Number(f64::from(effects)), "{call}");
    }
}

fn caller(end: Target, later: bool) -> Program<Vec<u8>> {
    let policy = Policy::default();
    let mut budget = Budget::new(&policy);
    let options = CompileOptions::default();
    let layout = Layout {
        registers: 1,
        constants: 0,
        instructions: 8,
    };
    let sections = Sections {
        functions: 2,
        ..Sections::default()
    };
    let (mut builder, mut guard) = run(Builder::with_sections(
        &Local,
        &mut budget,
        "",
        options.into(),
        layout,
        sections,
    ))
    .unwrap();
    for entry in [Target(2), Target(6)] {
        builder
            .function(Function {
                kind: FunctionKind::Normal,
                strict: true,
                entry,
                registers: 2,
                length: 1,
                name: None,
                source_start: 0,
                source_end: 0,
            })
            .unwrap();
    }
    let r = Register(0);
    for instruction in [
        Instruction::Closure {
            dst: r,
            function: FunctionId(0),
        },
        Instruction::Return { src: r },
        Instruction::Handler {
            target: end,
            dst: r,
            scopes: 0,
        },
        Instruction::Argument { dst: r, index: 0 },
        Instruction::Call {
            dst: r,
            callee: r,
            count: 0,
        },
        Instruction::Return { src: r },
        if later {
            Instruction::Handler {
                target: Target(7),
                dst: r,
                scopes: 0,
            }
        } else {
            Instruction::Move { dst: r, src: r }
        },
        Instruction::Return { src: r },
    ] {
        builder.emit(instruction).unwrap();
    }
    let raw = run(builder.finish(&Local, &mut guard))
        .unwrap()
        .into_top_level()
        .unwrap();
    run(import_cache(
        &Local,
        "",
        options,
        &policy,
        &mut export_cache(&raw),
    ))
    .unwrap()
}

/// On unwind, a call before the handler's exclusive end must still catch.
/// A later function's handler cannot intercept a call at or beyond that end.
#[test]
fn handler_bound_survives_import_and_restore() {
    let policy = Policy::default();
    let source = include_str!("cases/handler_bound_survives_import_and_restore.js");
    let thrower = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for end in [3, 4, 5] {
        for later in [false, true] {
            let code = caller(Target(end), later);
            assert_eq!(code.may_have_handler(Target(4)), end > 4 || later);
            let realm = Realm::new(&Local, &policy);
            let Some(f) = run(realm.execute_owned_object(&code)).unwrap() else {
                panic!("expected a function");
            };
            let arg = run(realm.execute_owned_object(&thrower)).unwrap().unwrap();
            for encoding in [Encoding::Fixed, Encoding::Varint] {
                let mut out = Output::new(encoding);
                let saved = realm.snapshot(&mut out).unwrap();
                let restored =
                    run(Realm::restore(&Local, &policy, &saved, &mut out.input())).unwrap();
                let restored_f = restored
                    .restored_object(saved.object(f.key()).unwrap())
                    .unwrap();
                let restored_arg = restored
                    .restored_object(saved.object(arg.key()).unwrap())
                    .unwrap();
                for (current, callee, argument) in
                    [(&realm, &f, &arg), (&restored, &restored_f, &restored_arg)]
                {
                    let result = run(current.call(
                        current.object_handle(callee).unwrap(),
                        ValueHandle::Undefined,
                        &[current.object_handle(argument).unwrap().value()],
                    ));
                    if end > 4 {
                        assert_eq!(result.unwrap(), ValueHandle::Number(17.0));
                    } else {
                        assert!(matches!(
                            result,
                            Err(ExecutionError::Exception(value)) if value == ValueHandle::Number(17.0)
                        ));
                    }
                }
            }
        }
    }
}

/// Plain mutual calls need constant live storage even with a finite
/// memory ceiling. Local writes and updates to older bindings stay distinct.
#[test]
fn private_parameters_take_bounded_space() {
    let source = include_str!("cases/private_parameters_take_bounded_space.js");
    let mut policy = Policy::default();
    policy.set(Resource::Frames, Limit::Finite(2));
    policy.set(Resource::MemoryBytes, Limit::Finite(2 * 1024 * 1024));
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let measure = |n: u32| {
        let realm = Realm::new(&Local, &policy);
        let Some(f) = run(realm.execute_object(&program)).unwrap() else {
            panic!("expected a function");
        };
        let args = [ValueHandle::Number(f64::from(n)), ValueHandle::Number(0.0)];
        let calls = n.div_ceil(2);
        assert_eq!(
            run(realm.call(f, ValueHandle::Undefined, &args)).unwrap(),
            ValueHandle::Number(f64::from(n + calls))
        );
        let state = realm.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
        state.budget().used(Resource::MemoryBytes)
    };
    assert_eq!(measure(16), measure(16_385));
}

/// A private chain of lexical or catch bindings can retire with a strict
/// frame. More transfers spend fuel without growing live storage.
#[test]
fn private_lexicals_take_bounded_space() {
    let mut policy = Policy::default();
    policy.set(Resource::Frames, Limit::Finite(2));
    policy.set(Resource::MemoryBytes, Limit::Finite(2 * 1024 * 1024));
    for body in [
        include_str!("cases/private_lexicals_take_bounded_space.js"),
        include_str!("cases/private_lexicals_take_bounded_space_2.js"),
        include_str!("cases/private_lexicals_take_bounded_space_3.js"),
        include_str!("cases/private_lexicals_take_bounded_space_4.js"),
    ] {
        let source = format!(
            include_str!("cases/private_lexicals_take_bounded_space.js.in"),
            body = body
        );
        let program = run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
        let measure = |n: u32| {
            let realm = Realm::new(&Local, &policy);
            let Some(f) = run(realm.execute_object(&program)).unwrap() else {
                panic!("expected a function");
            };
            let n = ValueHandle::Number(f64::from(n));
            let result = run(realm.call(f, ValueHandle::Undefined, &[n]));
            assert_eq!(result.unwrap_or_else(|error| panic!("{body}: {error}")), n);
            let saved = realm.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
            let budget = saved.budget();
            (
                budget.used(Resource::MemoryBytes),
                budget.used(Resource::Fuel),
            )
        };
        let short = measure(16);
        let long = measure(8_193);
        assert_eq!(short.0, long.0, "{body}");
        assert!(short.1 < long.1, "{body}");
    }
}

/// Selected activations export aliases of their block and catch bindings.
/// Retiring later activations leaves both captures intact across restore.
#[test]
fn retained_lexicals_survive_private_tail_calls() {
    let source = include_str!("cases/retained_lexicals_survive_private_tail_calls.js");
    let mut policy = Policy::permissive();
    policy.set(Resource::Frames, Limit::Finite(3));
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        let Some(f) = run(realm.execute_owned_object(&program)).unwrap() else {
            panic!("expected a function");
        };
        let mut out = Output::new(encoding);
        let saved = realm.snapshot(&mut out).unwrap();
        let restored = run(Realm::restore(&Local, &policy, &saved, &mut out.input())).unwrap();
        let resumed = restored
            .restored_object(saved.object(f.key()).unwrap())
            .unwrap();
        for (current, callee) in [(&realm, &f), (&restored, &resumed)] {
            assert_eq!(
                run(current.call(
                    current.object_handle(callee).unwrap(),
                    ValueHandle::Undefined,
                    &[]
                ))
                .unwrap(),
                ValueHandle::Boolean(true)
            );
        }
    }
}

/// Escapes through older objects, eval, nested callbacks and a suspended
/// generator retain the same identities in both snapshot encodings.
#[test]
fn exposed_parameters_survive_later_calls() {
    let source = include_str!("cases/exposed_parameters_survive_later_calls.js");
    let mut policy = Policy::permissive();
    policy.set(Resource::Frames, Limit::Finite(8));
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        let Some(f) = run(realm.execute_owned_object(&program)).unwrap() else {
            panic!("expected a function");
        };
        let mut out = Output::new(encoding);
        let saved = realm.snapshot(&mut out).unwrap();
        let restored = run(Realm::restore(&Local, &policy, &saved, &mut out.input())).unwrap();
        let resumed = restored
            .restored_object(saved.object(f.key()).unwrap())
            .unwrap();
        for (current, callee) in [(&realm, &f), (&restored, &resumed)] {
            assert_eq!(
                run(current.call(
                    current.object_handle(callee).unwrap(),
                    ValueHandle::Undefined,
                    &[]
                ))
                .unwrap(),
                ValueHandle::Boolean(true)
            );
        }
    }
}

/// An expired inner catch cannot hide an outer handler. Keep the
/// protected caller's frame and reuse only the callee's strict tail frame.
#[test]
fn nested_handler_protects_return() {
    let source = include_str!("cases/nested_handler_protects_return.js");
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Frames, Limit::Finite(3));
        assert_eq!(
            run(Realm::new(&Local, &policy).execute(&program)).unwrap(),
            Value::Number(32.0)
        );
        policy.set(Resource::Frames, Limit::Finite(2));
        assert!(matches!(
            run(Realm::new(&Local, &policy).execute(&program)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
        ));
    }
}
