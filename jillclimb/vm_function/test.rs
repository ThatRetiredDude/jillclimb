#![forbid(unsafe_code)]
#![cfg(test)]

use bytecode::{FunctionId, FunctionKind, Instruction};
use host::{Local, run};
use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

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
    for source in [
        "class C {a}",
        "class C {a=0}",
        "class C {0}",
        "class C {[0]}",
        "class C { constructor(){} a }",
    ] {
        let policy = Policy::default();
        let p = run(compile(&Local, source, CompileOptions::default(), &policy))
            .unwrap_or_else(|e| panic!("{source}: {e}"));
        let class = p.function(FunctionId(0)).unwrap();
        assert_eq!(class.kind, FunctionKind::Class);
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
