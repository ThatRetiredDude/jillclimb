//! Object environment records through public script compilation and execution.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::bytecode::{Instruction, Target};
use jillclimb::{
    CompileOptions, ExecutionError, Fault, Goal, Limit, Policy, Program, Realm, Resource, Value,
    compile, export_cache, import_cache,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

fn program(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|error| panic!("{source}: {error}"))
}

fn check(source: &str) {
    let code = program(source);
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result = run(realm.execute(&code)).unwrap_or_else(|error| panic!("{source}: {error}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// Ordinary exits, handler transfers, break and continue leave the binding
/// object behind. Wrappers are fresh and nullish inputs throw a guest error.
#[test]
fn scope_depth_and_completion() {
    check(include_str!("cases/scope_depth_and_completion.js"));
    check(include_str!("cases/scope_depth_and_completion_2.js"));
    for source in [
        include_str!("cases/scope_depth_and_completion_3.js"),
        include_str!("cases/scope_depth_and_completion_4.js"),
    ] {
        check(source);
    }
    let realm = Realm::new(&Local, &Policy::default());
    for (source, expected) in [
        (
            include_str!("cases/scope_depth_and_completion_5.js"),
            Value::Undefined,
        ),
        (
            include_str!("cases/scope_depth_and_completion_6.js"),
            Value::Number(3.0),
        ),
    ] {
        assert_eq!(run(realm.execute(&program(source))).unwrap(), expected);
    }
}

/// Only existing names consult @@unscopables. Truthy inherited exclusions
/// hide a name, and non-object exclusion values leave it visible.
#[test]
fn inherited_exclusions() {
    check(include_str!("cases/inherited_exclusions.js"));
    check(include_str!("cases/inherited_exclusions_2.js"));
    check(include_str!("cases/inherited_exclusions_3.js"));
    check(include_str!("cases/inherited_exclusions_4.js"));
}

/// Identifier calls capture their callee and receiver before arguments.
/// A direct eval with the original intrinsic still uses the lexical scope.
#[test]
fn receivers_and_direct_eval() {
    check(include_str!("cases/receivers_and_direct_eval.js"));
    check(include_str!("cases/receivers_and_direct_eval_2.js"));
    check(include_str!("cases/receivers_and_direct_eval_3.js"));
}

/// Lookup captures the original target even if a later effect hides or
/// deletes it. Sloppy stores can recreate it and strict stores must throw.
#[test]
fn recheck_after_effects() {
    check(include_str!("cases/recheck_after_effects.js"));
    check(include_str!("cases/recheck_after_effects_2.js"));
    check(include_str!("cases/recheck_after_effects_3.js"));
    check(include_str!("cases/recheck_after_effects_4.js"));
}

/// Proxy traps observe `HasBinding` before exclusions and `GetBindingValue`
/// or `SetMutableBinding` retests presence. Protected operations ignore changes
/// to the public Reflect helpers.
#[test]
fn protected_methods() {
    check(include_str!("cases/protected_methods.js"));
    check(include_str!("cases/protected_methods_2.js"));
}

/// Throws in either exclusion getter, a proxy presence trap or the
/// selected property reach the source handler before RHS side effects.
#[test]
fn abrupt_resolution() {
    for object in [
        include_str!("cases/abrupt_resolution.raw.js"),
        include_str!("cases/abrupt_resolution_2.raw.js"),
        include_str!("cases/abrupt_resolution_3.raw.js"),
        include_str!("cases/abrupt_resolution_4.raw.js"),
    ] {
        check(&format!(
            include_str!("cases/abrupt_resolution.js.in"),
            object = object
        ));
    }
}

/// An escaped closure keeps the binding object itself. In both encodings
/// a restored alias and the uninterrupted realm see the same mutations.
#[test]
fn captured_object() {
    let policy = Policy::default();
    let source = include_str!("cases/captured_object.js");
    let compiled = program(source);
    let imported = run(import_cache(
        &Local,
        source,
        CompileOptions::default(),
        &policy,
        &mut export_cache(&compiled),
    ))
    .unwrap();
    let advance = program(include_str!("cases/captured_object_2.js"));
    for code in [&compiled, &imported] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(code)).unwrap(), Value::Number(8.0));
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut output = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut output).unwrap();
            let copy = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut output.input(),
            ))
            .unwrap();
            assert_eq!(run(copy.execute(&advance)).unwrap(), Value::Boolean(true));
        }
        assert_eq!(run(realm.execute(&advance)).unwrap(), Value::Boolean(true));
    }
}

