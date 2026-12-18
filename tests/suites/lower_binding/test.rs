//! Declaration instantiation through the embedding API.

#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, ErrorKind, ExecutionError, Policy, Program, Realm, Value, compile,
};
use jillclimb_bytecode::{Declaration, Instruction, Register, Target};
use jillclimb_host::{Local, run};

fn program(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|error| panic!("compiling {source:?} failed with {error}"))
}

fn instructions(source: &str) -> Vec<Instruction> {
    let program = program(source);
    (0..program.layout().instructions)
        .map(|index| program.instruction(Target(index)).unwrap())
        .collect()
}

/// Every selector can observe all clause functions. Neither the discriminant
/// nor the completion register can double as a closure temporary.
#[test]
fn functions_across_clauses() {
    let code = instructions(include_str!("cases/functions_across_clauses.js"));
    let start = code
        .iter()
        .position(|i| *i == Instruction::EnterScope)
        .unwrap();
    assert!(matches!(
        code[start - 1],
        Instruction::LoadName {
            dst: Register(1),
            ..
        }
    ));
    assert!(matches!(
        code[start + 1..start + 7],
        [
            Instruction::Declare {
                kind: Declaration::Let,
                ..
            },
            Instruction::Declare {
                kind: Declaration::Let,
                ..
            },
            Instruction::Closure {
                dst: Register(2),
                ..
            },
            Instruction::Initialize { .. },
            Instruction::Closure {
                dst: Register(2),
                ..
            },
            Instruction::Initialize { .. },
        ]
    ));
}

/// A repeated block function updates the shared initialized binding.
/// Labels preserve declaration scope and the order of following siblings.
#[test]
fn labelled_and_repeated_functions() {
    let code = instructions(include_str!("cases/labelled_and_repeated_functions.js"));
    assert_eq!(
        code.iter()
            .filter(|i| matches!(i, Instruction::Closure { .. }))
            .count(),
        4
    );
    let start = code
        .iter()
        .position(|i| *i == Instruction::EnterScope)
        .unwrap();
    assert!(matches!(
        code[start + 1..start + 6],
        [
            Instruction::Declare {
                kind: Declaration::Let,
                ..
            },
            Instruction::Closure { .. },
            Instruction::Initialize { .. },
            Instruction::Closure { .. },
            Instruction::StoreName { .. },
        ]
    ));
}

/// An outer lexical binding suppresses projection. Each bare if branch
/// still creates and initializes its own private lexical binding.
#[test]
fn implicit_blocks() {
    let code = instructions(include_str!("cases/implicit_blocks.raw.js"));
    let mut blocks = 0;
    for ops in code.windows(5) {
        if matches!(
            ops,
            [
                Instruction::EnterScope,
                Instruction::Declare {
                    kind: Declaration::Let,
                    ..
                },
                Instruction::Closure { .. },
                Instruction::Initialize { .. },
                Instruction::LeaveScope,
            ]
        ) {
            blocks += 1;
        }
    }
    assert_eq!(blocks, 2);
}

/// The additional variable exists before control reaches a block, but
/// receives its current local value only when the declaration executes.
#[test]
fn legacy_assignment_order() {
    let code = instructions(include_str!("cases/legacy_assignment_order.js"));
    assert!(matches!(
        code[0],
        Instruction::Declare {
            kind: Declaration::LegacyVar,
            ..
        }
    ));
    let copy = code
        .iter()
        .position(|i| matches!(i, Instruction::StoreBlockFunction { .. }))
        .unwrap();
    let Instruction::StoreBlockFunction { name, src } = code[copy] else {
        unreachable!()
    };
    assert_eq!(
        code[copy - 1],
        Instruction::LoadName {
            dst: src,
            name,
            strict: false
        }
    );
    assert_eq!(code[copy + 1], Instruction::LeaveScope);
    assert!(code[..copy].iter().any(|i| matches!(i, Instruction::Branch {target, ..} if usize::try_from(target.0).unwrap() > copy)));
    let code = instructions(include_str!("cases/legacy_assignment_order_2.raw.js"));
    assert!(code.windows(4).any(|ops| matches!(
        ops,
        [
            Instruction::Initialize { .. },
            Instruction::LoadName { .. },
            Instruction::StoreBlockFunction { .. },
            Instruction::LeaveScope
        ]
    )));
}

/// Only an explicit parameter prevents the Annex B store. An implicit
/// arguments binding needs no new hoisted var, even with an escaped name.
#[test]
fn body_projection() {
    for (source, stores, variables) in [
        (include_str!("cases/body_projection.js"), 0, 0),
        (include_str!("cases/body_projection_2.js"), 1, 1),
        (include_str!("cases/body_projection_3.raw.js"), 1, 0),
        (include_str!("cases/body_projection_4.js"), 0, 0),
    ] {
        let code = instructions(source);
        assert_eq!(
            code.iter()
                .filter(|op| matches!(op, Instruction::StoreBlockFunction { .. }))
                .count(),
            stores
        );
        assert_eq!(
            code.iter()
                .filter(|op| matches!(
                    op,
                    Instruction::Declare {
                        kind: Declaration::BodyVarCopy,
                        ..
                    }
                ))
                .count(),
            variables
        );
    }
}

/// A script replaces a configurable global with a nonconfigurable function.
/// Earlier calls in the same script see the last declaration, even under a label.
#[test]
fn global_redefinition() {
    let realm = Realm::new(&Local, &Policy::default());
    let first = program(include_str!("cases/global_redefinition.js"));
    assert_eq!(run(realm.execute(&first)).unwrap(), Value::Number(4.0));
    let second = program(include_str!("cases/global_redefinition_2.js"));
    assert_eq!(run(realm.execute(&second)).unwrap(), Value::Number(3.0));
}

