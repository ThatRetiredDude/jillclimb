#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bytecode::{
    Constant, ConstantId, Declaration, Function, FunctionId, FunctionKind, Instruction, Target,
};
use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Program, compile};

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
    string(program, function.name.unwrap())
}

fn string(program: &Program<Vec<u8>>, id: ConstantId) -> String {
    let Some(Constant::String(text)) = program.constant(id) else {
        panic!("name is not a string")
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
    let source = format!("{}1 - 2", "() => ".repeat(1024));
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

/// Mapped arguments retain duplicate names in reverse index order.
/// Arrows read the enclosing binding, including through identifier escapes.
#[test]
fn mapped_arguments() {
    let program = program(r"function f(x, y, y) { return () => argum\u0065nts; }");
    let code = region(&program, Some(FunctionId(0)));
    for (op, expected) in code.iter().zip(["y", "y", "x"]) {
        let Instruction::Declare {
            name,
            kind: Declaration::Var,
        } = op
        else {
            panic!("missing parameter declaration");
        };
        assert_eq!(string(&program, *name), expected);
    }
    let map = code
        .iter()
        .position(|op| matches!(op, Instruction::Arguments { mapped: true, .. }))
        .unwrap();
    let mut inputs = Vec::new();
    for op in &code[..map] {
        if let Instruction::Argument { index, .. } = op {
            inputs.push(*index);
        }
    }
    assert_eq!(inputs, [0, 1, 2]);
    assert!(matches!(code[map - 1], Instruction::StoreName { .. }));
    assert!(matches!(code[map + 1], Instruction::Initialize { .. }));
    let arrow = region(&program, Some(FunctionId(1)));
    assert!(
        !arrow
            .iter()
            .any(|op| matches!(op, Instruction::Arguments { .. }))
    );
}

/// Defaults can read the unmapped object even when the function body
/// introduces a different binding. Strict functions never map arguments.
#[test]
fn unmapped_arguments() {
    for source in [
        "function f(x = arguments) { let arguments; return x; }",
        "function f({x = arguments}) { let arguments; return x; }",
        "function f({[arguments[0]]: x}) { let arguments; return x; }",
        "function f(...xs) { return arguments; }",
        "function f(x) { 'use strict'; return arguments; }",
    ] {
        let code = region(&program(source), Some(FunctionId(0)));
        let first_input = code
            .iter()
            .position(|op| matches!(op, Instruction::Argument { .. } | Instruction::Rest { .. }))
            .unwrap();
        assert!(
            code[..first_input].windows(2).any(|ops| matches!(
                ops,
                [
                    Instruction::Arguments { mapped: false, .. },
                    Instruction::Initialize { .. },
                ]
            )),
            "{source}"
        );
    }
}

/// A parameter or direct declaration can shadow the implicit binding.
/// Var alone and a nested lexical declaration leave it accessible.
#[test]
fn arguments_scope() {
    for (source, needed) in [
        ("function f(arguments) { return arguments; }", false),
        (
            r"function f({x: argum\u0065nts}) { return arguments; }",
            false,
        ),
        (
            "function f(x) { function arguments() {} return arguments; }",
            false,
        ),
        (
            "function f({x}) { let arguments; return arguments; }",
            false,
        ),
        (
            "function f() { return function() { return arguments; }; }",
            false,
        ),
        ("function f() { var arguments; return arguments; }", true),
        (
            "function f() { { let arguments; } return arguments; }",
            true,
        ),
        (r"function f() { return () => \u0065val; }", true),
    ] {
        let code = region(&program(source), Some(FunctionId(0)));
        assert_eq!(
            code.iter()
                .any(|op| matches!(op, Instruction::Arguments { .. })),
            needed,
            "{source}"
        );
    }
}

/// Defaults nested in patterns separate body variables from captured
/// parameters without shortening the function's declared length.
#[test]
fn nested_parameter_expressions() {
    let program = program("function f({a = () => a}, b, ...xs) { var a; return a; }");
    let outer = program.function(FunctionId(0)).unwrap();
    assert_eq!(outer.length, 2);
    assert_eq!(
        name(&program, program.function(FunctionId(1)).unwrap()),
        "a"
    );
    let code = region(&program, Some(FunctionId(0)));
    assert!(code.iter().any(|op| matches!(
        op,
        Instruction::Declare {
            kind: Declaration::BodyVarCopy,
            ..
        }
    )));
    assert!(
        code.iter()
            .any(|op| matches!(op, Instruction::Rest { start: 2, .. }))
    );
}

/// A sent value continues the expression. An injected return instead
/// leaves the entire function through its active cleanup path.
#[test]
fn generator_return_edges() {
    let program =
        program("function* f() { yield; try { return 4 + (yield 3) } finally { yield 2 } }");
    let bounds = program.bounds(Some(FunctionId(0))).unwrap();
    let mut count = 0;
    for pc in bounds.start.0..bounds.end.0 {
        let Some(Instruction::Yield { dst, src, returned }) = program.instruction(Target(pc))
        else {
            continue;
        };
        count += 1;
        assert_eq!(dst, src);
        let Some(Instruction::Jump { target }) = program.instruction(Target(pc + 1)) else {
            panic!("missing normal resume edge")
        };
        assert_eq!(returned, Target(pc + 2));
        assert!(returned.0 < target.0);
        if count == 1 {
            let Some(Instruction::LoadConstant { constant, .. }) =
                program.instruction(Target(pc - 1))
            else {
                panic!("missing bare yield value")
            };
            assert!(matches!(
                program.constant(constant),
                Some(Constant::Undefined)
            ));
        }
        if count == 2 {
            assert!(
                matches!(program.instruction(returned),Some(Instruction::Move{src,..}) if src==dst)
            );
        }
    }
    assert_eq!(count, 3);
}

/// Await evaluates its operand before suspension in an async region.
#[test]
fn await_operand() {
    let program = program("async function f(x) { return 1 + await x; }");
    assert!(region(&program,Some(FunctionId(0))).windows(2).any(|ops|matches!(ops,
        [Instruction::LoadName{dst:source,..},Instruction::Await{src,dst}] if src==source&&dst==source)));
}

/// A generator suspends only after its parameters and hoisted declarations
/// are installed. Even a generator with an empty body must suspend.
#[test]
fn generator_instantiation() {
    let program =
        program("function* g(x = 1) { function h(){} let y = x; return y; } function* empty(){}");
    let code = region(&program, Some(FunctionId(0)));
    let start = code
        .iter()
        .position(|op| matches!(op, Instruction::GeneratorStart))
        .unwrap();
    assert!(
        code[..start]
            .iter()
            .any(|op| matches!(op, Instruction::Argument { .. }))
    );
    assert!(
        code[..start]
            .iter()
            .any(|op| matches!(op, Instruction::Closure { .. }))
    );
    assert!(
        code[start..]
            .iter()
            .any(|op| matches!(op, Instruction::Initialize { .. }))
    );
    let empty = region(&program, Some(FunctionId(1)));
    assert!(empty.contains(&Instruction::GeneratorStart));
    let ordinary = region(&program, Some(FunctionId(2)));
    assert!(!ordinary.contains(&Instruction::GeneratorStart));
}

/// A sloppy parameter expression has a separate lexical environment.
/// Functions close over body lexicals, and handlers restore all live scopes.
#[test]
fn body_environments() {
    for (directive, scopes) in [("", 3), ("'use strict';", 2)] {
        let source = format!(
            "{directive} function f(x = 1) {{
            var x; function h() {{return y;}} let y = x;
            try {{ return h(); }} catch {{ return 0; }}
        }}"
        );
        let code = region(&program(&source), Some(FunctionId(0)));
        assert_eq!(code[0] == Instruction::EnterScope, directive.is_empty());
        let body = code
            .iter()
            .position(|op| {
                matches!(
                    op,
                    Instruction::EnterBody {
                        parameter_expressions: true
                    }
                )
            })
            .unwrap();
        assert!(matches!(
            &code[body + 1..body + 6],
            [
                Instruction::Declare {
                    kind: Declaration::BodyVarCopy,
                    ..
                },
                Instruction::Declare {
                    kind: Declaration::BodyVarCopy,
                    ..
                },
                Instruction::EnterScope,
                Instruction::Declare {
                    kind: Declaration::Let,
                    ..
                },
                Instruction::Closure { .. },
            ]
        ));
        assert!(
            code.iter()
                .any(|op| matches!(op, Instruction::Handler { scopes: n, .. } if *n == scopes))
        );
    }
}