/// Nested exclusion getters consume guest frames and never grow the native
/// stack with the nesting depth. Exhaustion cannot reach guest catch.
#[test]
fn metered_getters() {
    let code = program(include_str!("cases/metered_getters.raw.js"));
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(move || {
            for frames in [320, 321] {
                let mut limited = Policy::permissive();
                limited.set(Resource::Frames, Limit::Finite(frames));
                let realm = Realm::new(&Local, &limited);
                let result = run(std::pin::pin!(realm.execute(&code)));
                if frames == 320 {
                    assert!(matches!(
                        result,
                        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                    ));
                } else {
                    assert_eq!(result.unwrap(), Value::Boolean(true));
                }
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Destructuring resolves each target before evaluating its default.
/// A sloppy var recreates a deleted with property. A strict write fails.
#[test]
fn destructuring_defaults_keep_the_selected_binding() {
    for pattern in [
        include_str!("cases/destructuring_defaults_keep_the_selected_binding.raw.js"),
        include_str!("cases/destructuring_defaults_keep_the_selected_binding_2.raw.js"),
    ] {
        check(&format!(
            include_str!("cases/destructuring_defaults_keep_the_selected_binding.js.in"),
            pattern = pattern
        ));
        check(&format!(
            include_str!("cases/destructuring_defaults_keep_the_selected_binding_2.js.in"),
            pattern = pattern
        ));
    }
}

/// Test the cumulative path from a guest scope through a proxy and a
/// recursively invoked setter with a preconverted and a staged key.
#[test]
fn layered_setters() {
    // Construct the owned Send future here, then poll it on the same
    // small thread without retaining a second copy in the caller.
    fn task<'a>(
        realm: &'a Realm<'_, Local>,
        code: &'a Program<Vec<u8>>,
    ) -> impl Future<Output = Result<Value, ExecutionError<std::collections::TryReserveError>>> + Send + 'a
    {
        Box::pin(realm.execute(code))
    }
    let src = include_str!("cases/layered_setters.js");
    let fresh = program(src);
    let cached = run(import_cache(
        &Local,
        src,
        CompileOptions::default(),
        &Policy::default(),
        &mut export_cache(&fresh),
    ))
    .unwrap();
    for code in [fresh, cached] {
        std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(move || {
                for trusted in [false, true] {
                    let policy = if trusted {
                        Policy::permissive()
                    } else {
                        Policy::default()
                    };
                    let realm = Realm::new(&Local, &policy);
                    let result = run(task(&realm, &code));
                    assert_eq!(result.unwrap(), Value::Boolean(true));
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }
}

/// All class code is strict, including inline computed names and heritage in
/// a sloppy frame. `GetBindingValue` rechecks after `@@unscopables` runs.
#[test]
fn strict_class_reads_in_sloppy_frames() {
    for body in [
        include_str!("cases/strict_class_reads_in_sloppy_frames.js"),
        include_str!("cases/strict_class_reads_in_sloppy_frames_2.js"),
        include_str!("cases/strict_class_reads_in_sloppy_frames_3.js"),
        include_str!("cases/strict_class_reads_in_sloppy_frames_4.js"),
        include_str!("cases/strict_class_reads_in_sloppy_frames_5.js"),
        include_str!("cases/strict_class_reads_in_sloppy_frames_6.js"),
        include_str!("cases/strict_class_reads_in_sloppy_frames_7.js"),
        include_str!("cases/strict_class_reads_in_sloppy_frames_8.js"),
        include_str!("cases/strict_class_reads_in_sloppy_frames_9.js"),
    ] {
        check(&format!(
            include_str!("cases/strict_class_reads_in_sloppy_frames.js.in"),
            body = body
        ));
    }
    check(include_str!(
        "cases/strict_class_reads_in_sloppy_frames_10.js"
    ));
    // An unresolvable 'typeof' still returns the string 'undefined'.
    check(include_str!(
        "cases/strict_class_reads_in_sloppy_frames_11.js"
    ));
}

/// Code held by a closure must retain its stricter class reads through
/// cache import, both idle snapshot encodings and later evaluation.
#[test]
fn retained_strict_reads() {
    let source = include_str!("cases/retained_strict_reads.js");
    let compiled = program(source);
    let probe = program(include_str!("cases/retained_strict_reads_2.js"));
    let policy = Policy::default();
    let cached = run(import_cache(
        &Local,
        source,
        CompileOptions::default(),
        &policy,
        &mut export_cache(&compiled),
    ))
    .unwrap();
    for code in [&compiled, &cached] {
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(code)).unwrap();
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut output = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut output).unwrap();
            let restored = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut output.input(),
            ))
            .unwrap();
            assert_eq!(run(restored.execute(&probe)).unwrap(), Value::Boolean(true));
        }
        assert_eq!(run(realm.execute(&probe)).unwrap(), Value::Boolean(true));
    }
}

/// Sloppy direct eval installs a function in the variable environment while
/// its body captures the intervening binding object and lexical environment.
#[test]
fn eval_function_uses_two_environments() {
    check(include_str!("cases/eval_function_uses_two_environments.js"));
}

/// Only a sloppy program needs a stronger selector. Modules keep the
/// historical selector used to compare retained and reloaded code.
#[test]
fn inherited_script_strictness_preserves_module_identity() {
    let source = include_str!("cases/inherited_script_strictness_preserves_module_identity.js");
    for (goal, strict, expected) in [
        (Goal::Script, false, true),
        (Goal::Script, true, false),
        (Goal::Module, false, false),
    ] {
        let options = CompileOptions { goal, strict };
        let code = run(compile(&Local, source, options, &Policy::default())).unwrap();
        let mut seen = [false; 3];
        for pc in 0..code.layout().instructions {
            let (index, site) = match code.instruction(Target(pc)).unwrap() {
                Instruction::LoadName { strict, .. } => (0, strict),
                Instruction::TypeofName { strict, .. } => (1, strict),
                Instruction::GetResolved { strict, .. } => (2, strict),
                _ => continue,
            };
            assert_eq!(site, expected, "{goal:?} read at {pc}");
            seen[index] = true;
        }
        assert_eq!(seen, [true; 3]);
    }
}
