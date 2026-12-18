//! Generator lifetime and guest resumptions through the public API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, ErrorKind, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value,
    compile,
};
use jillclimb_host::{Local, run};

fn execute(realm: &Realm<'_, Local>, source: &str) -> Value {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    run(realm.execute(&program)).unwrap_or_else(|err| panic!("{source} {err:?}"))
}

fn check(source: &str) {
    assert_eq!(
        execute(&Realm::new(&Local, &Policy::default()), source),
        Value::Boolean(true),
        "{source}"
    );
}

fn check_type_error(realm: &Realm<'_, Local>, source: &str) {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    let err = run(realm.execute(&code)).unwrap_err();
    let ExecutionError::Exception(reason) = err else {
        panic!("{source} {err:?}");
    };
    assert_eq!(realm.error_kind(reason).unwrap(), Some(ErrorKind::Type));
}

/// Starting a generator runs its parameter initializers right away.
/// Each yield preserves the expression around the sent value.
#[test]
fn expression() {
    let source = include_str!("cases/expression.js");
    check(source);
}
/// Function calls, separate scripts and aliases rebind the destination
/// register while retaining the original code and captured environment.
#[test]
fn resume_across_programs() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(
        execute(&realm, include_str!("cases/resume_across_programs.js")),
        Value::Number(10.0)
    );
    assert_eq!(
        execute(&realm, include_str!("cases/resume_across_programs_2.js")),
        Value::Number(10.0)
    );
    assert_eq!(
        execute(&realm, include_str!("cases/resume_across_programs_3.js")),
        Value::Number(42.0)
    );
    assert_eq!(
        execute(&realm, include_str!("cases/resume_across_programs_4.js")),
        Value::Number(14.0)
    );
}

/// If a return parks inside finally, the next request can finish it,
/// replace it, or throw into the surrounding handler at that exact yield.
#[test]
fn interrupt_suspended_return() {
    check(include_str!("cases/interrupt_suspended_return.js"));
}

/// Neither return nor throw into a fresh generator executes its body.
/// Subsequent calls follow the completed-state rules.
#[test]
fn abrupt_start() {
    check(include_str!("cases/abrupt_start.js"));
}

/// An injected throw uses the handler at the yield. A subsequent return
/// preserves its value while a finally block itself suspends.
#[test]
fn catch_and_finally() {
    check(include_str!("cases/catch_and_finally.js"));
}

/// Closing a generator mid-key must leave both the private class scope and
/// the shadowing block. Only the return edge reaches this finally.
#[test]
fn close_in_private_class_key() {
    check(include_str!("cases/close_in_private_class_key.js"));
}

/// Normal, throw and return edges join at the same depth even when a
/// derived class uses separate scopes for its name and private members.
#[test]
fn resume_in_derived_class_key() {
    check(include_str!("cases/resume_in_derived_class_key.js"));
}

/// A guest cannot resume its executing generator or borrow the intrinsic
/// method for a different receiver. Uncaught errors complete the generator.
#[test]
fn invalid_resumptions() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    execute(&realm, include_str!("cases/invalid_resumptions.js"));
    for source in [
        include_str!("cases/invalid_resumptions_2.js"),
        include_str!("cases/invalid_resumptions_3.js"),
        include_str!("cases/invalid_resumptions_4.js"),
        include_str!("cases/invalid_resumptions_5.js"),
    ] {
        check_type_error(&realm, source);
    }
    assert_eq!(
        execute(&realm, include_str!("cases/invalid_resumptions_6.js")),
        Value::Boolean(true)
    );
}

/// All three generator methods validate the brand before execution state.
/// A rejected call leaves the receiver alone and uses the original `TypeError`.
#[test]
fn resumption_diagnostics() {
    let source = include_str!("cases/resumption_diagnostics.js");
    for policy in [Policy::default(), Policy::permissive()] {
        assert_eq!(
            execute(&Realm::new(&Local, &policy), source),
            Value::Boolean(true)
        );
    }
}

/// A generator method preserves its receiver. Custom object prototypes
/// are honored, and primitive prototypes fall back to the intrinsic.
#[test]
fn generator_prototype() {
    check(include_str!("cases/generator_prototype.js"));
}

/// A parked generator still holds one guest frame across evaluations.
#[test]
fn frame_budget_survives_suspension() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Frames, Limit::Finite(2));
        let realm = Realm::new(&Local, &policy);
        execute(
            &realm,
            include_str!("cases/frame_budget_survives_suspension.raw.js"),
        );
        let program = run(compile(
            &Local,
            include_str!("cases/frame_budget_survives_suspension_2.js"),
            CompileOptions::default(),
            &policy,
        ))
        .unwrap();
        assert!(matches!(
            run(realm.execute(&program)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
        ));
    }
}

/// Deep guest activations grow only host-provided windows even when
/// every frame starts and resumes another generator.
#[test]
fn nested_generators_use_no_native_recursion() {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let realm = Realm::new(&Local, &Policy::permissive());
            assert_eq!(
                execute(
                    &realm,
                    include_str!("cases/nested_generators_use_no_native_recursion.js")
                ),
                Value::Number(256.0)
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Normal delegation caches next, supplies one initial undefined argument
/// and exposes the exact yielded result without reading its value.
#[test]
fn delegate_results() {
    check(include_str!("cases/delegate_results.js"));
}

/// A delegated throw can complete the expression normally. A delegated
/// return with done false suspends again and can later take a different path.
#[test]
fn delegate_abrupt() {
    check(include_str!("cases/delegate_abrupt.js"));
}

/// A missing throw first closes the delegate with no arguments. Failures
/// from the delegate's own next call bypass this protocol handler.
#[test]
fn missing_delegate_throw() {
    check(include_str!("cases/missing_delegate_throw.js"));
}

/// Abrupt return from a delegated yield in a nested pattern closes live
/// iterators from the inside out, then runs the surrounding finalizer.
#[test]
fn delegated_pattern_cleanup() {
    check(include_str!("cases/delegated_pattern_cleanup.js"));
}

/// Without a delegated return method the sent value returns unchanged.
/// A missing throw method and non-object steps both produce `TypeError`.
#[test]
fn delegate_protocol_errors() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    execute(&realm, include_str!("cases/delegate_protocol_errors.js"));
    assert_eq!(
        execute(&realm, include_str!("cases/delegate_protocol_errors_2.js")),
        Value::Number(9.0)
    );
    for source in [
        include_str!("cases/delegate_protocol_errors_3.js"),
        include_str!("cases/delegate_protocol_errors_4.js"),
    ] {
        check_type_error(&realm, source);
    }
    assert_eq!(
        execute(&realm, include_str!("cases/delegate_protocol_errors_5.js")),
        Value::Boolean(true)
    );
}

/// Borrowed methods on a dynamically created generator keep distinct
/// return and throw completions across a yield in the same finalizer.
#[test]
fn borrowed_completions() {
    check(include_str!("cases/borrowed_completions.js"));
}
