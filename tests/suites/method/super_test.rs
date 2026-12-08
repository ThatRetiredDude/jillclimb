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

/// Computed keys run once before static initialization. Both generated halves
/// use the visible name, while every repeated element has its own private slot.
#[test]
fn auto_accessor_order() {
    expect(
        "let log='', key=Symbol('n');
         class C {
             static accessor empty;
             static accessor state=(log+='s', 10);
             static { log+='b'; C.state++; }
             accessor [(log+='k',key)] = () => 3;
             accessor x=(log+='i',1);
             accessor x=(log+='j',2);
             accessor #read=()=>this.x;
             f() { return this.#read.name+':'+this.#read() }
         }
         let first=new C, second=new C;
         let pair=Object.getOwnPropertyDescriptor(C.prototype, key);
         log==='ksbijij' && C.empty===undefined && C.state===11 &&
         first[key].name==='[n]' && second.f()==='#read:2' &&
         pair.get.name==='get [n]' && pair.set.name==='set [n]' &&
         pair.get.length===0 && pair.set.length===1 && pair.configurable &&
         !pair.enumerable && !('value' in pair) && Reflect.ownKeys(first).length===0",
    );
}

/// Detached generated accessors retain strict receiver checks and cannot
/// reveal the private spelling, even after their public names change.
#[test]
fn auto_accessor_receivers() {
    expect(
        "class C { accessor n=42; }
         let c=new C, {get, set}=Object.getOwnPropertyDescriptor(C.prototype,'n');
         let failed=0;
         try { get.call(new Proxy(c, {})) } catch(e) { if (e instanceof TypeError) failed++; }
         try { set.call(Object.create(c), 1) } catch(e) { if (e instanceof TypeError) failed++; }
         try { get.call(null) } catch(e) { if (e instanceof TypeError) failed++; }
         try { new set() } catch(e) { if (e instanceof TypeError) failed++; }
         Object.freeze(c);
         let source=get.toString();
         Object.defineProperty(get,'name',{get(){throw 9}});
         failed===4 && get.call(c)===42 && set.call(c,11)===undefined &&
         c.n===11 && source.includes('[native code]') && get.toString()===source &&
         C.toString()==='class C { accessor n=42; }'",
    );
}

/// Both codecs preserve inherited accessors, private brands, super receivers
/// and the separation between repeated evaluations of the same class body.
#[test]
fn auto_accessor_homes_after_restore() {
    let setup = "
        class Base { accessor n=2; }
        let make=seed=>class extends Base {
            static accessor #total=0;
            accessor #offset=seed;
            accessor n=super.n+this.#offset;
            step() { super.n++; this.#offset++; return super.n+this.#offset; }
            static count(x) { return #offset in x ? ++this.#total : -1; }
        };
        let A=make(3), B=make(7), a=new A, b=new B;
        let get=Object.getOwnPropertyDescriptor(A.prototype,'n').get;
    ";
    expect_resumed(
        setup,
        [
            "a.n===5 && b.n===9 && a.step()===7 && get.call(a)===5 &&
         A.count(b)===-1 && A.count(a)===1 && B.count(b)===1",
            "let rejected=false;
         try { get.call(b) } catch(e) { rejected=e instanceof TypeError; }
         a.n=13;
         rejected && get.call(a)===13 && b.n===9 && a.step()===9 &&
         (new A).n===5 && A.count(a)===2 && B.count(a)===-1",
        ],
    );
}

/// References and keys are evaluated before reverse application. The inner
/// binding, static fields and extra initializers all use the final class.
#[test]
fn class_decorator_order() {
    expect(
        "let log='', original;
         let d={
             get replace() {
                 log+='g';
                 return function(C, ctx) {
                     if (this!==d || ctx.name!=='C' || ctx.kind!=='class') throw 1;
                     original=C;
                     log+='r';
                     ctx.addInitializer(function(){ log+='z'; this.count++; });
                     return class Wrapped extends C {};
                 }
             },
             factory(n) {
                 log+='f';
                 return function(C, ctx) {
                     'use strict';
                     if(this!==undefined || n!==3 || ctx.name!=='C') throw 2;
                     log+='d';
                     ctx.addInitializer(function(){ log+='x'; this.count+=n; });
                     ctx.addInitializer(function(){ if (arguments.length!==0) throw 3; log+='y'; });
                 }
             }
         };
         @d.replace @d.factory(3) class C extends (log+='h', Object) {
             constructor() { super() }
             [(log+='k','read')]() { return C }
             static name() { throw 4 }
             static count=(log+='s', 1);
             static { if (this!==C) throw 5; log+='b'; }
         }
         log==='gfhkdrsbxyz' && C!==original && C.count===5 &&
         !Object.hasOwn(original, 'count') && (new C).read()===C",
    );
}

/// A private reference, a parenthesized property and a value-producing
/// comma expression have distinct receivers and share the inferred key.
#[test]
fn class_decorator_references() {
    expect(
        "let key=Symbol('q'), log='';
         class Outer {
             static #dec(C, ctx) {
                 log += this===Outer && ctx.name===key ? 'a' : '-';
             }
             static make() {
                 let d={ m(C, ctx) { log+=this===d?'b':this===undefined?'c':'-'; } };
                 return { [key]: @Outer.#dec @(d['m']) @(0, d.m) class {} };
             }
         }
         let o=Outer.make(); log==='cba' && o[key].name==='[q]'",
    );
    expect(
        "let expected;
         function dec(C, ctx) {
             'use strict';
             if(this!==expected || ctx.name!=='Bound') throw 1;
             return C;
         }
         let Bound={dec}; expected=Bound;
         let C = @Bound.dec class Bound {};
         C.name==='Bound' && C.toString()==='@Bound.dec class Bound {}'",
    );
}

/// Invalid callbacks and replacements throw, and saved registration
/// methods expire separately even on abrupt completion.
#[test]
fn class_decorator_lifetime() {
    expect(
        "let saved, log='';
         function before(C, ctx) {
             try { saved(()=>{}) } catch (e) { if(e instanceof TypeError) log+='b' }
             saved=ctx.addInitializer;
             if (saved.name!=='addInitializer' || saved.length!==1) throw 1;
             saved(()=>{log+='!'});
             throw 7;
         }
         function after(C, ctx) {
             saved=ctx.addInitializer;
             try { saved(3) } catch (e) { if(e instanceof TypeError) log+='a' }
         }
         try { @before @after class X { static { log+='!' } } } catch(e) { log+=e }
         try { saved(()=>{}) } catch(e) { if(e instanceof TypeError) log+='c' }
         try { @(()=>null) class Y {} } catch(e) { if(e instanceof TypeError) log+='n' }
         try { @(0) class Z {} } catch(e) { if(e instanceof TypeError) log+='t' }
         log==='ab7cnt'",
    );
}

/// Prototype hooks cannot observe the internal initializer list. A failing
/// initializer stops later callbacks and does not complete the declaration.
#[test]
fn class_initializer_isolation() {
    expect(
        "let log='', prior=1, saved;
         for (let key of ['next','tail','value']) {
             Object.defineProperty(Object.prototype,key,{
                 __proto__: null, get(){throw 3}, set(){throw 4}
             });
         }
         function dec(C,ctx) {
             saved=ctx.addInitializer;
             saved(function(){ log+=this.x; throw 2 });
             saved(function(){ log+='bad' });
         }
         try { prior = @dec class { static x=5 }; } catch(e) { log+=e }
         try { saved(()=>{}) } catch(e) { if (e instanceof TypeError) log+='x' }
         log==='52x' && prior===1",
    );
}

/// Suspended evaluation preserves the captured receiver, then both codecs
/// restore the replacement class and the expired registration method.
#[test]
fn class_decorators_after_restore() {
    expect_resumed(
        "let saved, C, log='';
         let d={ m(original, ctx) {
             if (this!==d) throw 1;
             saved=ctx.addInitializer;
             saved(function(){this.y=this.x+1; log+='i'});
             return class R extends original {};
         }};
         function* f() {
             return @d.m @(yield 1) class N {
                 static x=4; accessor value=7; read(){return N}
             };
         }
         let g=f(), result=g.next();",
        [
            "d.m=null; C=g.next(()=>{log+='d'}).value;
             result.value===1 && !result.done && log==='di' && C.y===5",
            "let bad=false; try { saved(()=>{}) } catch(e) {bad=e instanceof TypeError}
             let obj=new C; bad && obj.value===7 && obj.read()===C && g.next().done",
        ],
    );
}
