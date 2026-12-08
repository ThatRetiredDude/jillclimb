//! Reflect operations, effects and budgets through the public embedding API.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ErrorKind, ExecutionError, Fault, Limit, Policy, Pristine, Realm, Resource,
    Value, compile,
};

/// In both script modes, Reflect honors the explicit receiver. Key conversion
/// precedes descriptor reads, followed by both array length conversions.
#[test]
fn property_effects() {
    let policy = Policy::default();
    let template = run(Pristine::new(&Local, &policy)).unwrap();
    for strict in [false, true] {
        let options = CompileOptions {
            strict,
            ..CompileOptions::default()
        };
        for source in [
            "Reflect.get({get x(){return this.y}}, 'x', { y: 42 }) === 42",
            // A direct read passes the primitive. Array access exposes one
            // wrapper to both getters. A nested Reflect read can override it.
            "let box, trace = '', sentinel = {}, caught;
             Object.defineProperties(Number.prototype, {
                 length: { get() {
                     if (arguments.length || this.valueOf() !== 7) throw 1;
                     box = this;
                     trace += 'L';
                     return 1;
                 } },
                 0: { get() {
                     'use strict';
                     if (arguments.length) throw 2;
                     if (this === 7) { trace += 'p'; return 42 }
                     if (this === undefined) { trace += 'u'; throw sentinel }
                     if (this !== box) throw 3;
                     trace += 'b';
                     return Reflect.get(Number.prototype, 0, 7);
                 } }
             });
             let direct = (7)[0], boxed = Array.prototype.at.call(7, 0);
             try { Reflect.get(Number.prototype, 0, undefined) } catch (e) { caught = e }
             direct === 42 && boxed === 42 && typeof box === 'object' &&
                 caught === sentinel && trace === 'pLbpu'",
            "let r={}; Reflect.set({set x(v){this.y=v}}, 'x', 13, r) && r.y===13",
            "let a=[9]; let s=Symbol(); a[s]=2; let k=Reflect.ownKeys(a); k[0]==='0' && k[1]==='length' && k[2]===s",
            "let o={}; Reflect.preventExtensions(o) && !Reflect.set(o, 'x', 1)",
            "let o={}; !Reflect.setPrototypeOf(o, o) && Reflect.getPrototypeOf(o) === Object.prototype",
            "let o={ x: 9 }; Reflect.deleteProperty(o, 'x') && !Reflect.has(o, 'x')",
            "Reflect.getOwnPropertyDescriptor([9], '0').value === 9",
            // String indices resist deletion. Both Reflect operations
            // must recheck revocation after converting the property key.
            "let text = new String('a'), trace = '';
             function remove(s) { 'use strict'; return delete s[0n] }
             try { remove('a') } catch (e) { if (e instanceof TypeError) trace += 'd' }
             for (const op of [Reflect.deleteProperty, Reflect.getOwnPropertyDescriptor]) {
                 const p = Proxy.revocable(text, {});
                 const key = { [Symbol.toPrimitive](hint) {
                     if (hint !== 'string') throw 1;
                     trace += 'k';
                     p.revoke();
                     return 892774;
                 } };
                 try { op(p.proxy, key) } catch (e) { if (e instanceof TypeError) trace += 'r' }
             }
             trace === 'dkrkr' && !Reflect.deleteProperty(text, 0n) &&
                 Reflect.getOwnPropertyDescriptor(text, 0n).value === 'a' &&
                 delete ('a')[9007199254740993n]",
            "let id=9007199254740993n; let o={};
             BigInt.prototype.toString=function(){throw 7};
             let k={toString(){return id}};
             Reflect.set(o,k,99) && o['9007199254740993']===99 && Reflect.has(o,id)",
            "let log=0; let key={}; let val={}; let arr=[];
             key.toString=function(){ log=log*10+1; return 'length' };
             val.valueOf=function(){ log=log*10+3; return 2 };
             let attrs={get value(){ log=log*10+2; return val }};
             Reflect.defineProperty(arr,key,attrs) && arr.length===2 && log===1233",
        ] {
            let realm = Realm::from_template(&Local, &policy, &template);
            let program = run(compile(&Local, source, options, &policy)).unwrap();
            let result =
                run(realm.execute(&program)).unwrap_or_else(|error| panic!("{source}: {error}"));
            assert_eq!(result, Value::Boolean(true), "{source}");
        }
    }
}

