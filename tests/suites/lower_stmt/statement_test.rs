#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::bytecode::{Instruction, Target};
use jillclimb::{CompileOptions, Limit, Policy, Realm, Resource, Value, compile};
use jillclimb_host::{Local, run};

fn check(cases: &[(&str, Value)]) {
    let policy = Policy::default();
    for &(source, expected) in cases {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy))
            .unwrap_or_else(|error| panic!("{source}: {error}"));
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            run(realm.execute(&program)).unwrap_or_else(|error| panic!("{source}: {error}")),
            expected,
            "{source}"
        );
    }
}

/// Empty statements, blocks and labels inherit a prior completion.
/// If and iteration statements start with undefined even if no branch runs.
#[test]
fn statement_values() {
    check(&[
        (
            include_str!("statement_cases/statement_values.js"),
            Value::Number(7.0),
        ),
        (
            include_str!("statement_cases/statement_values_2.js"),
            Value::Undefined,
        ),
        (
            include_str!("statement_cases/statement_values_3.js"),
            Value::Undefined,
        ),
        (
            include_str!("statement_cases/statement_values_4.raw.js"),
            Value::Number(1.0),
        ),
        (
            include_str!("statement_cases/statement_values_5.raw.js"),
            Value::Undefined,
        ),
        (
            include_str!("statement_cases/statement_values_6.js"),
            Value::Undefined,
        ),
        (
            include_str!("statement_cases/statement_values_7.raw.js"),
            Value::Number(3.0),
        ),
        (
            include_str!("statement_cases/statement_values_8.js"),
            Value::Undefined,
        ),
        (
            include_str!("statement_cases/statement_values_9.js"),
            Value::Number(2.0),
        ),
        (
            include_str!("statement_cases/statement_values_10.js"),
            Value::Undefined,
        ),
        (
            include_str!("statement_cases/statement_values_11.js"),
            Value::Number(2.0),
        ),
        (
            include_str!("statement_cases/statement_values_12.js"),
            Value::Undefined,
        ),
        (
            include_str!("statement_cases/statement_values_13.js"),
            Value::Number(1.0),
        ),
        (
            include_str!("statement_cases/statement_values_14.js"),
            Value::Undefined,
        ),
        (
            include_str!("statement_cases/statement_values_15.js"),
            Value::Number(2.0),
        ),
    ]);
}

/// Classic for resources stay live across local continues and dispose
/// in reverse order on any exit, including a failed initializer or update.
#[test]
fn classic_loop_resources() {
    check(&[
        (
            include_str!("statement_cases/classic_loop_resources.js"),
            Value::Undefined,
        ),
        (
            include_str!("statement_cases/classic_loop_resources_2.js"),
            Value::Number(7.0),
        ),
        (
            include_str!("statement_cases/classic_loop_resources_3.js"),
            Value::Number(3321.0),
        ),
        (
            include_str!("statement_cases/classic_loop_resources_4.js"),
            Value::Number(1.0),
        ),
        (
            include_str!("statement_cases/classic_loop_resources_5.js"),
            Value::Number(2.0),
        ),
        (
            include_str!("statement_cases/classic_loop_resources_6.js"),
            Value::Number(1.0),
        ),
    ]);
}

/// Every adjacent label names the same loop, including across a nested
/// switch or inner iteration. Escaped labels compare by decoded spelling.
#[test]
fn labeled_iteration() {
    check(&[
        (
            include_str!("statement_cases/labeled_iteration.raw.js"),
            Value::Number(2.0),
        ),
        (
            include_str!("statement_cases/labeled_iteration_2.js"),
            Value::Number(3.0),
        ),
        (
            include_str!("statement_cases/labeled_iteration_3.js"),
            Value::Number(3.0),
        ),
        (
            include_str!("statement_cases/labeled_iteration_4.js"),
            Value::Number(4.0),
        ),
        (
            include_str!("statement_cases/labeled_iteration_5.js"),
            Value::Undefined,
        ),
        (
            include_str!("statement_cases/labeled_iteration_6.js"),
            Value::Undefined,
        ),
    ]);
}

