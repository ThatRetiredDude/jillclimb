#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{CompileOptions, Policy, Realm, Value, compile};

fn expect(source: &str) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy))
        .unwrap_or_else(|error| panic!("{source}: {error}"));
    for _ in 0..2 {
        let realm = Realm::new(&Local, &policy);
        let value =
            run(realm.execute(&program)).unwrap_or_else(|error| panic!("{source}: {error}"));
        assert_eq!(value, Value::Boolean(true), "{source}");
    }
}

/// Both kinds of method retain the immutable inner class binding across
/// writes to the outer variable, with independent values in each realm.
#[test]
fn class_capture() {
    expect(
        "
        class Counter {
            constructor(n) { this.n = n }
            step(d) { this.n += d; return Counter }
            static of(n) { return new Counter(n) }
        }
        let C = Counter;
        Counter = null;
        let x = C.of(7);
        x.step(4) === C && x.n === 11 && x.constructor === C
    ",
    );
}

/// A named class expression keeps its own name. A method cannot be used as
/// a constructor, and a constructor cannot be called as a method.
#[test]
fn class_entry() {
    expect(
        "
        let C = class Inner { f() { return Inner } };
        let x = new C();
        let n = 0;
        try { C() } catch (e) { if (e.name === 'TypeError') n++ }
        try { new x.f() } catch (e) { if (e.name === 'TypeError') n++ }
        n === 2 && x.f() === C && C.name === 'Inner'
    ",
    );
}

/// All computed names see the uninitialized inner binding. A failed class
/// expression leaves its containing binding untouched.
#[test]
fn class_keys() {
    expect(
        "
        let C = 42;
        let n = 0;
        try {
            C = class C { [++n]() {} static [C]() {} [++n]() {} };
        } catch(e) { if (e.name === 'ReferenceError') n += 10 }
        C === 42 && n === 11
    ",
    );
    expect(
        "
        let blocked = false;
        try { (class { static ['prototype']() {} }) }
        catch(e) { blocked = e.name === 'TypeError' }
        blocked
    ",
    );
}

/// Computed object and class methods keep the actual symbol key and name.
#[test]
fn computed_names() {
    expect(
        "
        let k = Symbol('f');
        let o = { [k](n) { return this === o && n === 3 } };
        class C { static [k]() { return this === C } }
        o[k].name === '[f]' && o[k](3) && C[k].name === '[f]' &&
        C[k]() && C[Symbol('f')] === undefined
    ",
    );
}
