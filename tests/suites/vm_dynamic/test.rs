//! Guest-initiated compilation through the public embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;

use jillclimb::{
    Capability, CompileOptions, ErrorKind, ExecutionError, ExtensionHost, Fault, Host, Limit,
    Policy, Program, Realm, Resource, Value, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

struct Denied;

impl Host for Denied {
    type Error = TryReserveError;
    fn cancelled(&self) -> bool {
        false
    }
}
impl ExtensionHost for Denied {}
jillclimb_host::implement_storage!(Denied);

fn code(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|error| panic!("{source}: {error}"))
}

fn eval(realm: &Realm<'_, Local>, source: &str) -> Value {
    let code = code(source);
    run(std::pin::pin!(realm.execute(&code))).unwrap_or_else(|error| panic!("{source}: {error}"))
}

/// Legacy access is invocation-local. Eval frames do not become callers,
/// and borrowing a getter cannot expose a strict function's activation.
#[test]
fn legacy_function_access() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = include_str!("cases/legacy_function_access.js");
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// Direct eval requires both an identifier reference and intrinsic identity.
/// Parentheses and escapes preserve it. Optional calls and aliases do not.
#[test]
fn eval_identity() {
    for (expression, expected) in [
        (include_str!("cases/eval_identity.js"), 7.0),
        (include_str!("cases/eval_identity_2.raw.js"), 7.0),
        (include_str!("cases/eval_identity_3.raw.js"), 7.0),
        (include_str!("cases/eval_identity_4.raw.js"), 3.0),
        (include_str!("cases/eval_identity_5.raw.js"), 3.0),
        (include_str!("cases/eval_identity_6.js"), 3.0),
        (include_str!("cases/eval_identity_7.js"), 3.0),
    ] {
        let realm = Realm::new(&Local, &Policy::default());
        let source = format!(
            include_str!("cases/eval_identity.js.in"),
            expression = expression
        );
        assert_eq!(
            eval(&realm, &source),
            Value::Number(expected),
            "{expression}"
        );
    }
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(&realm, include_str!("cases/eval_identity_8.js")),
        Value::Number(6.0)
    );
}

/// Spread evaluates the complete argument list before reading the source.
/// Intrinsic identity and lexical strictness are shared with ordinary calls.
#[test]
fn eval_spread() {
    for source in [
        include_str!("cases/eval_spread.js"),
        include_str!("cases/eval_spread_2.js"),
        include_str!("cases/eval_spread_3.raw.js"),
        include_str!("cases/eval_spread_4.js"),
        include_str!("cases/eval_spread_5.js"),
        include_str!("cases/eval_spread_6.js"),
        include_str!("cases/eval_spread_7.js"),
        include_str!("cases/eval_spread_8.js"),
        include_str!("cases/eval_spread_9.js"),
    ] {
        let realm = Realm::new(&Local, &Policy::default());
        assert_eq!(eval(&realm, source), Value::Boolean(true), "{source}");
    }
    let realm = Realm::new(&Denied, &Policy::permissive());
    let source = include_str!("cases/eval_spread_10.js");
    assert_eq!(
        run(realm.execute(&code(source))).unwrap(),
        Value::Boolean(true)
    );
}

