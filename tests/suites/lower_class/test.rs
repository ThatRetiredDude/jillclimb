#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileError, CompileOptions, Fault, Goal, Limit, Policy, Program, Realm, Resource, Value,
    compile,
};
use jillclimb_bytecode::{
    Constant, FunctionId, FunctionKind, Instruction, MethodKind, Register, Target,
};
use jillclimb_host::{Local, run};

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
        (include_str!("cases/default_constructor.js"), "C"),
        (include_str!("cases/default_constructor_2.js"), "C"),
        (include_str!("cases/default_constructor_3.raw.js"), "name"),
        (include_str!("cases/default_constructor_4.js"), "Inner"),
    ] {
        let program = program(source);
        let meta = program.function(FunctionId(0)).unwrap();
        assert_eq!(meta.kind, FunctionKind::DefaultBase);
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
    let source = include_str!("cases/class_regions.raw.js");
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
    let source = include_str!("cases/constructor_keys.raw.js");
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

/// Deeply nested computed class keys use the compiler's explicit work stack.
#[test]
fn nested_computed_class_keys() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = format!(
                include_str!("cases/nested_computed_class_keys.js.in"),
                include_str!("cases/nested_computed_class_keys.raw.js").repeat(512),
                include_str!("cases/nested_computed_class_keys_2.raw.js").repeat(512)
            );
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
    let source = include_str!("cases/compilation_cutoffs.js");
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
    let program = program(include_str!("cases/private_definitions.raw.js"));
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
        include_str!("cases/minimal_private_classes.js"),
        include_str!("cases/minimal_private_classes_2.js"),
        include_str!("cases/minimal_private_classes_3.js"),
        include_str!("cases/minimal_private_classes_4.js"),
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
        (include_str!("cases/derived_regions.raw.js"), false),
        (include_str!("cases/derived_regions_2.raw.js"), true),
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

    let p = program(include_str!("cases/private_method_definitions.raw.js"));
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
        include_str!("cases/minimal_private_methods.js"),
        include_str!("cases/minimal_private_methods_2.js"),
        include_str!("cases/minimal_private_methods_3.js"),
        include_str!("cases/minimal_private_methods_4.js"),
        include_str!("cases/minimal_private_methods_5.js"),
        include_str!("cases/minimal_private_methods_6.js"),
        include_str!("cases/minimal_private_methods_7.js"),
    ] {
        let p = program(source);
        assert!(p.function(FunctionId(2)).is_none());
        let method = p.function(FunctionId(1)).unwrap();
        assert!(method.strict && method.kind.is_method());
    }
}

/// A computed key can suspend the surrounding async function. In Script
/// code the initializer reads the ordinary binding later, at construction.
#[test]
fn await_in_key_and_initializer() {
    let source = include_str!("cases/await_in_key_and_initializer.js");
    let policy = Policy::default();
    for strict in [false, true] {
        let options = CompileOptions {
            goal: Goal::Script,
            strict,
        };
        let code = run(compile(&Local, source, options, &policy)).unwrap();
        let read = program(include_str!("cases/await_in_key_and_initializer_2.js"));
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Number(0.0));
        for expected in [0.0, 7.0] {
            assert!(run(realm.run_next_job()).unwrap());
            assert_eq!(run(realm.execute(&read)).unwrap(), Value::Number(expected));
        }
        assert!(!run(realm.run_next_job()).unwrap());
    }
}

/// A computed key can also suspend a generator before a field is defined.
#[test]
fn yield_in_field_key() {
    let code = program(include_str!("cases/yield_in_field_key.js"));
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
}

/// Pin the current initializer grammar pending tc39/ecma262#3333.
/// Modules also forbid a bare await identifier even inside an initializer.
#[test]
fn field_initializer_syntax() {
    let policy = Policy::default();
    let bare = include_str!("cases/field_initializer_syntax.raw.js");
    let _ = program(bare);
    let module = CompileOptions {
        goal: Goal::Module,
        strict: false,
    };
    assert!(matches!(
        run(compile(&Local, bare, module, &policy)),
        Err(CompileError::Syntax { .. })
    ));
    for options in [CompileOptions::default(), module] {
        for source in [
            include_str!("cases/field_initializer_syntax_2.raw.js"),
            include_str!("cases/field_initializer_syntax_3.raw.js"),
            include_str!("cases/field_initializer_syntax_4.raw.js"),
            include_str!("cases/field_initializer_syntax_5.raw.js"),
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
}
