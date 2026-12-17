#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_bytecode::{FunctionId, FunctionKind, Instruction};
use jillclimb_host::{Local, run};

fn expect(source: &str) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy))
        .unwrap_or_else(|e| panic!("{source}: {e}"));
    for policy in [policy, Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let value = run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source}: {e}"));
        assert_eq!(value, Value::Boolean(true), "{source}");
    }
}

/// A minimal one-field class fits the syntax-sized work stack and retains
/// a strict initializer in a separate region even without an expression.
#[test]
fn minimal_class() {
    for (source, kind) in [
        ("class C {a}", FunctionKind::DefaultBase),
        ("class C {a=0}", FunctionKind::DefaultBase),
        ("class C {0}", FunctionKind::DefaultBase),
        ("class C {[0]}", FunctionKind::DefaultBase),
        ("class C { constructor(){} a }", FunctionKind::Class),
    ] {
        let policy = Policy::default();
        let p = run(compile(&Local, source, CompileOptions::default(), &policy))
            .unwrap_or_else(|e| panic!("{source}: {e}"));
        let class = p.function(FunctionId(0)).unwrap();
        assert_eq!(class.kind, kind);
        assert!(matches!(
            p.instruction(class.entry),
            Some(Instruction::RunField { index: 0 })
        ));
        let initializer = p.function(FunctionId(1)).unwrap();
        assert_eq!(initializer.kind, FunctionKind::Initializer);
        assert!(initializer.strict);
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&p)).unwrap(), Value::Undefined);
    }
}

/// A base constructor runs each instance initializer before binding
/// parameters. Field closures capture neither parameters nor new.target.
#[test]
fn construction_order() {
    expect(
        "
        let n=1;
        class C {
            x=++n;
            self=()=>this;
            outer=()=>n;
            newTarget=()=>new.target;
            constructor(n=this.x + 10) { this.p=n; this.target=new.target }
            y=this.x + 1;
        }
        let a=new C; let b=new C(42);
        a.x===2 && a.y===3 && a.p===12 && a.target===C && a.newTarget()===undefined &&
        a.self()===a && b.self()===b && a.outer()===3 && b.outer()===3 && b.p===42
    ",
    );
}

/// Keys run once at class definition. Static fields can construct instances
/// using all fields, including those following them in source order.
#[test]
fn computed_keys() {
    expect(
        "
        let n=0, k=Symbol('key');
        class C {
            [++n] = ++n;
            static [++n] = new C;
            [k] = () => C;
            [++n] = ++n;
        }
        let x=C[2], y=new C;
        x[1]===4 && x[3]===5 && y[1]===6 && y[3]===7 &&
        x[k].name==='[key]' && x[k]()===C && x[k]!==y[k]
    ",
    );
    expect(
        "
        function make(k){return class { [k] = k }}
        let A=make('a'), B=make('b'); let x=new A, y=new B;
        x.a==='a' && x.b===undefined && y.b==='b' && y.a===undefined
    ",
    );
}

/// Field definitions bypass inherited setters and do not collapse repeated
/// keys. A throw preserves earlier writes and skips constructor parameters.
#[test]
fn abrupt_instance() {
    expect(
        "
        let n=0, saved, caught=false;
        class C {
            set x(v) { n=100 }
            x=(saved=this,++n);
            x=++n;
            empty;
            y=missing;
            z=++n;
            constructor(t=++n){}
        }
        try { new C() } catch(e) { caught = e.name === 'ReferenceError' }
        caught && saved.x===2 && ('empty' in saved) && !('y' in saved) && n===2
    ",
    );
}

/// An uncreatable own field throws after the initializer's effects.
/// A replacement constructor result does not inherit the original fields.
#[test]
fn field_receiver() {
    expect(
        "let seen=0, saved, caught;
        class C {
            x=(saved=this, ++seen);
            y=(Object.preventExtensions(this), ++seen);
            z=++seen;
            constructor(p=++seen){}
        }
        try { new C } catch (e) { caught=e.name }
        caught==='TypeError' && seen===2 && saved.x===1 && !('y' in saved)",
    );
    expect(
        "let saved;
        class C {
            x=(saved=this, 17);
            constructor(p=this.x){return {y:p}}
        }
        let other=new C;
        saved.x===17 && other.y===17 && !('x' in other)",
    );
}

