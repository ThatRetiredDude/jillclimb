//! Linked private names and receiver state in idle realm snapshots.
#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{
    Atom, CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, SnapshotError,
    SnapshotReader, SnapshotWriter, Value, compile,
};
use snapshot_examples::{Encoding, Output};

/// A field must name a private declaration. Ordinary bindings, scopes,
/// public strings and valid heap handles of the wrong kind are rejected.
#[test]
fn invalid_links() {
    let policy = Policy::permissive();
    let realm = Realm::new(&Local, &policy);
    let execute = |source: &str| {
        let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute(&code)).unwrap()
    };
    let Value::Object(owner) =
        execute("class A { #x = 42; read(){return this.#x} } let a=new A; a")
    else {
        panic!("expected receiver");
    };
    let Value::String(name) = execute("'#x'") else {
        panic!("expected private spelling")
    };
    let Value::String(fake) = execute("'other'") else {
        panic!("expected ordinary spelling")
    };
    let mut out = Output::new(Encoding::Fixed);
    let checkpoint = realm.snapshot(&mut out).unwrap();
    let mut input = out.input();
    let mut atoms = Vec::new();
    while let Some(atom) = input.read().unwrap() {
        atoms.push(atom);
    }
    let mut fields = atoms.windows(4).enumerate().filter_map(|(i, group)| {
        if let [Atom::U8(15), Atom::U32(object), Atom::U32(_), Atom::U8(0)] = group
            && *object == owner.index()
        {
            Some(i)
        } else {
            None
        }
    });
    let field = fields.next().unwrap();
    assert!(fields.next().is_none());
    let mut declarations = atoms.windows(3).enumerate().filter_map(|(i, group)| {
        if let [Atom::U8(9), Atom::U32(parent), Atom::U32(id)] = group
            && *id == name.index()
        {
            Some((i, *parent))
        } else {
            None
        }
    });
    let (decl, class) = declarations.next().unwrap();
    assert!(declarations.next().is_none());
    for (index, replacement) in [
        (field + 1, Atom::U32(name.index())),
        (field + 2, Atom::U32(0)),
        (field + 2, Atom::U32(1)),
        (field + 2, Atom::U32(class)),
        (field + 2, Atom::U32(u32::MAX)),
        (field + 3, Atom::U8(3)),
        (decl + 1, Atom::U32(0)),
        (decl + 2, Atom::U32(owner.index())),
        (decl + 2, Atom::U32(fake.index())),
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
    let copy = run(Realm::restore(
        &Local,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();
    let read = run(compile(
        &Local,
        "a.read()",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    assert_eq!(run(copy.execute(&read)).unwrap(), Value::Number(42.0));
}

/// New and existing instances keep their own brands after restore.
/// A private field can reference a later allocation and form a cycle.
#[test]
fn captured_brands() {
    let policy = Policy::default();
    let setup = run(compile(
        &Local,
        "let make = seed => class {
             static #count = seed;
             #n = seed;
             #value;
             set(x) { this.#value = x }
             capture() { return () => this.#value }
             count() { return ++this.#n }
             static has(x) { this.#count++; return #value in x }
             static count() { return this.#count }
         }
         let A = make(2), B = make(3), a = new A, b = new B;
         let x = {self: a}, get = a.capture();
         a.set(x); b.set(123456789012345678901n);",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let check = run(compile(
        &Local,
        "let c = new A;
         get() === x && get().self === a && b.capture()() === 123456789012345678901n &&
         A.has(a) && A.has(c) && !A.has(b) && A.count() === 5 && B.count() === 3 &&
         a.count() === 3 && b.count() === 4 && c.count() === 3",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        for limits in [Policy::default(), Policy::permissive()] {
            let original = Realm::new(&Local, &limits);
            run(original.execute(&setup)).unwrap();
            let mut output = Output::new(encoding);
            let checkpoint = original.snapshot(&mut output).unwrap();
            let copy = run(Realm::restore(
                &Local,
                &limits,
                &checkpoint,
                &mut output.input(),
            ))
            .unwrap();
            for realm in [&original, &copy] {
                assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
            }
            let mut left = Output::new(encoding);
            let mut right = Output::new(encoding);
            let a = original.snapshot(&mut left).unwrap();
            let b = copy.snapshot(&mut right).unwrap();
            assert_eq!(left.bytes(), right.bytes());
            for &resource in Resource::ALL {
                assert_eq!(a.budget().used(resource), b.budget().used(resource));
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
}
