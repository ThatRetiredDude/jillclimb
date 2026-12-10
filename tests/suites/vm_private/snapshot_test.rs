//! Linked private names and receiver state in idle realm snapshots.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::fmt::Write;
use std::pin::pin;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Atom, CompileOptions, Limit, Policy, Realm, Resource, SnapshotError, SnapshotReader,
    SnapshotRecordError, SnapshotWriter, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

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
        let error = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut bad.input(),
        ))
        .err()
        .unwrap();
        if index == field + 3 {
            // A method expects an object ID where the field has a value tag.
            assert!(matches!(
                error,
                SnapshotError::Record(SnapshotRecordError::FieldType)
            ));
        } else if (index == field + 2 && replacement != Atom::U32(0)) || index == decl + 2 {
            assert!(
                matches!(error, SnapshotError::Record(SnapshotRecordError::Reference)),
                "record atom {index} got {error:?}"
            );
        } else {
            assert!(
                matches!(error, SnapshotError::Invalid),
                "record atom {index} replaced with {replacement:?}"
            );
        }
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
    continued(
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
        "let c = new A;
         get() === x && get().self === a && b.capture()() === 123456789012345678901n &&
         A.has(a) && A.has(c) && !A.has(b) && A.count() === 5 && B.count() === 3 &&
         a.count() === 3 && b.count() === 4 && c.count() === 3",
        0,
    );
}

/// Fresh fields in a large class fit a finite budget. An already interned
/// spelling remains distinct, including after both snapshot encodings.
#[test]
fn large_private_class() {
    let mut source = String::from("let spelling = '#middle'; class C { static #first = 11;");
    for i in 0..1500 {
        write!(source, "#field{i};").unwrap();
    }
    source.push_str(
        "static #middle = 13; static #last = 17;
                     static sum() { return this.#first + this.#middle + this.#last }
                     } C.sum()",
    );
    let options = CompileOptions::default();
    let policy = Policy::default();
    let setup = run(pin!(compile(&Local, &source, options, &policy))).unwrap();
    let read = run(pin!(compile(&Local, "C.sum()", options, &policy))).unwrap();
    for mut limits in [policy, Policy::permissive()] {
        limits.set(Resource::Fuel, Limit::Finite(1_000_000));
        let realm = Realm::new(&Local, &limits);
        assert_eq!(
            run(pin!(realm.execute(&setup))).unwrap(),
            Value::Number(41.0)
        );
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut output = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut output).unwrap();
            let copy = run(pin!(Realm::restore(
                &Local,
                &limits,
                &checkpoint,
                &mut output.input()
            )))
            .unwrap();
            assert_eq!(run(pin!(copy.execute(&read))).unwrap(), Value::Number(41.0));
        }
    }
}