/// A paused call retains its eval identity, arguments and lexical strictness.
/// Restoring those operands cannot grant compilation or replenish parse work.
#[test]
fn parked_eval_arguments() {
    let resume = code(include_str!("cases/parked_eval_arguments.js"));
    for (directive, callee, expected) in [
        ("", "eval", 42.0),
        ("'use strict';", "(eval)", 142.0),
        ("", "(0, eval)", 7.0),
    ] {
        let setup = code(&format!(
            include_str!("cases/parked_eval_arguments.js.in"),
            directive = directive,
            callee = callee
        ));
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            for mut policy in [Policy::default(), Policy::permissive()] {
                let live = Realm::new(&Local, &policy);
                assert_eq!(run(live.execute(&setup)).unwrap(), Value::Boolean(true));
                let mut out = Output::new(encoding);
                let checkpoint = live.snapshot(&mut out).unwrap();
                let restored = run(Realm::restore(
                    &Local,
                    &policy,
                    &checkpoint,
                    &mut out.input(),
                ))
                .unwrap();
                for realm in [&live, &restored] {
                    assert_eq!(
                        run(realm.execute(&resume)).unwrap(),
                        Value::Number(expected)
                    );
                }
                let denied = run(Realm::restore(
                    &Denied,
                    &policy,
                    &checkpoint,
                    &mut out.input(),
                ))
                .unwrap();
                assert!(matches!(
                    run(denied.execute(&resume)),
                    Err(ExecutionError::Fault(Fault::MissingCapability(
                        Capability::StringCompilation
                    )))
                ));
                let used = checkpoint.budget().used(Resource::ParseWork);
                policy.set(Resource::ParseWork, Limit::Finite(used));
                let restricted = run(Realm::restore(
                    &Local,
                    &policy,
                    &checkpoint,
                    &mut out.input(),
                ))
                .unwrap();
                assert!(matches!(
                    run(restricted.execute(&resume)),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::ParseWork)))
                ));
            }
        }
    }
}

/// Sloppy eval may create deletable caller variables. Strict eval and all
/// lexical declarations stay local. A closure can retain the resulting scope.
#[test]
fn eval_bindings() {
    for source in [
        include_str!("cases/eval_bindings.js"),
        include_str!("cases/eval_bindings_2.js"),
        include_str!("cases/eval_bindings_3.js"),
        include_str!("cases/eval_bindings_4.js"),
        include_str!("cases/eval_bindings_5.js"),
        include_str!("cases/eval_bindings_6.js"),
        include_str!("cases/eval_bindings_7.js"),
    ] {
        let realm = Realm::new(&Local, &Policy::default());
        assert_eq!(eval(&realm, source), Value::Boolean(true), "{source}");
    }
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(&realm, include_str!("cases/eval_bindings_8.js")),
        Value::Number(4.0)
    );
    assert_eq!(
        eval(&realm, include_str!("cases/eval_bindings_9.js")),
        Value::Number(5.0)
    );
}

/// Sloppy eval creates variables in the active variable environment.
/// Default parameter captures survive same-named body declarations.
#[test]
fn eval_parameter_environments() {
    for source in [
        include_str!("cases/eval_parameter_environments.js"),
        include_str!("cases/eval_parameter_environments_2.js"),
        include_str!("cases/eval_parameter_environments_3.js"),
        include_str!("cases/eval_parameter_environments_4.js"),
        include_str!("cases/eval_parameter_environments_5.js"),
    ] {
        let realm = Realm::new(&Local, &Policy::default());
        assert_eq!(eval(&realm, source), Value::Boolean(true), "{source}");
    }
}

/// Lexical conflicts take precedence over prohibited global functions. Neither
/// rejection may install a var or replace an accessor from the same eval.
#[test]
fn eval_global_declarations_commit_together() {
    let source = include_str!("cases/eval_global_declarations_commit_together.js");
    for policy in [Policy::default, Policy::permissive] {
        let realm = Realm::new(&Local, &policy());
        assert_eq!(eval(&realm, source), Value::Boolean(true));
    }
}