/// Patterns without expressions share body variables with the parameters.
/// Concise arrows with expressions retain their value across both scopes.
#[test]
fn body_variable_sharing() {
    let code = region(
        &program("function f({x}, ...tail) { var x; return x; }"),
        Some(FunctionId(0)),
    );
    assert!(code.windows(2).any(|ops| matches!(
        ops,
        [
            Instruction::EnterBody {
                parameter_expressions: false
            },
            Instruction::Declare {
                kind: Declaration::Var,
                ..
            }
        ]
    )));
    let code = region(&program("(x = 42) => x"), Some(FunctionId(0)));
    assert!(matches!(&code[code.len() - 5..], [
        Instruction::EnterBody { parameter_expressions: true },
        Instruction::LoadName { dst, .. },
        Instruction::LeaveScope,
        Instruction::LeaveScope,
        Instruction::Return { src }
    ] if dst == src));
}

/// Async delegation awaits each method result and reads its value outside
/// the resumption handler. Ordinary yield and return await their operands.
#[test]
fn async_generator_awaits() {
    let program =
        program("async function* f(it) {yield 1; yield* it; function n(){return 2} return 3}");
    let code = region(&program, Some(FunctionId(0)));
    assert!(
        code.iter()
            .any(|op| matches!(op, Instruction::AsyncIteratorKey { .. }))
    );
    assert!(
        code.iter()
            .any(|op| matches!(op, Instruction::AsyncFromSync { .. }))
    );
    assert!(
        !code
            .iter()
            .any(|op| matches!(op, Instruction::YieldResult { .. }))
    );
    assert!(code.windows(2).any(
        |pair| matches!(pair,[Instruction::Await{dst,..},Instruction::Yield{src,..}] if dst==src)
    ));
    assert!(code.windows(3).any(|ops|matches!(ops,
        [Instruction::GetProperty{dst:result,..},Instruction::Handler{dst:sent,..},Instruction::Yield{dst,src,..}]
        if dst==sent && src==result)));
    assert_eq!(
        code.iter()
            .filter(|op| matches!(op, Instruction::Await { .. }))
            .count(),
        6
    );
    let nested = region(&program, Some(FunctionId(1)));
    assert!(
        !nested
            .iter()
            .any(|op| matches!(op, Instruction::Await { .. }))
    );
}

/// Replaced definitions are checked but create no code or closure, even
/// when the winning definition uses a parameter's name.
#[test]
fn function_body_order() {
    let script = r"function outer(a) { async function* \u0061(){yield 1} function b(){} function a(){return b} }";
    let program = program(script);
    assert_eq!(program.source(), Some(script));
    assert_eq!(program.sections().functions, 3);
    for (index, text) in [(1, "function b(){}"), (2, "function a(){return b}")] {
        let function = program.function(FunctionId(index)).unwrap();
        assert_eq!(source(&program, function), text);
    }
}

/// Simple parameter stores inherit the function's final strictness,
/// including a directive parsed after the parameter list.
#[test]
fn parameter_store_strictness() {
    for (source, expected) in [
        ("function f(x) { return x; }", false),
        ("function f(x) { 'use strict'; return x; }", true),
        ("'use strict'; function f(x) { return x; }", true),
    ] {
        let compiled = program(source);
        let code = region(&compiled, Some(FunctionId(0)));
        assert!(code.iter().any(|op| matches!(op,
            Instruction::StoreName { strict, name, .. }
                if *strict == expected && string(&compiled, *name) == "x"
        )));
    }
}
