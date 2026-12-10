//! Retained super references through the public compilation and execution APIs.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, Policy, Program, Realm, Value, compile, export_cache, import_cache,
};
use jillclimb_snapshot_examples::{Encoding, Output};

fn program(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|error| panic!("{source}: {error}"))
}

fn programs(source: &str) -> [Program<Vec<u8>>; 2] {
    let code = program(source);
    let cached = run(import_cache(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
        &mut export_cache(&code),
    ))
    .unwrap();
    [code, cached]
}

fn expect(source: &str) {
    let programs = programs(source);
    for policy in [Policy::default(), Policy::permissive()] {
        for code in &programs {
            let realm = Realm::new(&Local, &policy);
            let value =
                run(realm.execute(code)).unwrap_or_else(|error| panic!("{source}: {error}"));
            assert_eq!(value, Value::Boolean(true), "{source}");
        }
    }
}

fn expect_resumed(setup: &str, steps: [&str; 2]) {
    let steps = steps.map(program);
    for code in programs(setup) {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            for policy in [Policy::default(), Policy::permissive()] {
                let original = Realm::new(&Local, &policy);
                run(original.execute(&code)).unwrap();
                let mut resumed = None;
                for step in &steps {
                    let mut output = Output::new(encoding);
                    let checkpoint = resumed
                        .as_ref()
                        .unwrap_or(&original)
                        .snapshot(&mut output)
                        .unwrap();
                    let restored = run(Realm::restore(
                        &Local,
                        &policy,
                        &checkpoint,
                        &mut output.input(),
                    ))
                    .unwrap();
                    for realm in [&restored, &original] {
                        assert_eq!(run(realm.execute(step)).unwrap(), Value::Boolean(true));
                    }
                    resumed = Some(restored);
                }
            }
        }
    }
}

/// A copied method reads its home's current prototype. Calls, optional
/// calls and accessors all see the actual receiver.
#[test]
fn original_home() {
    expect(
        "
        let base = { get x() { return this.n }, f(d) { return this.n + d } };
        let home = { __proto__: base, n: 1,
            f() { return super.x + (super.f)(2) + super['f']?.(3) } };
        let copy = { __proto__: null, n: 7, f: home.f };
        let result = copy.f();
        Object.setPrototypeOf(home, {x:1, f() { return 2 }});
        result === 26 && copy.f() === 5
    ",
    );
    expect(
        "
        'use strict';
        let o = { __proto__: { get x() { return this } }, f() { return super.x } };
        let f = o.f;
        f() === undefined && f.call(null) === null && f.call(3) === 3
    ",
    );
}

/// Computed keys evaluate before capturing the base, but conversion can
/// run guest code after capture. A compound write reuses the original key.
#[test]
fn computed_order() {
    expect(
        "
        let events = 0, old = {};
        let next = {
            get x() { events = events*10+3; return this.y },
            set x(v) { events = events*10+5; this.y = v }
        };
        let key = {toString(){
            events = events*10+2;
            Object.setPrototypeOf(o, old);
            return 'x';
        }};
        let o = { __proto__: old, y: 4, f() {
            return super[(events = 1, Object.setPrototypeOf(o,next), key)]
                += (events = events*10+4, 5)
        }};
        o.f() === 9 && o.y === 9 && events === 12345
    ",
    );
    expect(
        "
        let log = 0;
        let old = { set x(v) { log = log*10 + v } };
        let key = { toString() { log = log*10 + 3; return 'x' } };
        let o = { __proto__: old, f() {
            return super[(log=1,key)] = (log=12, Object.setPrototypeOf(o, null), 4)
        }};
        o.f() === 4 && log === 1234
    ",
    );
}

/// An unbound receiver throws before the super key expression. A captured
/// update after binding converts the key just once, for both read and write.
#[test]
fn delayed_receiver() {
    expect(
        "
        let log = '';
        const key = { toString() { log += 'k'; return 'x' } };
        class Base {
            get x() { return 41 }
            set x(v) { this.y = v }
        }
        class Derived extends Base {
            constructor(update = () => super[(log += 'u', key)]++) {
                try { delete super[(log += 'd', key)] }
                catch (e) { if (e.name === 'ReferenceError') log += 'r' }
                return { update, bind: () => super() }
            }
        }
        const actions = new Derived();
        try { actions.update() }
        catch (e) { if (e.name === 'ReferenceError') log += 'r' }
        const receiver = actions.bind();
        actions.update() === 41 && receiver.y === 42 && log === 'rruk'
    ",
    );
}

