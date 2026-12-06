#![forbid(unsafe_code)]
#![cfg(test)]

use bytecode::{Condition, Declaration, Instruction, Target};
use host::{Local, run};
use jillclimb::{CompileOptions, Policy, Realm, Value, compile};

fn instructions(source: &str) -> Vec<Instruction> {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|err| panic!("{source}: {err}"));
    (0..program.layout().instructions)
        .map(|index| program.instruction(Target(index)).unwrap())
        .collect()
}

fn execute(source: &str) -> Value {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy))
        .unwrap_or_else(|error| panic!("{source}: {error}"));
    run(Realm::new(&Local, &policy).execute(&program))
        .unwrap_or_else(|error| panic!("{source}: {error}"))
}

/// The temporary lexical scope precedes iterator acquisition. Step and
/// value retrieval precede the region which closes on a binding/body throw.
#[test]
fn iterator_regions() {
    let code =
        instructions("outer: for (const v of values) { if (v) continue outer; break outer; }");
    let mut handlers = Vec::new();
    let mut calls = Vec::new();
    let mut checks = Vec::new();
    let mut declarations = Vec::new();
    for (at, op) in code.iter().enumerate() {
        if let Instruction::Handler { target, scopes, .. } = op {
            assert_eq!(*scopes, 0);
            handlers.push((at, usize::try_from(target.0).unwrap()));
        }
        if matches!(op, Instruction::Call { .. }) {
            calls.push(at);
        }
        if matches!(op, Instruction::RequireObject { .. }) {
            checks.push(at);
        }
        if let Instruction::Declare { kind, .. } = op {
            declarations.push((at, *kind));
        }
    }
    assert_eq!(declarations.len(), 2);
    assert_eq!(declarations[0].1, Declaration::Let);
    assert_eq!(declarations[1].1, Declaration::Const);
    assert_eq!(handlers.len(), 2);
    assert_eq!(calls.len(), 4);
    assert_eq!(checks, [calls[0] + 1, calls[1] + 1, calls[3] + 1]);
    assert!(declarations[0].0 < calls[0] && calls[1] < handlers[0].0);
    assert!(handlers[0].0 < declarations[1].0 && declarations[1].0 < handlers[0].1);
    assert_eq!(handlers[0].1, handlers[1].0);
    assert!(handlers[1].0 < calls[2] && calls[2] < handlers[1].1);
    assert!(matches!(code[handlers[1].1], Instruction::Throw { .. }));
    assert!(handlers[1].1 < calls[3]);
    assert!(code.iter().any(|op| matches!(
        op,
        Instruction::Branch {
            when: Condition::NotNullish,
            ..
        }
    )));
}

/// The sloppy Annex B initializer runs before enumerating. For-in has
/// no iterator return method and skips nullish sources without touching LHS.
#[test]
fn enumeration() {
    let code = instructions("for (var k=1 in obj) break;");
    let at = |predicate: fn(&Instruction) -> bool| code.iter().position(predicate).unwrap();
    assert!(
        at(|op| matches!(op, Instruction::StoreName { .. }))
            < at(|op| matches!(op, Instruction::LoadName { .. }))
    );
    assert!(
        at(|op| matches!(op, Instruction::ForInStart { .. }))
            < at(|op| matches!(op, Instruction::ForInNext { .. }))
    );
    assert!(
        !code
            .iter()
            .any(|op| matches!(op, Instruction::Call { .. } | Instruction::Handler { .. }))
    );
    assert_eq!(execute("1;for (x in null) throw 1;"), Value::Undefined);
}

/// The assignment target of a for-of loop is evaluated and written inside
/// the region protected by iterator cleanup.
#[test]
fn repeated_property_reference() {
    let code = instructions("for (target[key] of source) break;");
    let start = code
        .iter()
        .position(|op| matches!(op, Instruction::Handler { .. }))
        .unwrap();
    let Instruction::Handler { target, .. } = code[start] else {
        panic!("handler")
    };
    let body = &code[start..usize::try_from(target.0).unwrap()];
    assert!(
        body.iter()
            .any(|op| matches!(op, Instruction::SetProperty { .. }))
    );
}