/// Failed global checks leave neither new lexicals nor function properties.
/// An existing lexical conflict takes precedence over a restricted property.
#[test]
fn global_declaration_rollback() {
    let realm = Realm::new(&Local, &Policy::default());
    let forbidden = program(include_str!("cases/global_declaration_rollback.js"));
    let Err(ExecutionError::Exception(error)) = run(realm.execute(&forbidden)) else {
        panic!("expected a restricted property error");
    };
    assert_eq!(realm.error_kind(error).unwrap(), Some(ErrorKind::Type));
    let retry = program(include_str!("cases/global_declaration_rollback_2.js"));
    assert_eq!(run(realm.execute(&retry)).unwrap(), Value::Number(11.0));
    let Err(ExecutionError::Exception(error)) = run(realm.execute(&forbidden)) else {
        panic!("expected a lexical conflict");
    };
    assert_eq!(realm.error_kind(error).unwrap(), Some(ErrorKind::Syntax));
}

fn check(sources: &[&str]) {
    let policy = Policy::default();
    for source in sources {
        let program = program(source);
        let value = run(Realm::new(&Local, &policy).execute(&program))
            .unwrap_or_else(|error| panic!("{source}: {error}"));
        assert_eq!(value, Value::Boolean(true), "{source}");
    }
}

/// Local functions exist at block entry, including selectors and earlier
/// statements. Ineligible declarations leave the outer scope untouched.
#[test]
fn lexical_functions() {
    check(&[
        include_str!("cases/lexical_functions.js"),
        include_str!("cases/lexical_functions_2.js"),
        include_str!("cases/lexical_functions_3.js"),
        include_str!("cases/lexical_functions_4.js"),
        include_str!("cases/lexical_functions_5.js"),
        include_str!("cases/lexical_functions_6.js"),
        include_str!("cases/lexical_functions_7.raw.js"),
        include_str!("cases/lexical_functions_8.js"),
        include_str!("cases/lexical_functions_9.raw.js"),
        include_str!("cases/lexical_functions_10.js"),
    ]);
}

/// Inherited traps see the global receiver. Global lexical bindings shadow
/// the object record and @@unscopables applies only to with environments.
#[test]
fn inherited_global_traps() {
    check(&[include_str!("cases/inherited_global_traps.js")]);
}

/// Hoisting introduces an undefined var. Control flow and the current
/// value of the block binding determine what goes into that variable.
#[test]
fn legacy_functions() {
    check(&[
        include_str!("cases/legacy_functions.js"),
        include_str!("cases/legacy_functions_2.raw.js"),
        include_str!("cases/legacy_functions_3.raw.js"),
        include_str!("cases/legacy_functions_4.js"),
        include_str!("cases/legacy_functions_5.js"),
        include_str!("cases/legacy_functions_6.js"),
        include_str!("cases/legacy_functions_7.js"),
        include_str!("cases/legacy_functions_8.js"),
        include_str!("cases/legacy_functions_9.js"),
        include_str!("cases/legacy_functions_10.js"),
        include_str!("cases/legacy_functions_11.js"),
        include_str!("cases/legacy_functions_12.js"),
        include_str!("cases/legacy_functions_13.js"),
        include_str!("cases/legacy_functions_14.js"),
    ]);
}

/// The same immutable program can project a global in a fresh realm while
/// preserving another realm's pre-existing global lexical declaration.
#[test]
fn global_eligibility_per_realm() {
    let policy = Policy::default();
    let code = program(include_str!("cases/global_eligibility_per_realm.js"));
    let left = Realm::new(&Local, &policy);
    let right = Realm::new(&Local, &policy);
    run(left.execute(&program(include_str!(
        "cases/global_eligibility_per_realm_2.js"
    ))))
    .unwrap();
    assert_eq!(run(left.execute(&code)).unwrap(), Value::Number(9.0));
    assert_eq!(run(right.execute(&code)).unwrap(), Value::Number(42.0));
    assert_eq!(run(left.execute(&code)).unwrap(), Value::Number(9.0));
}

/// Optional global vars come first. A name explicitly declared anywhere
/// in the script keeps its normal position yet still receives a block value.
#[test]
fn mixed_global_property_order() {
    let source = include_str!("cases/mixed_global_property_order.raw.js");
    check(&[source]);
}

/// Resource names are uninitialized from scope entry. Their finalizer
/// starts at the first using so earlier strict calls can release the frame.
#[test]
fn dispose_only_after_reaching_using() {
    let code = instructions(include_str!("cases/dispose_only_after_reaching_using.js"));
    let declared = code
        .iter()
        .position(|i| {
            matches!(
                i,
                Instruction::Declare {
                    kind: Declaration::Const,
                    ..
                }
            )
        })
        .unwrap();
    let first = code
        .iter()
        .position(|i| matches!(i, Instruction::Call { .. }))
        .unwrap();
    let handler = code
        .iter()
        .position(|i| matches!(i, Instruction::Handler { .. }))
        .unwrap();
    assert!(declared < first && first < handler);
    let Instruction::Handler { target, .. } = code[handler] else {
        unreachable!()
    };
    let end = usize::try_from(target.0).unwrap();
    assert!(
        code[handler..end]
            .iter()
            .any(|i| matches!(i, Instruction::Call { .. }))
    );
    check(&[
        include_str!("cases/dispose_only_after_reaching_using_2.js"),
        include_str!("cases/dispose_only_after_reaching_using_3.js"),
        include_str!("cases/dispose_only_after_reaching_using_4.js"),
        include_str!("cases/dispose_only_after_reaching_using_5.js"),
    ]);
}