/// Guest syntax errors and throws reach the caller's handler. A declaration
/// conflict leaves earlier names in the same eval prologue unpublished.
#[test]
fn eval_errors() {
    for source in [
        include_str!("cases/eval_errors.js"),
        include_str!("cases/eval_errors_2.js"),
        include_str!("cases/eval_errors_3.raw.js"),
        include_str!("cases/eval_errors_4.js"),
        include_str!("cases/eval_errors_5.js"),
        include_str!("cases/eval_errors_6.js"),
        include_str!("cases/eval_errors_7.js"),
        include_str!("cases/eval_errors_8.js"),
        include_str!("cases/eval_errors_9.js"),
        include_str!("cases/eval_errors_10.js"),
    ] {
        let realm = Realm::new(&Local, &Policy::default());
        let result = run(realm.execute(&code(source)));
        let Err(ExecutionError::Exception(error)) = result else {
            panic!("{source}: {result:?}")
        };
        assert_eq!(
            realm.error_kind(error).unwrap(),
            Some(ErrorKind::Syntax),
            "{source}"
        );
        assert_eq!(
            eval(&realm, include_str!("cases/eval_errors_11.js")),
            Value::Boolean(false),
            "{source}"
        );
    }
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(&realm, include_str!("cases/eval_errors_12.js")),
        Value::Number(42.0)
    );
}

/// Eval declarations pass through catch parameters. Initializers assign
/// through the catch, but hoisted functions replace the outer variable.
#[test]
fn eval_catch_bindings() {
    for source in [
        include_str!("cases/eval_catch_bindings.js"),
        include_str!("cases/eval_catch_bindings_2.js"),
        include_str!("cases/eval_catch_bindings_3.js"),
        include_str!("cases/eval_catch_bindings_4.js"),
        include_str!("cases/eval_catch_bindings_5.js"),
        include_str!("cases/eval_catch_bindings_6.js"),
        include_str!("cases/eval_catch_bindings_7.js"),
    ] {
        let program = code(source);
        for policy in [Policy::default(), Policy::permissive()] {
            let realm = Realm::new(&Local, &policy);
            assert_eq!(
                run(realm.execute(&program)).unwrap(),
                Value::Boolean(true),
                "{source}"
            );
        }
    }
}

/// A catch parameter cannot hide a lexical conflict. Strict eval keeps
/// its own variable scope even when the catch parameter has the same name.
#[test]
fn eval_catch_conflicts() {
    for source in [
        include_str!("cases/eval_catch_conflicts.js"),
        include_str!("cases/eval_catch_conflicts_2.js"),
        include_str!("cases/eval_catch_conflicts_3.js"),
    ] {
        let realm = Realm::new(&Local, &Policy::default());
        assert_eq!(eval(&realm, source), Value::Boolean(true), "{source}");
    }
}

/// Dynamic functions capture only the global environment. They retain their
/// specified source spelling without creating a binding named anonymous.
#[test]
fn function_constructor() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = include_str!("cases/function_constructor.js");
    assert_eq!(eval(&realm, source), Value::Number(12.0));
    for source in [
        include_str!("cases/function_constructor_2.js"),
        include_str!("cases/function_constructor_3.js"),
        include_str!("cases/function_constructor_4.js"),
        include_str!("cases/function_constructor_5.js"),
        include_str!("cases/function_constructor_6.js"),
        include_str!("cases/function_constructor_7.js"),
        include_str!("cases/function_constructor_8.js"),
        include_str!("cases/function_constructor_9.js"),
        include_str!("cases/function_constructor_10.js"),
    ] {
        assert_eq!(eval(&realm, source), Value::Boolean(true), "{source}");
    }
}

/// Conversion observes the string hint and reads the body only after
/// every parameter has completed. A nested constructor shares the stack.
#[test]
fn ordered_constructor_conversions() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = include_str!("cases/ordered_constructor_conversions.js");
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// An abrupt or unstringifiable argument stops later effects, even on
/// hosts that deny compilation. No code has been compiled at that point.
#[test]
fn constructor_conversion_failures() {
    let source = include_str!("cases/constructor_conversion_failures.js");
    let realm = Realm::new(&Denied, &Policy::default());
    assert_eq!(
        run(realm.execute(&code(source))).unwrap(),
        Value::Boolean(true)
    );
}

