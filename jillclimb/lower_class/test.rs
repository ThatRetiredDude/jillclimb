#![forbid(unsafe_code)]
#![cfg(test)]

use bytecode::{Constant, FunctionId, FunctionKind, Instruction, MethodKind, Register, Target};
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

/// The default constructor has an independent code region and the name
/// supplied by either the class binding or its surrounding initializer.
#[test]
fn default_constructor() {
    for (source, expected) in [
        ("class C {}", "C"),
        ("{class C {}}", "C"),
        ("const name = (class {});", "name"),
        ("const name = class Inner {};", "Inner"),
    ] {
        let program = program(source);
        let meta = program.function(FunctionId(0)).unwrap();
        assert_eq!(meta.kind, FunctionKind::Class);
        assert!(meta.strict);
        assert_eq!(meta.length, 0);
        let Constant::String(text) = program.constant(meta.name.unwrap()).unwrap() else {
            panic!("expected a name");
        };
        assert!(program.text(text).unwrap().eq(expected.encode_utf16()));
    }
}

/// Constructors retain the whole class, while each method retains its own
/// source excluding static. Computed names precede class binding initialization.
#[test]
fn class_regions() {
    let source = "class C { [k](){} static get p(){} constructor(x){} static set p(v = 1){} }";
    let program = program(source);
    let mut code = Vec::new();
    let bounds = program.bounds(None).unwrap();
    for index in bounds.start.0..bounds.end.0 {
        code.push(program.instruction(Target(index)).unwrap());
    }
    let mut methods = Vec::new();
    for instruction in &code {
        if let Instruction::DefineMethod {
            kind,
            object,
            function,
            ..
        } = instruction
        {
            methods.push((*kind, *object, *function));
        }
    }
    assert_eq!(
        methods,
        [
            (MethodKind::ClassMethod, Register(2), FunctionId(1)),
            (MethodKind::ClassGetter, Register(1), FunctionId(2)),
            (MethodKind::ClassSetter, Register(1), FunctionId(3)),
        ]
    );
    let last_method = code
        .iter()
        .rposition(|op| matches!(op, Instruction::DefineMethod { .. }))
        .unwrap();
    assert!(matches!(
        &code[last_method + 1..],
        [
            Instruction::Initialize { .. },
            Instruction::LeaveScope,
            Instruction::Initialize { .. },
            Instruction::Return { src: Register(0) }
        ]
    ));
    for (index, kind, length, text) in [
        (0, FunctionKind::Class, 1, source),
        (1, FunctionKind::Method, 0, "[k](){}"),
        (2, FunctionKind::Method, 0, "get p(){}"),
        (3, FunctionKind::Method, 0, "set p(v = 1){}"),
    ] {
        let meta = program.function(FunctionId(index)).unwrap();
        assert_eq!(meta.kind, kind);
        assert_eq!(meta.length, length);
        assert!(meta.strict);
        let start = usize::try_from(meta.source_start).unwrap();
        let end = usize::try_from(meta.source_end).unwrap();
        assert_eq!(&program.source().unwrap()[start..end], text);
    }
}