/// Switch uses strict equality. The default in any position is selected only
/// on total miss, and selecting a body preserves subsequent fallthrough.
#[test]
fn switch_dispatch() {
    check(&[
        (
            include_str!("statement_cases/switch_dispatch.js"),
            Value::Number(3.0),
        ),
        (
            include_str!("statement_cases/switch_dispatch_2.js"),
            Value::Number(4.0),
        ),
        (
            include_str!("statement_cases/switch_dispatch_3.js"),
            Value::Number(2.0),
        ),
        (
            include_str!("statement_cases/switch_dispatch_4.js"),
            Value::Number(7.0),
        ),
        (
            include_str!("statement_cases/switch_dispatch_5.js"),
            Value::Number(2.0),
        ),
        (
            include_str!("statement_cases/switch_dispatch_6.js"),
            Value::Number(4.0),
        ),
        (
            include_str!("statement_cases/switch_dispatch_7.js"),
            Value::Undefined,
        ),
        (
            include_str!("statement_cases/switch_dispatch_8.js"),
            Value::Undefined,
        ),
        (
            include_str!("statement_cases/switch_dispatch_9.raw.js"),
            Value::Number(3.0),
        ),
    ]);
}

/// An empty loop still spends fuel. Exhausting it terminates the realm's
/// execution and reuse of the same program cannot replenish it.
#[test]
fn empty_loop_spends_fuel() {
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(128));
    for source in [
        include_str!("statement_cases/empty_loop_spends_fuel.js"),
        include_str!("statement_cases/empty_loop_spends_fuel_2.js"),
        include_str!("statement_cases/empty_loop_spends_fuel_3.js"),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let realm = Realm::new(&Local, &policy);
        for _ in 0..2 {
            assert!(jillclimb_host::poll(realm.execute(&program)).is_pending());
        }
    }
}

/// The discriminant is evaluated before the switch's lexical scope exists.
/// Case tests see every case's bindings, and do not run during fallthrough.
#[test]
fn switch_scope_and_effects() {
    check(&[
        (
            include_str!("statement_cases/switch_scope_and_effects.js"),
            Value::Number(2.0),
        ),
        (
            include_str!("statement_cases/switch_scope_and_effects_2.js"),
            Value::Number(3.0),
        ),
        (
            include_str!("statement_cases/switch_scope_and_effects_3.js"),
            Value::Number(23.0),
        ),
    ]);
}

/// A continue through nested lexical loops unwinds the inner scopes
/// before updating the outer counter. Finally runs for each kind of exit.
#[test]
fn loop_scopes() {
    check(&[
        (
            include_str!("statement_cases/loop_scopes.js"),
            Value::Number(4.0),
        ),
        (
            include_str!("statement_cases/loop_scopes_2.js"),
            Value::Number(13.0),
        ),
        (
            include_str!("statement_cases/loop_scopes_3.js"),
            Value::Number(5.0),
        ),
        (
            include_str!("statement_cases/loop_scopes_4.js"),
            Value::Number(7.0),
        ),
    ]);
}

/// For-let captures the initializer separately. The body mutates the
/// current iteration's binding before it is cloned for the update.
#[test]
fn captured_loop_cells() {
    check(&[
        (
            include_str!("statement_cases/captured_loop_cells.js"),
            Value::Number(200.0),
        ),
        (
            include_str!("statement_cases/captured_loop_cells_2.js"),
            Value::Number(1.0),
        ),
    ]);
}

/// An outside callback can mutate an outer binding but cannot capture a
/// private loop binding. Break and continue preserve the original scope.
#[test]
fn private_iteration_bindings() {
    let source = include_str!("statement_cases/private_iteration_bindings.js");
    for policy in [Policy::default(), Policy::permissive()] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        for pc in 0..program.layout().instructions {
            assert_ne!(
                program.instruction(Target(pc)).unwrap(),
                Instruction::CloneScope
            );
        }
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            run(realm.execute(&program)).unwrap(),
            Value::Number(20820.0)
        );
    }
}

/// Direct eval, escaped identifiers and class-field initializers retain
/// the loop environment even when the source contains no explicit function.
#[test]
fn implicit_iteration_captures() {
    for body in [
        include_str!("statement_cases/implicit_iteration_captures.raw.js"),
        include_str!("statement_cases/implicit_iteration_captures_2.raw.js"),
    ] {
        let read = if body.starts_with("class") {
            include_str!("statement_cases/implicit_iteration_captures_3.raw.js")
        } else {
            include_str!("statement_cases/implicit_iteration_captures_4.raw.js")
        };
        let source = format!(
            include_str!("statement_cases/implicit_iteration_captures.js.in"),
            body = body,
            read = read
        );
        check(&[(&source, Value::Number(34.0))]);
    }
}