/// An initializer consumes a guest frame. A quota fault cannot enter a
/// guest catch, including in an otherwise unrestricted realm.
#[test]
fn initializer_frames() {
    let source = "class C { x=42 } try { new C().x } catch (e) { 1 }";
    let compiled = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Frames, Limit::Finite(2));
        let realm = Realm::new(&Local, &policy);
        assert!(matches!(
            run(realm.execute(&compiled)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
        ));
        policy.set(Resource::Frames, Limit::Finite(3));
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&compiled)).unwrap(), Value::Number(42.0));
    }
}

/// Recursive construction uses guest frames and preserves each suspended
/// field's receiver on a bounded native stack.
#[test]
fn nested_instances() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            expect(
                "let n=0;
             class C { x=++n; next=n<128 ? new C : null; }
             let c=new C, i=1;
             while (c!==null) { if(c.x!==i)throw i; i++; c=c.next; }
             n===128 && i===129",
            )
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Distinct evaluations of an anonymous class never share private brands.
/// Neither a string nor the same property on the prototype grants access.
#[test]
fn separate_private_brands() {
    expect(
        r"let make=key=>class {
            #\u0078=key;
            ['#x']='public';
            static has(o){return #x in o}
            read(o=this){return o.#x}
            increment(){return ++this.#x}
        };
        let A=make(1), B=make(10), a=new A, b=new B;
        let wrong=0;
        try { a.read(b) } catch(e){ if(e.name==='TypeError') wrong++ }
        try { A.has(1) } catch(e){ if(e.name==='TypeError') wrong++ }
        wrong===2 && a.increment()===2 && a.read()===2 && b.read()===10 &&
          A.has(a) && !A.has(b) && B.has(b) && !B.has(a) &&
          !A.has(Object.create(a)) && !A.has({'#x':1}) && a['#x']==='public'",
    );
}

/// Private static fields are absent until their initializer completes.
/// Inferred private names include the hash and exist before class static code.
#[test]
fn static_private_order() {
    expect(
        r"class C {
            static before = #empty in this;
            static #empty;
            static #self = #self in this;
            static #Inner = class { static seen=this.name };
            #\u{1d49c}=()=>this;
            name(){return this.#\u{1d49c}.name}
            static check(){return !this.before && this.#empty===undefined &&
                (#empty in this) && !this.#self && this.#Inner.seen==='#Inner' }
        }
        C.check() && (new C).name()==='#\u{1d49c}' && !('#empty' in C)",
    );
}

/// A nested class can capture an outer brand, and a private declaration in
/// a nested class shadows that brand from the first computed key onward.
#[test]
fn nested_private_scopes() {
    expect(
        r"class Outer {
            #x=12;
            capture(){return class { read=o=>o.#x }}
            shadow(){return class {
                [#x in this ? 'outer':'inner']=1;
                #x=23;
                read(){return this.#x}
            }}
        }
        let o=new Outer, A=o.capture(), B=o.shadow(), b=new B;
        (new A).read(o)===12 && b.inner===1 && b.read()===23",
    );
}

/// A failed field initializer leaves only earlier private elements present.
/// Ordinary non-extensibility does not block the addition of private elements.
#[test]
fn partial_private_instance() {
    expect(
        r"let saved, caught=false;
        class C {
            #x=(saved=this, Object.preventExtensions(this), 1);
            #y=this.#later;
            #later=3;
            static check(o){return (#x in o) && o.#x===1 && !(#y in o) && !(#later in o)}
        }
        try { new C } catch(e){ caught=e.name==='TypeError' }
        caught && C.check(saved) && !('#x' in saved)",
    );
}

/// Both inheritance links and the constructor backlink are installed before
/// methods and static fields run. Null heritage only removes the instance link.
#[test]
fn inheritance_links() {
    expect(
        "
        class A {}
        class B extends A {
            static ok = Object.getPrototypeOf(this) === A &&
                Object.getPrototypeOf(this.prototype) === A.prototype &&
                this.prototype.constructor === this;
        }
        const N = class extends null { constructor() { return {} } };
        let k = Symbol('sym'), holder = { [k]: class extends B { static first = this.name } };
        let c = Object.getOwnPropertyDescriptor(B, 'prototype');
        B.ok && !c.writable && !c.enumerable && !c.configurable &&
        Object.getPrototypeOf(N) === Function.prototype &&
        Object.getPrototypeOf(N.prototype) === null && N.name === 'N' &&
        holder[k].first === '[sym]' && Object.getPrototypeOf(holder[k]) === B
    ",
    );
}

/// A constructor's prototype getter runs once before computed member names.
/// A non-constructor is rejected without observing its prototype.
#[test]
fn heritage_lookup() {
    expect(
        "
        let log='', proto={};
        let Parent = (function(){}).bind(null);
        Object.defineProperty(Parent, 'prototype', {
            get(){ log+='p'; return proto }
        });
        class C extends (log+='h', Parent) {
            [log+='k'](){}
            static done=(log+='f');
        }
        let bad=()=>{}, error=false;
        Object.defineProperty(bad, 'prototype', {get(){log+='!'}});
        try { class D extends bad {[log+='!'](){}} }
        catch(e) {error=e.name==='TypeError'}
        error && C.done==='hpkf' && log==='hpkf' &&
        Object.getPrototypeOf(C.prototype)===proto
    ",
    );
    expect(
        "
        let hits=0, ok=0, token={};
        function Parent(){}
        Parent.prototype=42;
        try { class D extends Parent { [++hits](){} } }
        catch(e) { if (e.name==='TypeError') ok++ }
        let getter=Parent.bind(null);
        Object.defineProperty(getter,'prototype',{get(){throw token}});
        try { class D extends getter { [++hits](){} } }
        catch(e) { if (e===token) ok++ }
        try { let C=class C extends C { [++hits](){} }; }
        catch(e) { if (e.name==='ReferenceError') ok++ }
        ok===3 && hits===0
    ",
    );
}

/// Heritage sees the outer private environment and the new class binding.
/// Closures created there retain both even when the class shadows a private name.
#[test]
fn heritage_private_scope() {
    expect(
        "
        class Outer {
            #x=1;
            make() {
                let capture;
                class Inner extends (capture=()=>[Inner, this.#x], Object) {
                    static #x=2;
                    static ok=capture()[0]===Inner && capture()[1]===1 && this.#x===2;
                }
                return Inner.ok;
            }
        }
        (new Outer).make()
    ",
    );
}

/// Default forwarding and explicit super retain the original new.target.
/// Derived fields run after base initialization and before super returns.
#[test]
fn derived_initialization() {
    expect(
        "
        let order='';
        class A {
            x=(order+='a');
            constructor(a,b){order+='b'; this.sum=a+b; this.target=new.target}
            get v(){return this.sum}
        }
        class B extends A {
            #x=(order+='d', super.v);
            read(){return this.#x}
        }
        class C extends B {
            constructor(v){order+='c'; let o=super(v,2); this.same=o===this; order+='f'}
            seen=(order+='e', this.read());
        }
        let c=new C(40);
        order==='cabdef' && c.target===C && c.same && c.seen===42 &&
        Object.getPrototypeOf(c)===C.prototype
    ",
    );
}

/// ECMA-262 §13.3.7.1 captures the superclass before evaluating arguments.
/// A change during a spread becomes visible on the next construction.
#[test]
fn capture_super_before_spread() {
    expect(
        "
        class A { constructor() { this.v = 1 } }
        class B { constructor() { this.v = 2 } }
        class D extends A {
            constructor() { super(...[Object.setPrototypeOf(D, B)]) }
        }
        new D().v === 1 && new D().v === 2
        ",
    );
}

/// The default derived constructor forwards its argument list directly.
/// An explicit rest and spread must observe the array iterator.
#[test]
fn default_forwarding_bypasses_iterator() {
    expect(
        "
        class A { constructor(v) { this.v = v } }
        class D extends A {}
        class E extends A { constructor(...args) { super(...args) } }
        const saved = Array.prototype[Symbol.iterator];
        Array.prototype[Symbol.iterator] = function() { throw 7 };
        const d = new D(42);
        let saw = false;
        try { new E(42) } catch (e) { saw = e === 7 }
        Array.prototype[Symbol.iterator] = saved;
        d.v === 42 && saw
        ",
    );
}

/// A derived arrow captures an initially absent receiver and a live
/// new.target. Super initializes the receiver without retargeting either arrow.
#[test]
fn derived_lexical_receiver_and_target() {
    expect(
        r#"
        class Base {
            constructor() { this.fromBase = () => new.target; }
        }
        class Child extends Base {
            constructor() {
                const self = () => this, target = () => new.target;
                let denied = false;
                try { self(); }
                catch (e) { denied = e instanceof ReferenceError; }
                if (!denied || target() !== Child) throw 1;
                super();
                this.self = self;
                this.target = target;
            }
        }
        function ordinary() {
            'use strict';
            return this === undefined && new.target === undefined;
        }
        const v = new Child();
        this === globalThis && ordinary() && v.self.call(null) === v &&
            v.target() === Child && v.fromBase() === Child;
        "#,
    );
}

/// A derived constructor can return an object before binding this.
/// Missing super and primitive returns have distinct completion errors.
#[test]
fn derived_return() {
    expect(
        "
        let hits=0, value={}, errors=0;
        class A extends null {
            x=++hits;
            constructor(v) {return v}
        }
        try {new A} catch(e) {if(e.name==='ReferenceError') errors++}
        try {new A(1)} catch(e) {if(e.name==='TypeError') errors++}
        try {new (class extends null {})} catch(e) {if(e.name==='TypeError') errors++}
        new A(value)===value && hits===0 && errors===3
    ",
    );
}

/// A failed initializer leaves the derived receiver bound. Repeating super
/// still constructs the base, then fails before initializing more fields.
#[test]
fn derived_abrupt_field() {
    expect(
        "
        let calls=0, log='', seen, error;
        class A { constructor(){calls++} }
        class C extends A {
            x=(log+='x');
            y=(()=>{log+='y'; throw 23})();
            z=(log+='z');
            constructor() {
                try {super()} catch(e) {if(e===23) seen=this}
                try {super()} catch(e) {error=e.name}
            }
        }
        let c=new C;
        seen===c && calls===2 && error==='ReferenceError' && log==='xy' &&
          c.x==='x' && !('y' in c) && !('z' in c)
    ",
    );
}

/// Deep derived field initialization uses guest frames. Its frame limit
/// also terminates an evaluation protected by a guest catch block.
#[test]
fn nested_derived_instances() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = "
                class A {constructor(n){this.n=n}}
                class B extends A {next=this.n>0 ? new B(this.n-1) : null}
                let i=127;
                try {
                    let item=new B(i);
                    while (item!==null) {
                        if(item.n!==i) throw i;
                        i--;
                        item=item.next;
                    }
                } catch(e) {i=0}
                i===-1";
            let program = run(compile(
                &Local,
                source,
                CompileOptions::default(),
                &Policy::default(),
            ))
            .unwrap();
            for mut policy in [Policy::default(), Policy::permissive()] {
                let realm = Realm::new(&Local, &policy);
                assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
                policy.set(Resource::Frames, Limit::Finite(16));
                let limited = Realm::new(&Local, &policy);
                assert!(matches!(
                    run(limited.execute(&program)),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                ));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A derived constructor defers reading new.target.prototype until its base
/// is invoked, and an explicit object return can omit that access entirely.
#[test]
fn derived_construction_defers_prototype_lookup() {
    expect(
        "
        let log = '', p = {};
        class Parent {
            constructor() { log += 'b'; this.target = new.target }
        }
        class Child extends Parent {
            x = (log += 'f', 3);
            constructor() { log += 'd'; super(); log += 'e' }
        }
        let target = Parent.bind(null);
        Reflect.defineProperty(target, 'prototype', {
            get() {
                if (this !== target) throw 1;
                log += 'p';
                return p;
            }
        });
        let child = Reflect.construct(Child, [], target);
        class Replacement extends Parent { constructor(){ return p } }
        Reflect.construct(Replacement, [], target) === p &&
            child.target === target && child.x === 3 &&
            Object.getPrototypeOf(child) === p && log === 'dpbfe'
    ",
    );
}

/// A static initializer and a closure created in a static block keep the
/// class as their home. Super reads use its most recent parent and receiver.
#[test]
fn static_super() {
    expect(
        "
        class A { static get v(){return this.n} static set v(n){this.n=n} }
        class C extends A {
            static n=40;
            static #p = super.v;
            static x = () => super.v;
            static {
                super.v += 1;
                this.y = () => super.v;
                this.p = this.#p;
            }
        }
        let before = C.x()===41 && C.y()===41;
        Object.setPrototypeOf(C, { get v(){return this.n+1} });
        before && C.p===40 && C.x()===42 && C.y()===42 && A.n===undefined
    ",
    );
    expect(
        "
        class A { static get v() {return this.n} }
        class B extends A {
            static n=3;
            static x=eval('super.v');
            static { this.y=eval('super.v') }
        }
        B.x===3 && B.y===3
    ",
    );
}

/// Base methods install before fields and parameter evaluation. Instances
/// of one class share methods, while another evaluation has a distinct brand.
#[test]
fn installed_private_methods() {
    expect(
        "
        let make=()=>class {
            static first=this.#init();
            data=this.#m();
            constructor(n=this.#m()) {this.n=n}
            #m(n=5) {return n+3}
            static #init() {return this}
            method(){return this.#m}
            static check(o){return #m in o && !(#init in o)}
            write(){try {this.#m=1} catch(e) {return e.name==='TypeError'}}
        };
        let A=make(), B=make(), x=new A, y=new A, z=new B;
        A.first===A && x.data===8 && x.n===8 && x.write() &&
          x.method()===y.method() && x.method()!==z.method() && x.method().name==='#m' &&
          A.check(x) && !A.check(A) && !A.check(z) && !A.check(Object.create(x))
    ",
    );
}

/// Paired private accessors preserve effects and their receiver for updates.
/// A one-sided accessor throws on a request for the missing half.
#[test]
fn paired_private_accessors() {
    expect(
        r"
        let log='';
        class C {
            n=4;
            set #\u0078(v){log+='s'; this.n=v}
            get #x(){log+='g'; return this.n}
            get #once(){return 1}
            set #only(v){}
            static get #count(){return this.k}
            static set #count(v){this.k=v}
            static {this.#count=10; ++this.#count}
            run(){
                let before=this.#x++, errors=0;
                try {this.#once=7} catch(e){if(e.name==='TypeError')errors++}
                try {this.#only} catch(e){if(e.name==='TypeError')errors++}
                return before===4 && this.#x===5 && errors===2
            }
        }
        C.k===11 && (new C).run() && log==='gsg'
    ",
    );
}

/// Freezing ordinary properties leaves private elements independent.
/// A setter-only accessor still participates in a private brand check.
#[test]
fn frozen_private_receiver() {
    expect(
        "
        class Base { constructor(o) { return o } }
        class Derived extends Base {
            #value = 41;
            set #write(v) { this.#value = v }
            static update(o) {
                if (!(#write in o)) return false;
                o.#write = o.#value + 1;
                return o.#value === 42;
            }
        }
        const o = Object.freeze({});
        new Derived(o) === o && Derived.update(o) && Object.isFrozen(o)
    ",
    );
}

/// A substituted receiver may be the class itself. Reinstalling its
/// brand fails after binding this and before running the fields again.
#[test]
fn substituted_private_receiver() {
    expect(
        "
        let runs=0, bound=false;
        class A {constructor(o){return o}}
        class C extends A {
            first=(runs++, this.#one()===this.#two());
            #one(){return this}
            #two(){return this}
            constructor(o){
                try {super(o)}
                catch(e){bound=e.name==='TypeError' && this===o}
            }
            static has(o){return #one in o && #two in o}
        }
        let empty=!C.has(C) && !C.has(C.prototype);
        let x=new C(C), y=new C(C);
        empty && x===C && y===C && C.has(C) && C.first && runs===1 && bound
    ",
    );
}

/// Private methods use the same home rules as public methods. Computed
/// keys can capture a private identity whose static member installs later.
#[test]
fn private_method_homes() {
    expect(
        "
        let seen;
        class A {
            get v(){return this.n}
            static get v(){return this.n}
        }
        class C extends A {
            static n=42;
            n=17;
            [(seen=o=>#s in o,'p')](){}
            static ok = seen(this) && this.#s()===42;
            static #s(){return super.v}
            #m(){return super.v}
            *#g(){yield this.#m()}
            value(){return this.#g().next().value}
        }
        class D extends C {}
        let d=new D;
        C.ok && !seen(D) && !seen(d) && d.value()===17
    ",
    );
}