/// Failed descriptor conversion preserves guest exception identity and
/// cannot publish the proposed property.
#[test]
fn exceptions() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let execute = |source: &str| {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute(&program))
    };
    let sentinel = execute("let sentinel={}; let obj={}; sentinel").unwrap();
    let Err(ExecutionError::Exception(thrown)) =
        execute("Reflect.defineProperty(obj,'x',{get value(){throw sentinel}})")
    else {
        panic!("expected guest throw");
    };
    assert_eq!(thrown, sentinel);
    assert_eq!(
        execute("Reflect.has(obj, 'x')").unwrap(),
        Value::Boolean(false)
    );
    for (source, kind) in [
        (
            "Reflect.has(null, {toString(){throw sentinel}})",
            ErrorKind::Type,
        ),
        ("Reflect.set([], 'length', 1.2)", ErrorKind::Range),
    ] {
        let Err(ExecutionError::Exception(thrown)) = execute(source) else {
            panic!("expected exception for {source}");
        };
        assert_eq!(realm.error_kind(thrown).unwrap(), Some(kind));
    }
}

/// Deeply nested native and guest calls use explicit frames. A stricter
/// realm executing the same program terminates at its own frame quota.
#[test]
fn frame_bounds() {
    thread::Builder::new().stack_size(512*1024).spawn(||{
        let mut policy=Policy::default();
        let source="let n=0; let o={get x(){n+=1; return n<128 ? Reflect.get(o,'x') : n}}; Reflect.get(o,'x')";
        let program=run(compile(&Local,source,CompileOptions::default(),&policy)).unwrap();
        let realm=Realm::new(&Local,&policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(128.0));
        policy.set(Resource::Frames,Limit::Finite(8));
        let limited=Realm::new(&Local,&policy);
        assert!(matches!(run(limited.execute(&program)),Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))));
    }).unwrap().join().unwrap();
}

/// Both constructors must be eligible before the argument list is read.
/// A valid alternate target supplies the prototype and new.target.
#[test]
fn forwarded_construction() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let execute = |source: &str| {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute(&program))
    };
    execute(
        "
        let order=0;
        let list={
            get length(){order=order*10+1; return 1},
            get 0(){order=order*10+2; return 42}
        };
        let arrow=()=>0;
        function C(n){order=order*10+3; this.n=n; this.target=new.target}
        function D(){throw 99}
    ",
    )
    .unwrap();
    for source in [
        "Reflect.construct(null, list)",
        "Reflect.construct(arrow, list)",
        "Reflect.construct(C, list, arrow)",
        "Reflect.construct(C, list, undefined)",
        "Reflect.apply({}, null, list)",
    ] {
        let Err(ExecutionError::Exception(thrown)) = execute(source) else {
            panic!("expected exception for {source}");
        };
        assert_eq!(realm.error_kind(thrown).unwrap(), Some(ErrorKind::Type));
    }
    assert_eq!(execute("order").unwrap(), Value::Number(0.0));
    assert_eq!(
        execute(
            "
        let instance=Reflect.construct(C,list,D);
        order===123 && instance.n===42 && instance.target===D &&
          Reflect.getPrototypeOf(instance)===D.prototype
    "
        )
        .unwrap(),
        Value::Boolean(true)
    );
    assert_eq!(
        execute("Reflect.apply(Boolean,null,list)").unwrap(),
        Value::Boolean(true)
    );
    assert_eq!(execute("order").unwrap(), Value::Number(12_312.0));
    // Symbol has [[Construct]], even though constructing it throws.
    let Err(ExecutionError::Exception(thrown)) = execute("Reflect.construct(Symbol, list)") else {
        panic!("expected a Symbol construction error");
    };
    assert_eq!(realm.error_kind(thrown).unwrap(), Some(ErrorKind::Type));
    assert_eq!(execute("order").unwrap(), Value::Number(1_231_212.0));
}
