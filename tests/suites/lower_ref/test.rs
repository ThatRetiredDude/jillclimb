//! Reference evaluation and writes through public compilation and execution.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::bytecode::{Instruction, Target, UnaryOp};
use jillclimb::{CompileError, CompileOptions, Goal, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

fn check(source: &str, expected: f64) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy))
        .unwrap_or_else(|error| panic!("failed to compile {source:?} with {error}"));
    for policy in [policy, Policy::permissive()] {
        let value = run(Realm::new(&Local, &policy).execute(&program))
            .unwrap_or_else(|error| panic!("failed to execute {source:?} with {error}"));
        assert_eq!(value, Value::Number(expected), "{source}");
    }
}

/// Nested assignments retain the original base and computed key even
/// when the right-hand side replaces both bindings.
#[test]
fn member_capture() {
    check(include_str!("cases/member_capture.js"), 75.0);
    check(include_str!("cases/member_capture_2.js"), 11_842.0);
}

/// A null base fails when the reference is read or written. A simple
/// assignment evaluates its right-hand side before that failure.
#[test]
fn null_reference() {
    for (op, expected) in [("=", 111.0), ("+=", 101.0), ("??=", 101.0)] {
        check(
            &format!(include_str!("cases/null_reference.js.in"), op = op),
            expected,
        );
    }
}

/// Short-circuited assignments perform no write, even for an immutable
/// target. The selected branch returns the right-hand side's value.
#[test]
fn logical_writes() {
    check(include_str!("cases/logical_writes.js"), 0.0);
    check(include_str!("cases/logical_writes_2.js"), 6.0);
    check(include_str!("cases/logical_writes_3.js"), 333.0);
}

/// Grouping preserves an unresolved reference for typeof. A comma
/// expression retrieves the value, and a lexical TDZ remains observable.
#[test]
fn typeof_reference() {
    check(include_str!("cases/typeof_reference.raw.js"), 1.0);
    check(include_str!("cases/typeof_reference_2.js"), 2.0);
    check(include_str!("cases/typeof_reference_3.raw.js"), 3.0);
}

/// Private writes retain the original receiver when the RHS or a
/// destructuring getter changes the binding that supplied it.
#[test]
fn private_target_capture() {
    check(include_str!("cases/private_target_capture.js"), 9747.0);
}

/// Calls through a private field preserve this, including optional
/// chains. Nullish receivers and absent functions skip argument effects.
#[test]
fn private_optional_call() {
    check(include_str!("cases/private_optional_call.raw.js"), 8.0);
}

/// Grouping an optional private member preserves its receiver. A comma
/// extracts the value, and a call outside the chain evaluates its arguments.
#[test]
fn grouped_private_call() {
    check(include_str!("cases/grouped_private_call.raw.js"), 3.0);
}

/// Distinct evaluations of the same class have distinct brands. A
/// failing compound read precedes RHS effects, while a plain store follows.
#[test]
fn private_brand_order() {
    check(include_str!("cases/private_brand_order.js"), 7.0);
}

/// Annex B call targets perform their own effects before `ReferenceError`.
/// The RHS and numeric conversion never run, even for compound updates.
#[test]
fn call_assignment() {
    for expression in [
        include_str!("cases/call_assignment.raw.js"),
        include_str!("cases/call_assignment_2.raw.js"),
        include_str!("cases/call_assignment_3.raw.js"),
        include_str!("cases/call_assignment_4.raw.js"),
        include_str!("cases/call_assignment_5.raw.js"),
        include_str!("cases/call_assignment_6.raw.js"),
        include_str!("cases/call_assignment_7.raw.js"),
    ] {
        check(
            &format!(
                include_str!("cases/call_assignment.js.in"),
                expression = expression
            ),
            4.0,
        );
    }
    check(include_str!("cases/call_assignment_8.raw.js"), 17.0);
    check(include_str!("cases/call_assignment_9.raw.js"), 5.0);
}

/// Only sloppy ordinary calls are allowed at direct update, assignment,
/// and loop targets. Strictness propagates into nested functions.
#[test]
fn forbidden_call_targets() {
    let policy = Policy::permissive();
    let options = CompileOptions::default();
    for source in [
        include_str!("cases/forbidden_call_targets.raw.js"),
        include_str!("cases/forbidden_call_targets_2.raw.js"),
        include_str!("cases/forbidden_call_targets_3.raw.js"),
        include_str!("cases/forbidden_call_targets_4.raw.js"),
        include_str!("cases/forbidden_call_targets_5.raw.js"),
        include_str!("cases/forbidden_call_targets_6.raw.js"),
        include_str!("cases/forbidden_call_targets_7.raw.js"),
        include_str!("cases/forbidden_call_targets_8.raw.js"),
        include_str!("cases/forbidden_call_targets_9.raw.js"),
        include_str!("cases/forbidden_call_targets_10.raw.js"),
        include_str!("cases/forbidden_call_targets_11.raw.js"),
        include_str!("cases/forbidden_call_targets_12.raw.js"),
        include_str!("cases/forbidden_call_targets_13.raw.js"),
        include_str!("cases/forbidden_call_targets_14.raw.js"),
        include_str!("cases/forbidden_call_targets_15.raw.js"),
        include_str!("cases/forbidden_call_targets_16.raw.js"),
    ] {
        assert!(
            matches!(
                run(compile(&Local, source, options, &policy)),
                Err(CompileError::Syntax { .. })
            ),
            "{source}"
        );
    }
    for options in [
        CompileOptions {
            strict: true,
            ..options
        },
        CompileOptions {
            goal: Goal::Module,
            ..options
        },
    ] {
        assert!(matches!(
            run(compile(
                &Local,
                include_str!("cases/forbidden_call_targets_17.raw.js"),
                options,
                &policy
            )),
            Err(CompileError::Syntax { .. })
        ));
    }
}

/// Discarding an update still reads, coerces and writes exactly once. The
/// postfix result in an initializer must retain the old, numeric value.
#[test]
fn used_and_discarded_updates() {
    let source = include_str!("cases/used_and_discarded_updates.raw.js");
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let mut old_value = 0;
    for pc in 0..program.layout().instructions {
        if let Instruction::Unary {
            op: UnaryOp::ToNumeric,
            ..
        } = program.instruction(Target(pc)).unwrap()
        {
            old_value += 1;
        }
    }
    assert_eq!(old_value, 1);
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(5.0));
}

/// Script and eval completions, concise returns and thrown values remain
/// observable even when a function discards statement completions.
#[test]
fn required_completion_values() {
    check(include_str!("cases/required_completion_values.raw.js"), 5.0);
    check(include_str!("cases/required_completion_values_2.js"), 14.0);
    check(include_str!("cases/required_completion_values_3.js"), 1.0);
    check(include_str!("cases/required_completion_values_4.js"), 17.0);
}

/// A failed conversion skips the setter. A setter's abrupt completion
/// escapes a discarded loop update and still runs the surrounding finalizer.
#[test]
fn discarded_update_can_throw() {
    check(include_str!("cases/discarded_update_can_throw.js"), 18.0);
}