/// Both encodings retain the callee of an escaped arrow and its original
/// home. Only the restored realm observes a subsequent prototype change.
#[test]
fn retained_methods() {
    let setup = program(
        "
        let base = { x: 3 };
        let home = {__proto__:base, f() { return () => super.x + this.y }};
        let receiver = {y:4, f:home.f};
        let next = receiver.f();
        delete home.f;
        next()
    ",
    );
    let read = program("next()");
    let modify = program("Object.setPrototypeOf(home,{ x: 20 }); next()");
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let policy = Policy::default();
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&setup)).unwrap(), Value::Number(7.0));
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        assert_eq!(run(restored.execute(&read)).unwrap(), Value::Number(7.0));
        assert_eq!(run(restored.execute(&modify)).unwrap(), Value::Number(24.0));
        assert_eq!(run(realm.execute(&read)).unwrap(), Value::Number(7.0));
    }
}

/// A null base throws before key conversion. A simple assignment still
/// evaluates its RHS, and deleting a super reference throws without a read.
#[test]
fn null_base() {
    expect(
        "
        let n = 0, done = 0, key = {toString(){throw 1}};
        let o = { __proto__: null, f() {
            try { super[(n++, key)] } catch(e) { if(e.name === 'TypeError') done++ }
            try { super[(n++, key)] = n++ } catch(e) { if(e.name === 'TypeError') done++ }
            try { super[(n++, key)] += n++ } catch(e) { if(e.name === 'TypeError') done++ }
            try { delete (super[(n++, key)]) } catch(e) { if(e.name === 'ReferenceError') done++ }
        }};
        o.f(); done === 4 && n === 5
    ",
    );
    expect(
        "
        let n=0, key={toString(){n++; return 'x'}};
        let o={ __proto__: {x: 1}, f(){
            try { delete super[key] } catch(e){ return e.name==='ReferenceError' }
        }};
        o.f() && n === 0 && o.x === 1
    ",
    );
}

/// A data write changes the receiver. A rejected write throws only for
/// strict references, and a setter on the receiver does not intercept it.
#[test]
fn own_writes() {
    expect(
        "
        let parent = {x: 2};
        let o = { __proto__: parent, x: 9,
            write(n) { return super.x=n },
            checked(n) { 'use strict'; return super.x=n }
        };
        let other = {set x(n) {throw 1}};
        let failed = false;
        try { o.checked.call(other, 7) }
        catch(e) { failed = e.name==='TypeError' }
        failed && o.write.call(other, 8)===8 && o.write(4)===4 && o.x===4 && parent.x===2
    ",
    );
}

/// Symbol keys, updates, short-circuiting and destructuring keep the
/// captured receiver intact through nested continuations.
#[test]
fn assignments() {
    expect(
        "
        let k = Symbol(), n = 0;
        let parent = { get [k]() { return this.v }, set [k](x) { this.v = x } };
        let o = { __proto__:parent, v: 7n, f() {
            let a = super[k]++, b = ++super[k];
            super[k] ||= ++n;
            super[k] ??= ++n;
            super[k] &&= 12;
            let c = this.v;
            ({x:super[k] = 30} = {});
            let d = this.v;
            [super[k]] = [40];
            return a===7n && b===9n && c===12 && d===30 && this.v===40
        }};
        o.f() && n===0
    ",
    );
}

/// A null superclass and a superclass with a null prototype give the
/// instance prototypes the same parent. Only the latter inherits the
/// superclass constructor, even after restore and prototype replacement.
#[test]
fn null_superclass_and_null_prototype() {
    expect_resumed(
        "function Base() { this.target = new.target }
         Base.prototype = null;
         class Child extends Base {}
         class Empty extends null {}
         let parent = Object.getPrototypeOf;",
        [
            "Base.prototype = { value: 23 };
             class Later extends Base { read(){ return super.value } }
             parent(Empty) === Function.prototype && parent(Child) === Base &&
             parent(Empty.prototype) === null && parent(Child.prototype) === null &&
             parent(Later) === Base && parent(Later.prototype) === Base.prototype",
            "let child = new Child, later = new Later, rejected = false;
             try { new Empty } catch (e) { rejected = e instanceof TypeError }
             rejected && parent(child) === Child.prototype && child.target === Child &&
             child.value === undefined && later.target === Later && later.read() === 23",
        ],
    );
}

