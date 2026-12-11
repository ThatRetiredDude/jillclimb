#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bytecode::{
    Constant, FunctionId, FunctionKind, Instruction, MethodKind, Register, Target,
};
use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Program, Realm, Value, compile};

fn script(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap()
}

/// Fold pure Number addition even in a labelled statement. Preserve
/// grouping, the original source and observable operand coercions.
#[test]
fn fold_number_addition() {
    let source = "() => { tag: 0x5 + 0b11; }";
    let program = script(source);
    assert_eq!(program.source(), Some(source));
    let bounds = program.bounds(Some(FunctionId(0))).unwrap();
    let mut folded = false;
    for pc in bounds.start.0..bounds.end.0 {
        let op = program.instruction(Target(pc)).unwrap();
        assert!(!matches!(op, Instruction::Binary { .. }));
        if let Instruction::LoadConstant { constant, .. } = op {
            folded |= matches!(program.constant(constant), Some(Constant::Number(8.0)));
        }
    }
    assert!(folded);
    let code = script(
        "let n = 0, obj = { valueOf() { ++n; return 'a'; } };\
         1 + 2 + obj === '3a' && 1 + (2 + obj) === '12a' && n === 2 &&\
         0.1 + 0.2 === 0.30000000000000004 && 1e308 + 1e308 === Infinity",
    );
    let realm = Realm::new(&Local, &Policy::default());
    assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
}

/// Sparse indices, shorthand reads, computed keys and prototype inheritance
/// are observable through ordinary property access in a fresh realm.
#[test]
fn evaluate_initializers() {
    for (source, expected) in [
        ("let a = [,3,,]; a.length + a[1]", Value::Number(6.0)),
        ("[,][0]", Value::Undefined),
        (
            "let k = 0; let o = {[k = k + 2]: k + 1}; o[2] + k",
            Value::Number(5.0),
        ),
        (
            r"let p = { x: 11 }; let o = {'\x5f_proto__':p, ['__proto__']:22}; o.x + o.__proto__",
            Value::Number(33.0),
        ),
        ("let x = 4; ({x}).x", Value::Number(4.0)),
    ] {
        let program = script(source);
        let realm = Realm::new(&Local, &Policy::default());
        assert_eq!(
            run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source}: {e:?}")),
            expected,
            "{source}"
        );
    }
}

/// An empty spread preserves holes. Iterator exhaustion skips the value
/// getter and leaves the current array index available for subsequent items.
#[test]
fn spread() {
    let program = script("[, ...xs, 7, , ...ys]");
    let code = (0..program.layout().instructions)
        .map(|i| program.instruction(Target(i)).unwrap())
        .collect::<Vec<_>>();
    let mut lengths = 0;
    let mut loops = 0;
    for (i, instruction) in code.iter().enumerate() {
        if let Instruction::SetProperty {
            object,
            key,
            value,
            strict,
        } = *instruction
        {
            assert!(strict);
            assert_eq!(
                (object, key, value),
                (Register(0), Register(2), Register(1))
            );
            lengths += 1;
        }
        if let Instruction::Branch { target, .. } = *instruction {
            let end = usize::try_from(target.0).unwrap();
            assert!(end > i);
            let skipped = &code[i + 1..end];
            assert!(
                skipped
                    .iter()
                    .any(|op| matches!(op, Instruction::GetProperty { .. }))
            );
            assert!(skipped.iter().any(|op| matches!(
                op,
                Instruction::DefineProperty {
                    key: Register(1),
                    ..
                }
            )));
            assert!(
                matches!(skipped.last(),Some(Instruction::Jump{target}) if usize::try_from(target.0).unwrap() < i)
            );
            loops += 1;
            assert_eq!(lengths, loops);
        }
    }
    assert_eq!(loops, 2);
}

/// Source ranges, accessor roles and ordinary named evaluation survive
/// lowering of method bodies into separate function regions.
#[test]
fn methods() {
    let source = "({m(){},get x(){}, set x(v=10){}, *[y](){}, foo: (()=>0)})";
    let program = script(source);
    let mut methods = Vec::new();
    for i in 0..program.layout().instructions {
        let Some(Instruction::DefineMethod { function, kind, .. }) = program.instruction(Target(i))
        else {
            continue;
        };
        let metadata = program.function(function).unwrap();
        let start = usize::try_from(metadata.source_start).unwrap();
        let end = usize::try_from(metadata.source_end).unwrap();
        methods.push((kind, metadata.kind, &source[start..end]));
    }
    assert_eq!(
        methods,
        [
            (MethodKind::ObjectMethod, FunctionKind::Method, "m(){}"),
            (MethodKind::ObjectGetter, FunctionKind::Method, "get x(){}"),
            (
                MethodKind::ObjectSetter,
                FunctionKind::Method,
                "set x(v=10){}"
            ),
            (
                MethodKind::ObjectMethod,
                FunctionKind::GeneratorMethod,
                "*[y](){}"
            ),
        ]
    );
    let name = program.function(FunctionId(4)).unwrap().name.unwrap();
    let Constant::String(text) = program.constant(name).unwrap() else {
        panic!("expected inferred name")
    };
    assert!(program.text(text).unwrap().eq("foo".encode_utf16()));
}

/// Nested literals and spread continuations use the explicit task stack.
#[test]
fn nesting() {
    let n = 1_000;
    for (prefix, suffix) in [("[", "]"), ("[...xs,", ",0]"), ("({[k]:", "})")] {
        let source = format!("{}7{}", prefix.repeat(n), suffix.repeat(n));
        let program = script(&source);
        assert!(program.layout().registers >= 2_001);
    }
}

/// Computed and numeric keys name anonymous definitions, even before a
/// class static initializer runs. Explicit names and comma expressions
/// preserve their own naming rules across repeated runs.
#[test]
fn computed_definition_names() {
    let source = String::from(
        "let k = 4; const s = Symbol('sym');
         const o = {
             [k = k + 1]: (function () {}),
             [s]: class { static seen = this.name },
             0x1f: (() => 4),
             ['a']: function kept() {},
             ['b']: class Named {},
             ['c']: (1, () => 0),
             ['__proto__']: () => 9
         };
         k === 5 && o[5].name === '5' && o[s].name === '[sym]' &&
            o[s].seen === '[sym]' && o[31].name === '31' && o.a.name === 'kept' &&
            o.b.name === 'Named' && o.c.name === '' && o.__proto__.name === '__proto__' &&
            ({ __proto__: function () {} }).name === ''",
    );
    let program = script(&source);
    drop(source);
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}
