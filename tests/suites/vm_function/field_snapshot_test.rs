//! Retained field keys and initializer closures in idle realm snapshots.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Atom, CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, SnapshotError,
    SnapshotReader, SnapshotWriter, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

/// Two classes sharing code keep distinct keys and lexical captures after
/// restore. Aliases, field order and metered costs agree with uninterrupted execution.
#[test]
fn retained_definitions() {
    let policy = Policy::default();
    let check = run(compile(
        &Local,
        r"let a = new A, b = new B;
          before === alias && before[k]() === before && before.index === 1 &&
          a[k]() === a && a[k].name === '[key]' && a['\uD800'] === k &&
          b.b() === b && b['\uD800'] === 'b' && a.index === 2 && b.index === 3",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        let source = String::from(
            r"let k = Symbol('key'), n = 0;
              let make = key => class { [key] = () => this; ['\uD800'] = key; index = ++n }
              let A = make(k), B = make('b');
              let before = new A, alias = before;",
        );
        let program = run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
        drop(source);
        run(original.execute(&program)).unwrap();
        drop(program);
        let mut output = Output::new(encoding);
        let checkpoint = original.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for realm in [&original, &restored] {
            assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
        }
        let mut a = Output::new(encoding);
        let mut b = Output::new(encoding);
        let left = original.snapshot(&mut a).unwrap();
        let right = restored.snapshot(&mut b).unwrap();
        assert_eq!(a.bytes(), b.bytes());
        for &resource in Resource::ALL {
            assert_eq!(left.budget().used(resource), right.budget().used(resource));
        }
        let mut tighter = Policy::permissive();
        tighter.set(
            Resource::Fuel,
            Limit::Finite(checkpoint.budget().used(Resource::Fuel)),
        );
        let restricted = run(Realm::restore(
            &Local,
            &tighter,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        assert!(matches!(
            run(restricted.execute(&check)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
        ));
    }
}

/// An abrupt computed key can leave a partial field list from an
/// unpublished class. Its earlier observable effects survive restore.
#[test]
fn incomplete_definition() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let program = run(compile(
        &Local,
        "let n=0; try { class C { [++n] = 0; [missing] = 1 } } catch (e) { n += 2 }",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    run(realm.execute(&program)).unwrap();
    let mut out = Output::new(Encoding::Varint);
    let checkpoint = realm.snapshot(&mut out).unwrap();
    let restored = run(Realm::restore(
        &Local,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();
    let program = run(compile(&Local, "n", CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(restored.execute(&program)).unwrap(), Value::Number(3.0));
}

/// Reject invalid links, non-keys, another scope, reused initializers,
/// wrong function roles and a constructor without the required ordinal.
#[test]
fn malformed_fields() {
    let policy = Policy::permissive();
    let realm = Realm::new(&Local, &policy);
    let id = |source: &str| {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let Value::Object(id) = run(realm.execute(&program)).unwrap() else {
            panic!("expected object")
        };
        id.index()
    };
    let unrelated = id("let unrelated=class { x }; unrelated");
    let owner = id(
        "let other, arrow=()=>0, empty=class {}, scoped=class S { x };
         let C=class { [(other=()=>1,'a')]=1; b=2 }; C",
    );
    let other = id("other");
    let arrow = id("arrow");
    let empty = id("empty");
    let scoped = id("scoped");
    let mut out = Output::new(Encoding::Fixed);
    let checkpoint = realm.snapshot(&mut out).unwrap();
    let mut input = out.input();
    let mut atoms = Vec::new();
    while let Some(atom) = input.read().unwrap() {
        atoms.push(atom);
    }
    let mut fields = Vec::new();
    for (i, group) in atoms.windows(5).enumerate() {
        if let [
            Atom::U8(12),
            Atom::U32(class),
            Atom::U8(5),
            Atom::U32(_),
            Atom::U32(initializer),
        ] = group
            && *class == owner
        {
            fields.push((i, *initializer));
        }
    }
    let [(first, init), (second, _)] = fields.as_slice() else {
        panic!("expected two field records")
    };
    for (index, replacement) in [
        (first + 1, Atom::U32(unrelated)),
        (first + 1, Atom::U32(arrow)),
        (first + 1, Atom::U32(empty)),
        (first + 1, Atom::U32(scoped)),
        (first + 2, Atom::U8(6)),
        (first + 3, Atom::U32(owner)),
        (first + 4, Atom::U32(other)),
        (first + 4, Atom::U32(u32::MAX)),
        (second + 4, Atom::U32(*init)),
    ] {
        let mut bad = Output::new(Encoding::Varint);
        for (i, atom) in atoms.iter().enumerate() {
            bad.write(if i == index { replacement } else { *atom })
                .unwrap();
        }
        assert!(
            matches!(
                run(Realm::restore(
                    &Local,
                    &policy,
                    &checkpoint,
                    &mut bad.input()
                )),
                Err(SnapshotError::Invalid)
            ),
            "record atom {index} replaced with {replacement:?}"
        );
    }
    let restored = run(Realm::restore(
        &Local,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();
    let check = run(compile(
        &Local,
        "(new C).b",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(run(restored.execute(&check)).unwrap(), Value::Number(2.0));
}

/// A computed key can create a nested class between two outer fields.
/// Their interleaved definitions retain distinct ordinal sequences and
/// share exact arbitrary-precision values after either snapshot encoding.
#[test]
fn interleaved_classes_with_integer_capture() {
    let limits = Policy::default();
    let compile_script =
        |text: &str| run(compile(&Local, text, CompileOptions::default(), &limits)).unwrap();
    let init = compile_script(
        "
        let X, n=18446744073709551617n, track=0;
        let C=class {
            a=(track=track*10+1,n);
            [(X=class { x=(track=track*10+3,-n); y=n+1n },'b')] = (track=track*10+2, new X);
            a=(track=track*10+4, this.a + this.b.y)
        };
    ",
    );
    let verify = compile_script(
        "let c=new C; track===1234 && c.a===36893488147419103235n && c.b.x===-n && c.b.y===n+1n",
    );
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let realm = Realm::new(&Local, &policy);
            run(realm.execute(&init)).unwrap();
            let mut data = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut data).unwrap();
            let clone = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut data.input(),
            ))
            .unwrap();
            for r in [&realm, &clone] {
                assert_eq!(run(r.execute(&verify)).unwrap(), Value::Boolean(true));
            }
            let mut left = Output::new(encoding);
            let mut right = Output::new(encoding);
            let a = realm.snapshot(&mut left).unwrap();
            let b = clone.snapshot(&mut right).unwrap();
            for &resource in Resource::ALL {
                assert_eq!(a.budget().used(resource), b.budget().used(resource));
            }
            assert_eq!(left.bytes(), right.bytes());
        }
    }
}

/// An escaped arrow can still bind an uninitialized derived receiver.
/// Both encodings preserve the original new.target and subsequent alias.
#[test]
fn retained_derived_receiver() {
    let policy = Policy::default();
    let plan = [
        "
        let total=0;
        class A { constructor(x) {this.n=x; this.target=new.target; total+=x} }
        class B extends A {
            #v=this.n+1;
            read(){return this.#v}
            constructor(){ return {enter:x=>super(x), get:()=>this} }
        }
        let pending=new B;
        ",
        "
        let errors=0;
        try {pending.get()} catch(e){if(e.name==='ReferenceError') errors++}
        let item=pending.enter(7);
        item.target===B && item.n===7 && item.read()===8 && item===pending.get() &&
          errors===1 && total===7
        ",
        "
        try {pending.enter(4)} catch(e){if(e.name==='ReferenceError') errors++}
        errors===2 && total===11 && item===pending.get() && item.read()===8
        ",
    ]
    .map(|source| run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap());
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        for policy in [Policy::default(), Policy::permissive()] {
            let original = Realm::new(&Local, &policy);
            run(original.execute(&plan[0])).unwrap();
            for program in &plan[1..] {
                let mut output = Output::new(encoding);
                let checkpoint = original.snapshot(&mut output).unwrap();
                let restored = run(Realm::restore(
                    &Local,
                    &policy,
                    &checkpoint,
                    &mut output.input(),
                ))
                .unwrap();
                for realm in [&original, &restored] {
                    assert_eq!(run(realm.execute(program)).unwrap(), Value::Boolean(true));
                }
                let mut left = Output::new(encoding);
                let mut right = Output::new(encoding);
                let a = original.snapshot(&mut left).unwrap();
                let b = restored.snapshot(&mut right).unwrap();
                assert_eq!(left.bytes(), right.bytes());
                for &resource in Resource::ALL {
                    assert_eq!(a.budget().used(resource), b.budget().used(resource));
                }
            }
        }
    }
}

/// An extracted field arrow keeps the initializer's receiver and home when
/// its source buffer has been dropped and the realm is restored.
#[test]
fn retained_field_super() {
    for strict in [false, true] {
        let options = CompileOptions {
            strict,
            ..CompileOptions::default()
        };
        let source = String::from(
            "
            let C = class {
                assign = v => (super.value = v);
                static assign = v => (super.value = v);
            };
            let a = new C, b = new C, setInstance = a.assign, setClass = C.assign;
            ",
        );
        let init = run(compile(&Local, &source, options, &Policy::default())).unwrap();
        drop(source);
        let checks = [
            "setInstance(3)===3 && a.value===3 && b.value===undefined && C.value===undefined",
            "setClass(7)===7 && a.value===3 && b.value===undefined && C.value===7",
        ]
        .map(|text| run(compile(&Local, text, options, &Policy::default())).unwrap());
        for policy in [Policy::default(), Policy::permissive()] {
            for encoding in [Encoding::Fixed, Encoding::Varint] {
                let original = Realm::new(&Local, &policy);
                run(original.execute(&init)).unwrap();
                let mut data = Output::new(encoding);
                let checkpoint = original.snapshot(&mut data).unwrap();
                let restored = run(Realm::restore(
                    &Local,
                    &policy,
                    &checkpoint,
                    &mut data.input(),
                ))
                .unwrap();
                for realm in [&original, &restored] {
                    for (role, code) in ["instance", "static"].into_iter().zip(&checks) {
                        let result =
                            run(realm.execute(code)).unwrap_or_else(|e| panic!("{role}: {e}"));
                        assert_eq!(result, Value::Boolean(true));
                    }
                }
            }
        }
    }
}
