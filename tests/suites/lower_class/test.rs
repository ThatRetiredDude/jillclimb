#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bytecode::{
    Constant, FunctionId, FunctionKind, Instruction, MethodKind, Register, Target,
};
use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileError, CompileOptions, Fault, Goal, Limit, Policy, Program, Resource, compile,
};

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

/// Only a non-static literal name selects a constructor. Computed and
/// static occurrences of the same key still define ordinary methods.
#[test]
fn constructor_keys() {
    let source =
        r#"class C { ["constructor"](){} static constructor(){} "cons\u0074ructor"(x){} }"#;
    let program = program(source);
    assert_eq!(program.sections().functions, 3);
    let constructor = program.function(FunctionId(0)).unwrap();
    assert_eq!(constructor.kind, FunctionKind::Class);
    assert_eq!(constructor.length, 1);
    let first = program.function(FunctionId(1)).unwrap();
    let second = program.function(FunctionId(2)).unwrap();
    assert_eq!(first.kind, FunctionKind::Method);
    assert_eq!(second.kind, FunctionKind::Method);
    let start = usize::try_from(first.source_start).unwrap();
    let end = usize::try_from(first.source_end).unwrap();
    assert_eq!(&source[start..end], r#"["constructor"](){}"#);
}

/// A bare class decorator allows one call and dot names only. Parentheses
/// admit arbitrary expressions but never relax class strictness.
#[test]
fn decorator_grammar() {
    for source in [
        "@d class C {}",
        "const C = @d.e(1, ...args) @(x['d']) class extends B { constructor() { super() } }",
        "function f(){ @d class C{}; return C }",
    ] {
        let _ = program(source);
    }
    for source in [
        "@d.x().y class C {}",
        "@d()() class C {}",
        "@d['x'] class C {}",
        "@d?.x class C {}",
        "@(d).x class C {}",
        "@this.d class C {}",
        "@yield class C {}",
        "@((v)=>{ with(v){} }) class C {}",
        "@d function f() {}",
        "if (0) @d class C {}",
        "let C; @d class C {}",
        "@d export class C {}",
        "@d class C { constructor() { super() } }",
    ] {
        assert!(
            matches!(
                run(compile(
                    &Local,
                    source,
                    CompileOptions::default(),
                    &Policy::default()
                )),
                Err(CompileError::Syntax { .. })
            ),
            "{source}"
        );
    }
    assert!(matches!(
        run(compile(
            &Local,
            "class C { @d method(){} }",
            CompileOptions::default(),
            &Policy::default()
        )),
        Err(CompileError::Fault(Fault::Unsupported))
    ));
}

/// An export prefix lies outside the constructor's source. Both placements
/// are subject to the usual duplicate binding and duplicate export checks.
#[test]
fn decorated_exports() {
    let options = CompileOptions {
        goal: Goal::Module,
        strict: false,
    };
    let policy = Policy::default();
    for (source, text) in [
        ("@d export class A {}", "class A {}"),
        ("export @d class A {}", "@d class A {}"),
        ("@d export default class {}", "class {}"),
        (
            "export default @d class B { constructor(){} }",
            "@d class B { constructor(){} }",
        ),
    ] {
        let code = run(compile(&Local, source, options, &policy)).unwrap();
        let meta = code.function(FunctionId(0)).unwrap();
        let start = usize::try_from(meta.source_start).unwrap();
        let end = usize::try_from(meta.source_end).unwrap();
        assert_eq!(&source[start..end], text);
        assert_eq!(code.sections().module_entries, 2);
    }
    for source in [
        "@d export @e class A {}",
        "@d export default @e class A {}",
        "{ @d export class A {} }",
        "@d export class A {}; export { A }",
        "export @d class A {}; export { A }",
        "@d export default class A {}; let A;",
        "@d export function f(){}",
        "@d class {}",
    ] {
        assert!(
            matches!(
                run(compile(&Local, source, options, &policy)),
                Err(CompileError::Syntax { .. })
            ),
            "{source}"
        );
    }
}

/// Deeply nested computed class keys use the compiler's explicit work stack.
#[test]
fn nested_computed_class_keys() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = format!("{}0{}", "class C { [".repeat(512), "](){} }".repeat(512));
            let program = run(compile(
                &Local,
                &source,
                CompileOptions::default(),
                &Policy::permissive(),
            ))
            .unwrap();
            assert_eq!(program.sections().functions, 1024);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Every lower compilation budget exits with the same typed fault.
#[test]
fn compilation_cutoffs() {
    let source = "class C { [k](){} get p(){} constructor(x){} static set p(v){} }";
    for fuel in 0..2000 {
        let mut policy = Policy::permissive();
        policy.set(Resource::CompileWork, Limit::Finite(fuel));
        match run(compile(&Local, source, CompileOptions::default(), &policy)) {
            Err(CompileError::Fault(Fault::Exhausted(Resource::CompileWork))) => {}
            Ok(program) => {
                assert!(fuel > 0);
                assert_eq!(program.sections().functions, 4);
                return;
            }
            Err(error) => panic!("unexpected fault at budget {fuel}: {error:?}"),
        }
    }
    panic!("compile budget exceeded");
}

/// Anonymous classes need their own scope for instance and static private
/// names. Key evaluation follows all declarations. Synthetic initializers
/// add private elements even when the field has no expression.
#[test]
fn private_definitions() {
    let program = program(r"(class { [0] = 1; #\u0078; static #\u{1d49c}; })");
    let mut declared = Vec::new();
    let mut added = Vec::new();
    let mut closure = false;
    let mut scopes = 0;
    for index in 0..program.layout().instructions {
        let (name, names) = match program.instruction(Target(index)).unwrap() {
            Instruction::EnterScope => {
                scopes += 1;
                continue;
            }
            Instruction::Declare {
                name,
                kind: jillclimb_bytecode::Declaration::PrivateName,
            } => {
                assert!(!closure);
                (name, &mut declared)
            }
            Instruction::Closure { .. } => {
                closure = true;
                continue;
            }
            Instruction::AddPrivate { name, .. } => (name, &mut added),
            _ => continue,
        };
        let Some(Constant::String(text)) = program.constant(name) else {
            panic!("expected private name");
        };
        let units: Vec<_> = program.text(text).unwrap().collect();
        names.push(String::from_utf16(&units).unwrap());
    }
    assert!(closure);
    assert_eq!(scopes, 1);
    assert_eq!(declared, ["#x", "#\u{1d49c}"]);
    assert_eq!(declared, added);
}

/// Minimal private classes fit the syntax-sized compiler work stack.
#[test]
fn minimal_private_classes() {
    for source in [
        "(class {#x})",
        "(class {static #x})",
        "class C {#x=0}",
        "class C{static #x}",
    ] {
        let program = program(source);
        assert_eq!(program.sections().functions, 2);
        let init = program.function(FunctionId(1)).unwrap();
        assert_eq!(init.kind, FunctionKind::Initializer);
        assert!(init.strict);
    }
}

/// Default derived constructors forward the argument list without iteration.
/// Explicit constructors defer all instance initialization until super binds this.
#[test]
fn derived_regions() {
    for (source, explicit) in [
        ("class C extends Base { x; y; static z }", false),
        (
            "class C extends Base { x; y; constructor(a){super(a)} }",
            true,
        ),
    ] {
        let p = program(source);
        let c = p.function(FunctionId(0)).unwrap();
        assert!(c.strict);
        assert_eq!(c.kind, FunctionKind::DerivedClass);
        assert_eq!(c.length, u32::from(explicit));
        assert_eq!(c.source_start, 0);
        assert_eq!(usize::try_from(c.source_end).unwrap(), source.len());
        assert_eq!(
            p.instruction(c.entry),
            Some(Instruction::DerivedStart { fields: 2 })
        );
        let bounds = p.bounds(Some(FunctionId(0))).unwrap();
        let mut super_calls = 0;
        for at in bounds.start.0..bounds.end.0 {
            match p.instruction(Target(at)).unwrap() {
                Instruction::RunField { .. } => panic!("premature field initialization"),
                Instruction::ForwardSuper { dst, .. } | Instruction::ConstructSuper { dst, .. } => {
                    super_calls += 1;
                    assert_eq!(
                        matches!(
                            p.instruction(Target(at)),
                            Some(Instruction::ConstructSuper { .. })
                        ),
                        explicit
                    );
                    assert_eq!(
                        p.instruction(Target(at + 1)),
                        Some(Instruction::BindThis { src: dst })
                    );
                }
                _ => {}
            }
        }
        assert_eq!(super_calls, 1);
    }
}

/// Accessor pairs share one private declaration in either source order
/// and across escaped spellings. All roles install before static evaluation.
#[test]
fn private_method_definitions() {
    use jillclimb_bytecode::{Declaration, PrivateMethodKind};

    let p = program(
        r"class C {
            static first = this.#m();
            #n(){} get #x(){} static set #\u0079(v){}
            static #m(){} set #\u{78}(v){} static get #y(){}
            [1](){}
        }",
    );
    let bounds = p.bounds(None).unwrap();
    let mut declarations = 0;
    let mut roles = Vec::new();
    let mut last_key = false;
    let mut called = false;
    for at in bounds.start.0..bounds.end.0 {
        match p.instruction(Target(at)).unwrap() {
            Instruction::Declare {
                kind: Declaration::PrivateName,
                ..
            } => {
                assert!(!last_key);
                declarations += 1;
            }
            Instruction::DefineMethod { .. } => last_key = true,
            Instruction::DefinePrivateMethod { kind, function, .. } => {
                assert!(last_key && !called);
                let meta = p.function(function).unwrap();
                assert!(meta.strict && meta.name.is_none());
                roles.push(kind);
            }
            Instruction::Call { .. } => called = true,
            _ => {}
        }
    }
    assert!(called);
    assert_eq!(declarations, 4);
    assert_eq!(
        roles,
        [
            PrivateMethodKind::InstanceMethod,
            PrivateMethodKind::InstanceGetter,
            PrivateMethodKind::StaticSetter,
            PrivateMethodKind::StaticMethod,
            PrivateMethodKind::InstanceSetter,
            PrivateMethodKind::StaticGetter,
        ]
    );
}

/// Anonymous class expressions can contain a single private member
/// without an outer binding or another member to provide work space.
#[test]
fn minimal_private_methods() {
    for source in [
        "(class {#m(){}})",
        "(class {get #m(){}})",
        "(class {set #m(x){}})",
        "(class {static get #m(){}})",
        "(class {static *#m(){}})",
        "(class {async #m(){}})",
        "(class {async *#m(){}})",
    ] {
        let p = program(source);
        assert!(p.function(FunctionId(2)).is_none());
        let method = p.function(FunctionId(1)).unwrap();
        assert!(method.strict && method.kind.is_method());
    }
}