/// Exit paths share a close sequence, even across try/finally, an inner
/// enumeration, and returns from a separately compiled function.
#[test]
fn nested_transfers() {
    let code = instructions(
        "function f(xs) {
             a: for (const x of xs) {
                 try {
                     for (let y in x) {
                         if (y) continue a;
                         if (x) break a;
                         return y;
                     }
                     return x;
                 } finally { if (!x) break a; }
             }
             return 0;
         }",
    );
    assert_eq!(
        code.iter()
            .filter(|op| matches!(op, Instruction::Call { .. }))
            .count(),
        4
    );
    assert_eq!(
        code.iter()
            .filter(|op| matches!(op, Instruction::Handler { .. }))
            .count(),
        3
    );
}

/// Destructured names are uninitialized while evaluating the input.
/// Nullish enumeration skips the assignment target but still runs Annex B
/// initializers before testing the source.
#[test]
fn binding_head_effects() {
    for (source, expected) in [
        (
            "let x=null,n=1;try{for(const { a: x } in x);}catch{n+=2;}n",
            3.0,
        ),
        ("let n=0;for(var k=++n in null)throw 1;k+n", 2.0),
        ("let n=1,o;for(o[n++] in null)throw 2;n", 1.0),
        ("let x=1;try{for({ a: x } of null);}catch{x=4;}x", 4.0),
    ] {
        assert_eq!(execute(source), Value::Number(expected), "{source}");
    }
}

/// A native guest iterator supplies each lexical pattern with its own value.
#[test]
fn segment_iterator() {
    let source = "
        let x = 4, s = 0;
        for (const { index: i, segment: x } of new Intl.Segmenter().segment('abc')) {
            s = 10 * s + (i + 1);
        }
        s + x;
    ";
    assert_eq!(execute(source), Value::Number(127.0));
}

/// The iterator's next method doubles as an observable return method.
/// Breaking must advance it exactly once. Continuing locally must not.
#[test]
fn closing_effects() {
    let setup = "let it = new Intl.Segmenter().segment('abcd')[Symbol.iterator]();";
    for (source, expected) in [
        (
            "it.return=it.next;for(let x of it)break;it.next().value.index",
            2.0,
        ),
        (
            "A:for(const x of it){it.return=it.next;if(x.index===0)continue A;break A;}it.next().value.index",
            3.0,
        ),
        (
            "let n=0;it.return=1;for(const x of it){it.next=null;n++;}n",
            4.0,
        ),
        (
            "let n=0;it.return=1;try{for(const x of it)break;}catch{n=1;}n",
            1.0,
        ),
        (
            "it.return=1;try{for(const x of it)throw 73;}catch(e){e;}",
            73.0,
        ),
        (
            "it.return=it.next;try{for(const { absent: { x } } of it);}catch{}it.next().value.index",
            2.0,
        ),
        (
            "it.return=it.next;it.next=1;try{for(const x of it);}catch{}it.return().value.index",
            0.0,
        ),
        (
            "it.return=it.next;let n=0;A:for(let i=0;i<2;++i) for(const x of it){try{n+=x.index;continue A;}finally{n++;}}n",
            4.0,
        ),
    ] {
        let source = format!("{setup}{source}");
        assert_eq!(execute(&source), Value::Number(expected), "{source}");
    }
}

/// Simultaneously active enumerators use distinct private slots. Later
/// loops and independent function bodies can reuse the first slot.
#[test]
fn private_enumerators() {
    let source = "
        for (x in a) for (y in b) f(x, y);
        for (z in c);
        function f() { for (w in d); }
    ";
    let mut starts = Vec::new();
    let mut steps = Vec::new();
    for instruction in instructions(source) {
        if let Instruction::ForInStart { dst, .. } = instruction {
            starts.push(dst.0);
        }
        if let Instruction::ForInNext { enumerator, .. } = instruction {
            steps.push(enumerator.0);
        }
    }
    assert_eq!(starts, [0, 1, 0, 0]);
    assert_eq!(steps, starts);
    let program = run(compile(
        &Local,
        "for(x in a)for(y in b);for(z in c);",
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    // One completion, one value and two private slots.
    assert_eq!(program.layout().registers, 4);
}