/// `BigInt` primitives use the original decimal formatter even after guest
/// mutation of the public method, including when produced by a callback.
#[test]
fn constructor_integer_spelling() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = include_str!("cases/constructor_integer_spelling.js");
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// A dynamic generator uses its own intrinsic and can suspend and
/// resume across top-level evaluations without recompiling its body.
#[test]
fn generator_constructor() {
    let realm = Realm::new(&Local, &Policy::default());
    let source = include_str!("cases/generator_constructor.js");
    assert_eq!(eval(&realm, source), Value::Boolean(true));
    assert_eq!(
        eval(&realm, include_str!("cases/generator_constructor_2.js")),
        Value::Number(22.0)
    );
}

/// The async constructors parse their respective grammars, preserve the
/// generated source and produce non-constructible function objects.
#[test]
fn async_constructors() {
    let source = include_str!("cases/async_constructors.js");
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(eval(&realm, source), Value::Boolean(true));
    }
}

/// A primitive from a newTarget getter selects the corresponding hidden
/// intrinsic after syntax checking, even across a nested constructor call.
#[test]
fn async_constructor_prototypes() {
    let source = include_str!("cases/async_constructor_prototypes.js");
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// The target's getter runs after conversion and syntax checking. A
/// thrown value aborts creation and a primitive selects the intrinsic.
#[test]
fn dynamic_target_prototype() {
    let source = include_str!("cases/dynamic_target_prototype.js");
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(eval(&realm, source), Value::Boolean(true));
    }
}

