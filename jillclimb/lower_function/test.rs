#![forbid(unsafe_code)]
#![cfg(test)]

use bytecode::{Constant, Declaration, Function, FunctionId, FunctionKind, Instruction, Target};
use host::{Local, run};
use jillclimb::{CompileOptions, Policy, Program, compile};

fn program(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap()
}

fn name(program: &Program<Vec<u8>>, function: Function) -> String {
    let Some(Constant::String(text)) = program.constant(function.name.unwrap()) else {
        panic!("function name is not a string")
    };
    String::from_utf16(&program.text(text).unwrap().collect::<Vec<_>>()).unwrap()
}

fn region(program: &Program<Vec<u8>>, function: Option<FunctionId>) -> Vec<Instruction> {
    let bounds = program.bounds(function).unwrap();
    (bounds.start.0..bounds.end.0)
        .map(|offset| program.instruction(Target(offset)).unwrap())
        .collect()
}

fn source(program: &Program<Vec<u8>>, function: Function) -> &str {
    let start = usize::try_from(function.source_start).unwrap();
    let end = usize::try_from(function.source_end).unwrap();
    &program.source().unwrap()[start..end]
}

/// A default captures its own source, inferred name and inherited strictness.
/// All parameters are declared before the first initializer executes.
#[test]
fn default_closure() {
    let function = "function f(a, b = () => a, ...tail) { return b; }";
    let program = program(&format!("'use strict'; {function}"));
    assert_eq!(program.sections().functions, 2);
    let outer = program.function(FunctionId(0)).unwrap();
    let inner = program.function(FunctionId(1)).unwrap();
    assert!(outer.strict && inner.strict);
    assert_eq!(outer.kind, FunctionKind::Normal);
    assert_eq!(outer.length, 1);
    assert_eq!(name(&program, outer), "f");
    assert_eq!(source(&program, outer), function);
    assert_eq!(inner.kind, FunctionKind::Arrow);
    assert_eq!(name(&program, inner), "b");
    assert_eq!(source(&program, inner), "() => a");

    let code = region(&program, Some(FunctionId(0)));
    assert!(code[..3].iter().all(|op| matches!(
        op,
        Instruction::Declare {
            kind: Declaration::Let,
            ..
        }
    )));
    let mut inputs = Vec::new();
    for op in code {
        match op {
            Instruction::Argument { index, .. } => inputs.push(index),
            Instruction::Rest { start, .. } => inputs.push(start),
            Instruction::Branch { target, .. } => {
                assert!(matches!(
                    program.instruction(target),
                    Some(Instruction::Initialize { .. })
                ));
            }
            _ => {}
        }
    }
    assert_eq!(inputs, [0, 1, 2]);
}

/// A named function expression introduces an inner immutable binding.
/// Its own name takes precedence over inference from the declaration.
#[test]
fn expression_local_name() {
    let text = "function inner() { return inner; }";
    let program = program(&format!("const outer = ({text});"));
    let function = program.function(FunctionId(0)).unwrap();
    assert_eq!(source(&program, function), text);
    assert_eq!(name(&program, function), "inner");
    assert!(region(&program, None).windows(5).any(|ops| matches!(
        ops,
        [
            Instruction::EnterScope,
            Instruction::Declare {
                kind: Declaration::FunctionName,
                ..
            },
            Instruction::Closure { .. },
            Instruction::Initialize { .. },
            Instruction::LeaveScope,
        ]
    )));
}

/// Grouping the anonymous initializer preserves name inference, but a
/// grouped assignment target no longer satisfies `IsIdentifierRef`.
#[test]
fn assignment_names() {
    for operator in ["=", "&&=", "||=", "??="] {
        for target in ["f", "(f)"] {
            let program = program(&format!("let f; {target} {operator} (() => 0);"));
            let function = program.function(FunctionId(0)).unwrap();
            if target == "f" {
                assert_eq!(name(&program, function), "f");
            } else {
                assert!(function.name.is_none(), "{operator}");
            }
        }
    }
}

/// Deep concise bodies use disjoint regions and independent register counts.
#[test]
fn nested_arrow_regions() {
    let source = format!("{}1 + 2", "() => ".repeat(1024));
    let program = run(compile(
        &Local,
        &source,
        CompileOptions::default(),
        &Policy::permissive(),
    ))
    .unwrap();
    assert_eq!(program.sections().functions, 1024);
    let mut end = program.bounds(None).unwrap().end;
    for index in 0..1024 {
        let id = FunctionId(index);
        let function = program.function(id).unwrap();
        let bounds = program.bounds(Some(id)).unwrap();
        assert_eq!(function.kind, FunctionKind::Arrow);
        assert_eq!(function.entry, end);
        assert_eq!(bounds.start, end);
        assert_eq!(function.registers, if index == 1023 { 2 } else { 1 });
        end = bounds.end;
    }
    assert_eq!(end, Target(program.layout().instructions));
}