/// Shared methods, private accessor pairs and super homes survive a
/// queued job, including a derived class that stamps its own constructor.
#[test]
fn shared_methods() {
    continued(
        "class Base { get base(){return 2} static get base(){return 5} }
         let make = seed => class extends Base {
             static #n=seed;
             static get #x(){return this.#n}
             static set #x(v){this.#n=v}
             static #inc(){return super.base + ++this.#x}
             static next(){return this.#inc()}
             #v=seed;
             set #a(v){this.#v=v}
             #m(){return super.base + this.#a}
             get #a(){return this.#v}
             capture(){return this.#m}
             bump(){this.#a++}
             has(o){return #m in o}
         }
         let A=make(3), B=make(4), a=new A, b=new B, m=a.capture();
         class Substitute { constructor(o){return o} }
         class Stamp extends Substitute {
             #self(){return this}
             static ok(o){return o.#self()===o}
         }
         new Stamp(Stamp);
         Promise.resolve().then(()=>a.bump())",
        "let c=new A, duplicate=false;
         try {new Stamp(Stamp)} catch(e){duplicate=e.name==='TypeError'}
         Stamp.ok(Stamp) && duplicate && a.has(c) && !b.has(c) &&
         m===a.capture() && m===c.capture() && m!==b.capture() &&
         m.call(a)===6 && m.call(c)===5 && A.next()===9 && B.next()===10",
        1,
    );
}

/// A throwing field initializer leaves earlier fields and all private methods
/// on the proxy itself. Revocation and restore cannot transfer them to its target.
#[test]
fn partial_stamp_on_revoked_proxy() {
    continued(
        "let target = {}, pair = Proxy.revocable(target, {}), proxy = pair.proxy;
         let calls = 0, token = {}, thrown;
         class Substitute { constructor(o) { return o } }
         class Stamp extends Substitute {
             #seed = ++calls;
             #missing = this.#stop();
             #stop() { throw token }
             get #read() { return this.#seed }
             set #write(n) { this.#seed = n }
             static test(o) {
                 let failures = 0;
                 try { o.#write } catch(e) { if (e instanceof TypeError) failures++ }
                 try { o.#read = 0 } catch(e) { if (e instanceof TypeError) failures++ }
                 o.#write = o.#read + 9;
                 return failures === 2 && o.#read === 10 &&
                        (#stop in o) && !(#missing in o) && !(#seed in target);
             }
         }
         try { new Stamp(proxy) } catch(e) { thrown = e }
         pair.revoke()",
        "let duplicate = false, revoked = false;
         try { new Stamp(proxy) } catch(e) { duplicate = e instanceof TypeError }
         try { proxy.x } catch(e) { revoked = e instanceof TypeError }
         thrown === token && calls === 1 && duplicate && revoked && Stamp.test(proxy)",
        0,
    );
}

fn continued(setup: &str, check: &str, jobs: usize) {
    let options = CompileOptions::default();
    let policy = Policy::default();
    let setup = run(compile(&Local, setup, options, &policy)).unwrap();
    let check = run(compile(&Local, check, options, &policy)).unwrap();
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
                for _ in 0..jobs {
                    assert!(run(realm.run_next_job()).unwrap());
                }
                assert!(!run(realm.run_next_job()).unwrap());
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
            assert!(jillclimb_host::poll(restricted.execute(&check)).is_pending());
        }
    }
}

/// Closures with compatible captures still require the right method
/// role. A different class cannot lend its identity to an earlier class.
#[test]
fn wrong_method_roles() {
    let options = CompileOptions::default();
    let source = "class A {
        static #m(a,b){return a+b}
        static get #x(){return this.#m}
        static set #x(v){this.k=v}
        static test(){this.#x=1; return this.#x(this.k,2)}
    }
    class B { static #m(){} }
    A";
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let code = run(compile(&Local, source, options, &policy)).unwrap();
        let Value::Object(a) = run(realm.execute(&code)).unwrap() else {
            panic!()
        };
        let code = run(compile(&Local, "B", options, &policy)).unwrap();
        let Value::Object(b) = run(realm.execute(&code)).unwrap() else {
            panic!()
        };
        let mut out = Output::new(Encoding::Varint);
        let checkpoint = realm.snapshot(&mut out).unwrap();
        let mut atoms = Vec::new();
        let mut stream = out.input();
        while let Some(atom) = stream.read().unwrap() {
            atoms.push(atom);
        }
        let locate = |object, selector| {
            let mut entries = atoms.windows(4).enumerate().filter(|(_, group)| {
                matches!(group, [Atom::U8(15), Atom::U32(owner), Atom::U32(_), Atom::U8(role)]
                    if *owner == object && *role == selector)
            });
            let (at, _) = entries.next().unwrap();
            assert!(entries.next().is_none());
            at
        };
        let method = locate(a.index(), 1);
        let pair = locate(a.index(), 2);
        let foreign = locate(b.index(), 1);
        assert_eq!(atoms[pair + 4], Atom::U8(1));
        assert_eq!(atoms[pair + 6], Atom::U8(1));
        for (at, replacement) in [
            (method + 2, atoms[foreign + 2]),
            (pair + 2, atoms[foreign + 2]),
            (pair + 5, atoms[method + 4]),
            (pair + 7, atoms[method + 4]),
        ] {
            let mut bad = Output::new(Encoding::Fixed);
            for (i, &atom) in atoms.iter().enumerate() {
                bad.write(if i == at { replacement } else { atom }).unwrap();
            }
            assert!(matches!(
                run(Realm::restore(
                    &Local,
                    &policy,
                    &checkpoint,
                    &mut bad.input()
                )),
                Err(SnapshotError::Record(SnapshotRecordError::Reference))
            ));
        }
        let copy = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut out.input(),
        ))
        .unwrap();
        let code = run(compile(&Local, "A.test()", options, &policy)).unwrap();
        assert_eq!(run(copy.execute(&code)).unwrap(), Value::Number(3.0));
    }
}