/// Revocation blocks a fallback to the new target's realm. An explicit
/// prototype needs no realm lookup, even if its getter revokes the proxy.
#[test]
fn revoked_dynamic_target() {
    let source = include_str!("cases/revoked_dynamic_target.js");
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// Recursive prototype getters can construct and run more functions.
/// Each caller receives its own verified image and original source.
#[test]
fn nested_dynamic_prototypes() {
    let source = include_str!("cases/nested_dynamic_prototypes.js");
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(eval(&realm, source), Value::Boolean(true));
}

/// Only an executing host can grant string compilation. Non-string eval
/// arguments are returned unchanged even with the capability disabled.
#[test]
fn isolated_capabilities() {
    for policy in [Policy::default(), Policy::permissive()] {
        for source in [
            include_str!("cases/isolated_capabilities.js"),
            include_str!("cases/isolated_capabilities_2.js"),
            include_str!("cases/isolated_capabilities_3.raw.js"),
            include_str!("cases/isolated_capabilities_4.raw.js"),
            include_str!("cases/isolated_capabilities_5.js"),
            include_str!("cases/isolated_capabilities_6.js"),
            include_str!("cases/isolated_capabilities_7.js"),
            include_str!("cases/isolated_capabilities_8.js"),
        ] {
            let compiled = code(source);
            let denied = Realm::new(&Denied, &policy);
            let enabled = Realm::new(&Local, &policy);
            assert!(
                matches!(
                    run(denied.execute(&compiled)),
                    Err(ExecutionError::Fault(Fault::MissingCapability(
                        Capability::StringCompilation
                    )))
                ),
                "{source}"
            );
            assert_eq!(
                run(enabled.execute(&compiled)).unwrap(),
                Value::Number(42.0),
                "{source}"
            );
        }
        let realm = Realm::new(&Denied, &policy);
        assert_eq!(
            run(realm.execute(&code(include_str!("cases/isolated_capabilities_9.js")))).unwrap(),
            Value::Number(73.0)
        );
        assert_eq!(
            run(realm.execute(&code(include_str!("cases/isolated_capabilities_10.raw.js"))))
                .unwrap(),
            Value::Undefined
        );
    }
}

/// Evaluation cannot catch a depleted compilation allowance or replenish
/// the depth limit by starting a nested script.
#[test]
fn uncatchable_eval_quotas() {
    let program = code(include_str!("cases/uncatchable_eval_quotas.js"));
    for (resource, limit) in [
        (Resource::ParseWork, 0),
        (Resource::CompileWork, 0),
        (Resource::Frames, 1),
    ] {
        let mut policy = Policy::permissive();
        policy.set(resource, Limit::Finite(limit));
        let realm = Realm::new(&Local, &policy);
        assert!(
            matches!(run(realm.execute(&program)),Err(ExecutionError::Fault(Fault::Exhausted(r))) if r==resource)
        );
    }
}

/// Parsing numeric literals during eval and Function creation must leave
/// room for callers and preserve rounding and short-circuit evaluation.
#[test]
fn dynamic_literals_on_small_stack() {
    const CASES: &[(&str, f64)] = &[
        // Match after input conversion and exec lookup on the same small stack.
        (include_str!("cases/regexp_numeric_input.js"), 42.0),
        (
            include_str!("cases/dynamic_literals_on_small_stack.js"),
            42.0,
        ),
        (
            include_str!("cases/dynamic_function_literal.js"),
            1.0_f64.next_up(),
        ),
        (
            include_str!("cases/dynamic_literals_on_small_stack_2.js"),
            1.0_f64.next_up(),
        ),
        (
            include_str!("cases/dynamic_function_sum.js"),
            1.0_f64.next_up(),
        ),
        // Buffer allocation runs inside a pending built-in step.
        (include_str!("cases/dynamic_buffer.js"), 42.0),
        // Installing the first index and growing length also fits.
        (
            include_str!("cases/dynamic_array_index.js"),
            1.0_f64.next_up(),
        ),
    ];
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            for policy in &[Policy::default(), Policy::permissive()] {
                for &(source, expected) in CASES {
                    let realm = Realm::new(&Local, policy);
                    let program = code(source);
                    let result = run(std::pin::pin!(realm.execute(&program))).unwrap();
                    assert_eq!(result, Value::Number(expected));
                }
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Nested eval and guest calls share a bounded native stack regardless
/// of guest depth, including when voluntary quotas are disabled.
#[test]
fn nested_evaluation() {
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            let realm = Realm::new(&Local, &Policy::permissive());
            let source = include_str!("cases/nested_evaluation.js");
            assert_eq!(eval(&realm, source), Value::Number(600.0));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A dynamic async function captures the global environment. Await resumes
/// with its own arguments and direct eval before the caller's reaction job.
#[test]
fn dynamic_async_jobs() {
    let source = include_str!("cases/dynamic_async_jobs.js");
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(eval(&realm, source), Value::Number(0.0));
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(
            eval(&realm, include_str!("cases/read_result.js")),
            Value::Number(0.0)
        );
        assert!(run(realm.run_next_job()).unwrap());
        assert_eq!(
            eval(&realm, include_str!("cases/read_result.js")),
            Value::Number(42.0)
        );
        assert!(!run(realm.run_next_job()).unwrap());
    }
}

/// Reusing compiled code cannot transfer an eval grant between realms.
/// Denial in a continuation escapes guest catch and rejection handlers.
#[test]
fn job_uses_current_eval_grant() {
    let program = code(include_str!("cases/job_uses_current_eval_grant.js"));
    let policy = Policy::permissive();
    let allowed = Realm::new(&Local, &policy);
    assert_eq!(run(allowed.execute(&program)).unwrap(), Value::Number(0.0));
    while run(allowed.run_next_job()).unwrap() {}
    assert_eq!(
        eval(&allowed, include_str!("cases/read_answer.js")),
        Value::Number(42.0)
    );

    let denied = Realm::new(&Denied, &policy);
    assert_eq!(run(denied.execute(&program)).unwrap(), Value::Number(0.0));
    assert!(matches!(
        run(denied.run_next_job()),
        Err(ExecutionError::Fault(Fault::MissingCapability(
            Capability::StringCompilation
        )))
    ));
}

/// An eval-created closure keeps its private brand across restore. New
/// eval calls must obey the receiving host's capability and remaining budget.
#[test]
fn restored_eval_closure() {
    let setup = code(include_str!("cases/restored_eval_closure.js"));
    let invoke = code(include_str!("cases/restored_eval_closure_2.js"));
    let fresh = code(include_str!("cases/restored_eval_closure_3.js"));
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        for mut policy in [Policy::default(), Policy::permissive()] {
            let original = Realm::new(&Local, &policy);
            run(original.execute(&setup)).unwrap();
            let mut out = Output::new(encoding);
            let checkpoint = original.snapshot(&mut out).unwrap();
            let denied = run(Realm::restore(
                &Denied,
                &policy,
                &checkpoint,
                &mut out.input(),
            ))
            .unwrap();
            let work = checkpoint.budget().used(Resource::ParseWork);
            policy.set(Resource::ParseWork, Limit::Finite(work));
            let restricted = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut out.input(),
            ))
            .unwrap();
            for realm in [&original, &restricted] {
                assert_eq!(run(realm.execute(&invoke)).unwrap(), Value::Boolean(true));
            }
            assert_eq!(run(denied.execute(&invoke)).unwrap(), Value::Boolean(true));
            assert_eq!(run(original.execute(&fresh)).unwrap(), Value::Number(3.0));
            assert!(matches!(
                run(denied.execute(&fresh)),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::StringCompilation
                )))
            ));
            assert!(matches!(
                run(restricted.execute(&fresh)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::ParseWork)))
            ));
        }
    }
}

