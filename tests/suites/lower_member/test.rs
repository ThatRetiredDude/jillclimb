//! Call and optional chain lowering through the public compiler.

#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::pin::pin;

use jillclimb::{
    Budget, CompileOptions, ExecutionError, Fault, Kind, Limit, Node, Policy, Program, Realm,
    Resource, Value, compile, parse,
};
use jillclimb_bytecode::{CallKind, Constant, ConstantId, Cursor, Instruction, Register, Target};
use jillclimb_host::{Local, run};
use jillclimb_lower::lower;

/// Keep the execution future out of the caller's frame when a test needs
/// separate realms or compiles and lowers more than one program.
fn execute(
    realm: &Realm<'_, Local>,
    program: &Program<Vec<u8>>,
) -> Result<Value, ExecutionError<TryReserveError>> {
    run(pin!(realm.execute(program)))
}

/// Reuse the polling frame for every attempted lowering and its retry.
fn lower_nodes(
    budget: &mut Budget,
    source: &str,
    options: CompileOptions,
    nodes: &[Node],
) -> Result<Program<Vec<u8>>, Fault<TryReserveError>> {
    run(pin!(lower(&Local, budget, source, options.into(), nodes)))?
        .into_top_level()
        .ok_or(Fault::InvalidState)
}

/// Parentheses preserve a method reference. Calling the computed key
/// must leave both the base and the saved receiver intact.
#[test]
fn call_window() {
    let policy = Policy::default();
    let code = run(compile(
        &Local,
        include_str!("cases/call_window.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let instructions: Vec<_> = (0..code.layout().instructions)
        .map(|i| code.instruction(Target(i)).unwrap())
        .filter(|op| {
            matches!(
                op,
                Instruction::Move { .. }
                    | Instruction::GetProperty { .. }
                    | Instruction::Call { .. }
            )
        })
        .collect();
    let callee = Register(0);
    let receiver = Register(1);
    let key = Register(2);
    assert_eq!(
        instructions,
        [
            Instruction::Move {
                dst: receiver,
                src: callee
            },
            Instruction::Call {
                dst: key,
                callee: key,
                count: 0
            },
            Instruction::GetProperty {
                dst: callee,
                object: callee,
                key
            },
            Instruction::Call {
                dst: callee,
                callee,
                count: 2
            },
        ]
    );
    let ctor = run(compile(
        &Local,
        include_str!("cases/call_window_2.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(ctor.layout().registers, 3);
    assert!((0..ctor.layout().instructions).any(|i| matches!(
        ctor.instruction(Target(i)),
        Some(Instruction::Construct { count: 2, .. })
    )));
}

/// A nullish guard skips the complete chain, including unbound names,
/// computed keys, calls and argument evaluation. Grouping ends the chain.
#[test]
fn optional_short_circuits() {
    let policy = Policy::default();
    for source in [
        include_str!("cases/optional_short_circuits.js"),
        include_str!("cases/optional_short_circuits_2.js"),
        include_str!("cases/optional_short_circuits_3.js"),
        include_str!("cases/optional_short_circuits_4.js"),
    ] {
        let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let result = execute(&Realm::new(&Local, &policy), &code).unwrap();
        assert_eq!(result, Value::Undefined);
    }
}

/// All identifier calls capture their binding and receiver once. Nested
/// arguments can then reuse the private pair before the outer call.
#[test]
fn identifier_receivers() {
    let source = include_str!("cases/identifier_receivers.raw.js");
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    let mut receivers = Vec::new();
    for i in 0..code.layout().instructions {
        if let Some(Instruction::ResolveName { dst: reference, .. }) = code.instruction(Target(i)) {
            assert_eq!(reference, Cursor(0));
            let Some(Instruction::GetResolved {
                dst,
                strict: false,
                reference: read,
            }) = code.instruction(Target(i + 1))
            else {
                panic!("missing callee");
            };
            assert_eq!(read, reference);
            let receiver = Register(dst.0 + 1);
            assert_eq!(
                code.instruction(Target(i + 2)),
                Some(Instruction::WithBase {
                    dst: receiver,
                    reference
                })
            );
            receivers.push(receiver.0);
        }
    }
    assert_eq!(receivers, [1, 3, 1, 1, 1]);
}

/// Ordinary lexical and global references pass undefined even after a
/// method used the same register window. A global getter is called once.
#[test]
fn ordinary_identifier_base() {
    let source = include_str!("cases/ordinary_identifier_base.raw.js");
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    for policy in [policy, Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(execute(&realm, &program).unwrap(), Value::Boolean(true));
    }
}

/// Nested spreads keep disjoint lists. Ordinary and constructor calls
/// preserve their own argument windows, including any prefix before a spread.
#[test]
fn spread_windows() {
    let policy = Policy::default();
    let src = include_str!("cases/spread_windows.js");
    let code = run(compile(&Local, src, CompileOptions::default(), &policy)).unwrap();
    let mut lists = (0..code.layout().instructions)
        .map(|i| code.instruction(Target(i)).unwrap())
        .filter(|op| {
            matches!(
                op,
                Instruction::StartList { .. }
                    | Instruction::AppendList { .. }
                    | Instruction::CallList { .. }
            )
        });
    let outer = Cursor(0);
    assert_eq!(lists.next(), Some(Instruction::StartList { list: outer }));
    for value in [Register(2), Register(3), Register(4)] {
        assert_eq!(
            lists.next(),
            Some(Instruction::AppendList { list: outer, value })
        );
    }
    assert_eq!(
        lists.next(),
        Some(Instruction::StartList { list: Cursor(1) })
    );
    assert!(matches!(
        lists.next(),
        Some(Instruction::AppendList {
            list: Cursor(1),
            ..
        })
    ));
    assert!(matches!(
        lists.next(),
        Some(Instruction::CallList {
            kind: CallKind::Construct,
            list: Cursor(1),
            ..
        })
    ));
    for value in [Register(2), Register(4)] {
        assert_eq!(
            lists.next(),
            Some(Instruction::AppendList { list: outer, value })
        );
    }
    assert_eq!(
        lists.next(),
        Some(Instruction::CallList {
            dst: Register(0),
            callee: Register(0),
            list: outer,
            kind: CallKind::Call,
        })
    );
    assert!(lists.next().is_none());
}

/// Spread syntax alone does not make eval indirect. Optional calls
/// skip the entire list, including iterator acquisition.
#[test]
fn spread_eval_and_optional() {
    let policy = Policy::default();
    for (source, kind) in [
        (
            include_str!("cases/spread_eval_and_optional.raw.js"),
            CallKind::Eval,
        ),
        (
            include_str!("cases/spread_eval_and_optional_2.js"),
            CallKind::StrictEval,
        ),
        (
            include_str!("cases/spread_eval_and_optional_3.js"),
            CallKind::Call,
        ),
        (
            include_str!("cases/spread_eval_and_optional_4.raw.js"),
            CallKind::Call,
        ),
    ] {
        let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        assert!((0..code.layout().instructions).any(|i| matches!(
            code.instruction(Target(i)), Some(Instruction::CallList { kind: call, .. }) if call == kind
        )));
    }
    let code = run(compile(
        &Local,
        include_str!("cases/spread_eval_and_optional_5.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(
        execute(&Realm::new(&Local, &policy), &code).unwrap(),
        Value::Undefined
    );
}

/// Consecutive calls reuse the same register window and one chain exit.
#[test]
fn deep_chain() {
    let source = format!(
        include_str!("cases/deep_chain.js.in"),
        include_str!("cases/deep_chain.raw.js").repeat(5000)
    );
    let policy = Policy::default();
    let code = run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(code.layout().registers, 2);
    assert_eq!(
        execute(&Realm::new(&Local, &policy), &code).unwrap(),
        Value::Undefined
    );
}

/// Delete never reads the final property. A nullish guard returns true.
#[test]
fn delete_references() {
    let policy = Policy::default();
    for source in [
        include_str!("cases/delete_references.js"),
        include_str!("cases/delete_references_2.js"),
        include_str!("cases/delete_references_3.js"),
        include_str!("cases/delete_references_4.js"),
    ] {
        let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        assert_eq!(
            execute(&Realm::new(&Local, &policy), &code).unwrap(),
            Value::Boolean(true)
        );
    }
    let source = include_str!("cases/delete_references_5.raw.js");
    let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let mut ops = (0..code.layout().instructions).map(|i| code.instruction(Target(i)).unwrap());
    assert!(
        ops.clone()
            .any(|op| matches!(op, Instruction::DeleteName { .. }))
    );
    assert!(
        ops.clone()
            .any(|op| matches!(op, Instruction::DeleteProperty { strict: false, .. }))
    );
    assert!(!ops.any(|op| matches!(op, Instruction::GetProperty { .. })));
}

/// Each substitution converts to a string before the next call.
#[test]
fn template_order() {
    let code = run(compile(
        &Local,
        include_str!("cases/template_order.js"),
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    let effects = (0..code.layout().instructions).filter_map(|i| {
        match code.instruction(Target(i)).unwrap() {
            Instruction::Call { .. } => Some("call"),
            Instruction::ToString { .. } => Some("convert"),
            _ => None,
        }
    });
    assert!(effects.eq(["call", "convert", "call", "convert"]));
}

/// A method tag receives its base and the template argument before either
/// substitution. Only the cooked value of an invalid escape is undefined.
#[test]
fn tagged_arguments() {
    let code = run(compile(
        &Local,
        &format!(include_str!("cases/tagged_arguments.js.in"), cr = '\r'),
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    let mut ops = (0..code.layout().instructions)
        .map(|i| code.instruction(Target(i)).unwrap())
        .filter(|op| {
            matches!(
                op,
                Instruction::Move { .. }
                    | Instruction::GetProperty { .. }
                    | Instruction::Call { .. }
                    | Instruction::Template { .. }
                    | Instruction::ToString { .. }
            )
        });
    assert_eq!(
        ops.next(),
        Some(Instruction::Move {
            dst: Register(1),
            src: Register(0)
        })
    );
    assert!(matches!(ops.next(), Some(Instruction::GetProperty { .. })));
    let Some(Instruction::Template {
        dst: Register(2),
        first,
        count: 3,
    }) = ops.next()
    else {
        panic!("expected template in the first argument register");
    };
    for (i, expected) in [
        Some("\n"),
        Some(r"\n"),
        None,
        Some(r"\xZ"),
        Some("\n"),
        Some("\n"),
    ]
    .into_iter()
    .enumerate()
    {
        let constant = code
            .constant(ConstantId(first.0 + u32::try_from(i).unwrap()))
            .unwrap();
        if let Some(expected) = expected {
            let Constant::String(text) = constant else {
                panic!("expected string")
            };
            assert!(code.text(text).unwrap().eq(expected.encode_utf16()));
        } else {
            assert_eq!(constant, Constant::Undefined);
        }
    }
    for (callee, count) in [(Register(3), 0), (Register(4), 0), (Register(0), 3)] {
        assert_eq!(
            ops.next(),
            Some(Instruction::Call {
                dst: callee,
                callee,
                count
            })
        );
    }
    assert!(ops.next().is_none());
}

/// Only a plain call through an eval identifier reference can invoke direct
/// eval. Grouping and Unicode escapes preserve that reference.
#[test]
fn direct_eval_candidates() {
    let policy = Policy::default();
    for (source, direct) in [
        (
            include_str!("cases/direct_eval_candidates.raw.js"),
            Some(false),
        ),
        (
            include_str!("cases/direct_eval_candidates_2.raw.js"),
            Some(false),
        ),
        (
            include_str!("cases/direct_eval_candidates_3.raw.js"),
            Some(false),
        ),
        (
            include_str!("cases/direct_eval_candidates_4.raw.js"),
            Some(true),
        ),
        (include_str!("cases/direct_eval_candidates_5.raw.js"), None),
        (include_str!("cases/direct_eval_candidates_6.raw.js"), None),
        (include_str!("cases/direct_eval_candidates_7.raw.js"), None),
        (include_str!("cases/direct_eval_candidates_8.raw.js"), None),
        (include_str!("cases/direct_eval_candidates_9.raw.js"), None),
    ] {
        let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let mut calls = (0..code.layout().instructions).filter_map(|i| {
            if let Instruction::CallEval {
                strict, count: 1, ..
            } = code.instruction(Target(i)).unwrap()
            {
                Some(strict)
            } else {
                None
            }
        });
        assert_eq!(calls.next(), direct, "{source}");
        assert!(calls.next().is_none(), "{source}");
    }
}

/// Method receivers, substitution conversions and delete results preserve
/// guest-visible values when the same program runs in independent realms.
#[test]
fn member_execution() {
    let policy = Policy::default();
    for src in [
        include_str!("cases/member_execution.js"),
        include_str!("cases/member_execution_2.js"),
        include_str!("cases/member_execution_3.js"),
        include_str!("cases/member_execution_4.js"),
        include_str!("cases/member_execution_5.js"),
        include_str!("cases/member_execution_6.js"),
    ] {
        let code = run(compile(&Local, src, CompileOptions::default(), &policy)).unwrap();
        for _ in 0..2 {
            let got = execute(&Realm::new(&Local, &policy), &code);
            assert!(matches!(got, Ok(Value::Boolean(true))), "{src}: {got:?}");
        }
    }
}

/// A well-linked tree can still contain an invalid reference, callee or
/// template. Reject it before publication and retry with the original tree.
#[test]
fn malformed_member_operands() {
    let options = CompileOptions::default();
    for policy in [Policy::default(), Policy::permissive()] {
        for (source, kind, replacement) in [
            (
                include_str!("cases/malformed_member_operands.raw.js"),
                Kind::Unary,
                None,
            ),
            (
                include_str!("cases/malformed_member_operands_2.raw.js"),
                Kind::Number,
                Some(Kind::PrivateIdentifier),
            ),
            (
                include_str!("cases/malformed_member_operands_3.raw.js"),
                Kind::Identifier,
                Some(Kind::Super),
            ),
            (
                include_str!("cases/malformed_member_operands_4.raw.js"),
                Kind::Identifier,
                Some(Kind::Super),
            ),
            (
                include_str!("cases/malformed_member_operands_5.raw.js"),
                Kind::Template,
                Some(Kind::String),
            ),
            (
                include_str!("cases/malformed_member_operands_5.raw.js"),
                Kind::TemplatePart,
                Some(Kind::String),
            ),
        ] {
            let tree = run(parse(&Local, source, options, &policy)).unwrap();
            let nodes = tree.nodes().unwrap();
            let mut changed = nodes.to_vec();
            let node = changed.iter_mut().find(|node| node.kind == kind).unwrap();
            if let Some(kind) = replacement {
                node.kind = kind;
            } else {
                node.strict = true;
            }
            let mut budget = Budget::new(&policy);
            let live = tree.storage_bytes();
            budget.charge(&Local, Resource::MemoryBytes, live).unwrap();
            assert_eq!(
                lower_nodes(&mut budget, source, options, &changed).err(),
                Some(Fault::InvalidState),
                "{source}: {kind:?}"
            );
            assert_eq!(budget.used(Resource::MemoryBytes), live);
            let spent = budget.used(Resource::CompileWork);
            assert!(spent > 0);
            let code = lower_nodes(&mut budget, source, options, nodes).unwrap();
            assert!(budget.used(Resource::CompileWork) > spent);
            assert_eq!(budget.used(Resource::MemoryBytes), live + code.byte_len());
            assert_eq!(
                execute(&Realm::new(&Local, &policy), &code).unwrap(),
                Value::Boolean(true),
                "{source}"
            );
        }
    }
}

/// Every insufficient work limit must unwind sizing or emission of a
/// grouped optional receiver, spread arguments and both raw and cooked
/// template strings. The raw spelling of the escape must survive lowering.
#[test]
fn interrupted_call_lowering() {
    let source = include_str!("cases/interrupted_call_lowering.js");
    let options = CompileOptions::default();
    let mut policy = Policy::permissive();
    let tree = run(parse(&Local, source, options, &policy)).unwrap();
    let nodes = tree.nodes().unwrap();
    let mut budget = Budget::new(&policy);
    let code = lower_nodes(&mut budget, source, options, nodes).unwrap();
    let work = budget.used(Resource::CompileWork);
    assert!(work > 0);
    assert_eq!(
        execute(&Realm::new(&Local, &policy), &code).unwrap(),
        Value::Boolean(true)
    );

    for limit in 0..work {
        policy.set(Resource::CompileWork, Limit::Finite(limit));
        let mut budget = Budget::new(&policy);
        assert_eq!(
            lower_nodes(&mut budget, source, options, nodes).err(),
            Some(Fault::Exhausted(Resource::CompileWork)),
            "limit {limit}"
        );
        assert_eq!(budget.used(Resource::MemoryBytes), 0);
        assert!(budget.used(Resource::CompileWork) <= limit);
        assert_eq!(
            budget.check(&Local),
            Err(Fault::Exhausted(Resource::CompileWork))
        );
    }
    policy.set(Resource::CompileWork, Limit::Finite(work));
    let exact = run(compile(&Local, source, options, &policy)).unwrap();
    assert_eq!(code.layout(), exact.layout());
    assert_eq!(
        execute(&Realm::new(&Local, &policy), &exact).unwrap(),
        Value::Boolean(true)
    );
}
