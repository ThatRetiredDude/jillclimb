#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Realm, Value, compile};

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

/// Every computed key is evaluated once before any initializer. Static
/// fields and blocks then run in source order and can call later methods.
#[test]
fn static_order() {
    expect(
        "
        let n=0;
        class C {
            static [++n] = ++n;
            static { n += this[1] }
            static [++n] = this.later();
            [++n]() {}
            static later() { return n }
        }
        n === 8 && C[1] === 4 && C[2] === 8 && C.prototype[3].name === '3'
    ",
    );
    expect(
        "
        let k=Symbol();
        class C { static [k] = 9; static value; static seen = this.value === undefined }
        C[k] === 9 && C.seen
    ",
    );
}

/// Static initializers see the inner class binding, their own receiver
/// and an undefined new.target. Variables in separate blocks stay isolated.
#[test]
fn static_scope() {
    expect(
        "
        class C {
            static f = () => this === C && new.target === undefined;
            static anonymous = class {};
            static { var block = 3; this.get = () => block }
            static { var block = 7; this.next = () => block }
        }
        let Original = C; C = null;
        Original.f() && Original.f.name === 'f' && Original.anonymous.name === 'anonymous' &&
        Original.get() === 3 && Original.next() === 7 && typeof block === 'undefined'
    ",
    );
}

/// An abrupt key skips all initializers. An abrupt block skips later
/// initializers without suppressing earlier key effects.
#[test]
fn static_abrupt() {
    expect(
        "
        let n=0;
        try {
            class C {
                static a = ++n;
                static [C] = ++n;
            }
        } catch(e) { if (e.name === 'ReferenceError') n += 10 }
        n === 10
    ",
    );
    expect(
        "
        let n=0;
        try {
            class C {
                static [++n] = ++n;
                static { throw n }
                static [++n] = ++n;
            }
        } catch(e) { n += e }
        n === 6
    ",
    );
    expect(
        "
        let n = 0;
        try {
            class C { static ['prototype'] = ++n; static [++n] = ++n }
        } catch(e) { if(e.name === 'TypeError') n += 10 }
        n === 12
    ",
    );
}

/// Static fields replace methods even when the method appears later in
/// source. A failed initializer leaves earlier writes on an exposed class.
#[test]
fn static_publication() {
    expect(
        "
        let saved, error;
        try {
            class C {
                static x = 1;
                static x() {}
                static { saved = this; }
                static y = missing;
                static z = 3;
                static self() { return C; }
            }
        } catch(e) { error = e.name; }
        error === 'ReferenceError' && saved.self() === saved &&
            saved.x === 1 && saved.y === undefined && saved.z === undefined
    ",
    );
}

/// A nested static initializer creates a guest frame at each level
/// while the interpreter uses bounded native stack space.
#[test]
fn nested_static_fields() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = format!(
                "let c = {} null {}; let n=0; while (c) {{ n++; c=c.next; }} n===128",
                "class { static next = ".repeat(128),
                "; }".repeat(128)
            );
            expect(&source);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Anonymous field values take the key's name during creation, before
/// nested static code can inspect it. Named expressions keep their binding.
#[test]
fn inferred_field_names() {
    expect(
        "
        let k = Symbol('inner');
        let n = 0;
        class Outer {
            static [k] = class { static seen = this.name };
            static [++n] = (function() {});
            static [++n] = class Named {};
            static [++n] = (function Explicit() {});
            static [++n] = () => 4;
        }
        n === 4 && Outer[k].seen === '[inner]' && Outer[k].name === '[inner]' &&
        Outer[1].name === '1' && Outer[2].name === 'Named' &&
        Outer[3].name === 'Explicit' && Outer[4].name === '4' && Outer[4]() === 4
    ",
    );
}