/// A constructor, instance field and method use the instance prototype
/// as home. Static methods instead use the constructor object.
#[test]
fn class_homes() {
    expect(
        "
        class C {
            x = super.v;
            constructor() { this.y = super.v + 1 }
            f() { return super.v + this.y }
            static f() { return super.v }
        }
        Object.setPrototypeOf(C.prototype, { v: 3 });
        Object.setPrototypeOf(C, { v: 9 });
        let c = new C();
        c.x===3 && c.f()===7 && C.f()===9
    ",
    );
}

/// Escaped arrows share a derived constructor's binding before and after
/// restore. A repeated super call constructs the base but cannot replace
/// the receiver or initialize its private field twice.
#[test]
fn retained_derived_receiver() {
    let setup = "
        let bases = 0, fields = 0;
        class Base {
            constructor() { this.target = new.target; ++bases }
        }
        class Derived extends Base {
            #value = ++fields;
            constructor(get = () => this) {
                return { get, bind: () => super(), read: () => this.#value }
            }
        }
        class Child extends Derived {}
        const handles = new Child();
    ";
    let bind = "
        let absent = false;
        try { handles.get() } catch (e) { absent = e instanceof ReferenceError }
        const receiver = handles.bind();
        absent && receiver.target === Child && receiver instanceof Child &&
            receiver === handles.get() && handles.read() === 1 && bases === 1
    ";
    let repeat = "
        let duplicate = false;
        try { handles.bind() } catch (e) { duplicate = e instanceof ReferenceError }
        duplicate && receiver === handles.get() && handles.read() === 1 &&
            bases === 2 && fields === 1
    ";
    expect_resumed(setup, [bind, repeat]);
}

/// A super target captures the home's prototype after evaluating its key.
/// The default may then suspend before key conversion and the setter call.
#[test]
fn suspended_super_target() {
    let setup = "
        const receiver = {}, symbol = Symbol();
        let keyName = 'early', trace = '';
        const key = { [Symbol.toPrimitive](hint) { trace += hint; return keyName } };
        const home = { __proto__: null,
            *assign() { [super[yield 1] = yield 2] = [undefined] }
        };
        const g = home.assign.call(receiver);
        const first = g.next();
    ";
    let capture = "
        Object.setPrototypeOf(home, { set [symbol](v) { trace += '!'; this.value = v } });
        const second = g.next(key);
        first.value === 1 && !first.done && second.value === 2 && !second.done && trace === ''
    ";
    let write = "
        Object.setPrototypeOf(home, null);
        keyName = symbol;
        g.next(7).done && trace === 'string!' && receiver.value === 7
    ";
    expect_resumed(setup, [capture, write]);
}

/// A private target retains its object and class identity. A brand installed
/// while the default is suspended participates in the eventual write.
#[test]
fn suspended_private_target() {
    let setup = "
        class Base { constructor(object) { return object } }
        const make = () => class extends Base {
            #value = 0;
            static read(object) { return object.#value }
            static *assign() { ({ [yield 1]: target.#value = yield 2 } = {}) }
        };
        const A = make(), B = make(), original = new B({});
        let target = null;
        const g = A.assign();
        const first = g.next();
    ";
    let capture = "
        target = original;
        const second = g.next('field');
        first.value === 1 && !first.done && second.value === 2 && !second.done
    ";
    let write = "
        target = new A({});
        new A(original);
        g.next(7).done && A.read(original) === 7 && B.read(original) === 0 && A.read(target) === 0
    ";
    expect_resumed(setup, [capture, write]);
}

/// Prototype hooks cannot observe the internal field list. An abrupt static
/// block skips later initializers and leaves the assignment untouched.
#[test]
fn class_initializer_isolation() {
    expect(
        "let log='', prior=1;
         for (let key of ['next','tail','value']) {
             Object.defineProperty(Object.prototype,key,{
                 __proto__: null, get(){throw 3}, set(){throw 4}
             });
         }
         try {
             prior = class {
                 static x = 5;
                 static { log+=this.x; throw 2 }
                 static y = (log+='bad');
             };
         } catch(e) { log+=e }
         log==='52' && prior===1",
    );
}