/// Only direct eval inherits the enclosing constructor and private names.
/// Unknown private names must fail before any evaluation side effects.
#[test]
fn eval_inherits_derived_constructor_through_arrow() {
    let program = code(include_str!(
        "cases/eval_inherits_derived_constructor_through_arrow.js"
    ));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// A rejected eval or constructor cannot publish declarations or execute
/// its body. Fresh `SyntaxError` objects and their aliases survive restore.
#[test]
fn guest_grammar_errors() {
    let setup = code(include_str!("cases/guest_grammar_errors.js"));
    let check = code(include_str!("cases/guest_grammar_errors_2.js"));
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        for policy in [Policy::default(), Policy::permissive()] {
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&setup)).unwrap(), Value::Boolean(true));
            let mut out = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut out).unwrap();
            let restored = run(Realm::restore(
                &Denied,
                &policy,
                &checkpoint,
                &mut out.input(),
            ))
            .unwrap();
            assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
            assert_eq!(run(restored.execute(&check)).unwrap(), Value::Boolean(true));
            assert!(matches!(
                run(restored.execute(&code(include_str!("cases/guest_grammar_errors_3.js")))),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::StringCompilation
                )))
            ));
        }
    }
}

/// A shorthand in a pattern initializes its binding. Parentheses, escapes
/// and a property named async prevent the bare loop-head restriction.
#[test]
fn contextual_loop_heads() {
    let program = code(include_str!("cases/contextual_loop_heads.js"));
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Exhaustion during a rejected eval or its diagnostic is uncatchable.
/// Exactly the fuel the unrestricted evaluation spent suffices on replay.
#[test]
fn grammar_failure_cost() {
    let program = code(include_str!("cases/grammar_failure_cost.js"));
    for mut policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
        let saved = realm.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
        let cost = saved.budget().used(Resource::Fuel);
        for limit in [0, cost - 1, cost] {
            policy.set(Resource::Fuel, Limit::Finite(limit));
            let realm = Realm::new(&Local, &policy);
            let task = realm.execute(&program);
            if limit == cost {
                assert_eq!(run(task).unwrap(), Value::Boolean(true));
            } else {
                assert!(jillclimb_host::poll(task).is_pending());
            }
        }
    }
}

/// Escaped keyword diagnostics translate UTF-8 parser positions into
/// guest UTF-16 offsets and retain only the offending token.
#[test]
fn escaped_keyword_location() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(
        eval(
            &realm,
            include_str!("cases/escaped_keyword_location.raw.js")
        ),
        Value::Boolean(true)
    );
}

/// Eval and the Function constructor keep the scanner and pattern reasons,
/// but neither the guest source nor a guest-supplied error constructor.
#[test]
fn literal_diagnostics() {
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(
        eval(&realm, include_str!("cases/literal_diagnostics.js")),
        Value::Boolean(true)
    );
}
