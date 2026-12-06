//! Iterator record acquisition, forwarding and persistence through the VM.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Realm, Value, compile};
use jillclimb_snapshot_examples::{Encoding, Output};

fn execute(realm: &Realm<'_, Local>, source: &str) -> Value {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("compile {source}: {e}"));
    run(realm.execute(&code)).unwrap_or_else(|e| panic!("execute {source}: {e}"))
}

fn check(source: &str) {
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(execute(&realm, source), Value::Boolean(true), "{source}");
    }
}

/// Read next exactly once before the intrinsic instance check. An
/// override of the public instance handler must have no effect.
#[test]
fn reuse_and_order() {
    check(
        r#"
        let log=0;
        const i={get next(){
            if (this===i) log=log*10+3;
            Object.setPrototypeOf(i,Iterator.prototype);
            return 7;
        }};
        const source={get [Symbol.iterator](){
            if(this===source) log=1;
            return function(){if(this===source && arguments.length===0)log=log*10+2;return i;};
        }};
        Object.defineProperty(Iterator,Symbol.hasInstance,{value:()=>{throw 8;}});
        const x=Iterator.from(source);
        const arr=[].values();
        x===i && log===123 && Iterator.from(arr)===arr;
    "#,
    );
}

/// Forward the exact result of the cached next or current return.
/// The original iterator receives no arguments. An absent return
/// produces a fresh result and does not disable future next calls.
#[test]
fn forwarding() {
    check(
        r#"
        let calls=0, sentinel={};
        const i={
            [Symbol.iterator]:null,
            next(){
                if(this!==i || arguments.length) throw 1;
                return calls++===0 ? 99 : sentinel;
            }
        };
        const w=Iterator.from(i);
        i.next=1;
        const a=w.return(8), b=w.return();
        Object.defineProperty(i,'return',{get(){
            if(this!==i)throw 2;
            return function(){if(this!==i || arguments.length)throw 3;return false;};
        }});
        w!==i && w[Symbol.iterator]()===w && w instanceof Iterator &&
            a!==b && a.done && a.value===undefined && b.done &&
            w.next(7)===99 && w.return(1)===false && w.next()===sentinel;
    "#,
    );
}

/// Wrapper slots are unforgeable through JavaScript prototype changes.
/// Primitive or non-callable next methods fail only upon invocation.
#[test]
fn brands_and_errors() {
    check(
        r#"
        const i={next:{}}, w=Iterator.from(i), plain=Object.create(w);
        const absent=Iterator.from({});
        const err={};
        let count=0;
        try {plain.next();} catch(e){if(e instanceof TypeError) count++;}
        try {plain.return();} catch(e){if(e instanceof TypeError) count++;}
        try {w.next();} catch(e){if(e instanceof TypeError) count++;}
        try {absent.next();} catch(e){if(e instanceof TypeError) count++;}
        try {Iterator.from({[Symbol.iterator]:1});} catch(e){if(e instanceof TypeError)count++;}
        try {Iterator.from({[Symbol.iterator](){return 0;}});} catch(e){if(e instanceof TypeError)count++;}
        try {Iterator.from({get next(){throw err;}});} catch(e){if(e===err)count++;}
        i.return=0;
        try {w.return();} catch(e){if(e instanceof TypeError)count++;}
        count===8;
    "#,
    );
}

/// Strings iterate by code point. Other primitives never consult their
/// prototypes, and a missing string iterator cannot yield a bare object.
#[test]
fn primitive_admission() {
    check(
        r#"
        const i=Iterator.from("𝄞x");
        let count=0;
        Object.defineProperty(Number.prototype,Symbol.iterator,{get(){throw 9;}});
        for (const v of [undefined, null, 0, false, Symbol()]) {
            try { Iterator.from(v); } catch(e){if(e instanceof TypeError) count++;}
        }
        String.prototype[Symbol.iterator]=null;
        try { Iterator.from("s"); } catch(e){if(e instanceof TypeError) count++;}
        count===6 && i.next().value==="𝄞" && i.next().value==="x" && i.next().done;
    "#,
    );
}

/// Intercepted iterator and result fields must pass the original receiver
/// and honor the lookup order even after public Reflect methods change.
#[test]
fn intercepted_reads() {
    check(
        r#"
        let order="";
        const proxy=new Proxy({}, {get(t,k,r){
            if(r!==src)throw 1;
            if(k===Symbol.iterator){order+="i";return ()=>src;}
            if(k==='next'){
                order+="n";
                return function(){
                    if(this!==src)throw 2;
                    return new Proxy({}, {get(t,k){order+=k;return k.length>4?9:false;}});
                };
            }
            if(k==='return'){order+="r";return function(){if(this!==src)throw 3;return {}};}
            throw 4;
        }});
        const src=Object.create(proxy);
        Reflect.get=null;
        const h=Iterator.from(src);
        const seen=h.some(v=>v===9);
        Iterator.prototype[Symbol.dispose].call(src);
        seen && order==="indonevaluerr";
    "#,
    );
}

/// A throwing proxy close cannot mask a predicate exception. A revoked
/// proxy next read is a catchable guest error with no extra close.
#[test]
fn intercepted_failures() {
    check(
        r#"
        let n=0;
        const reason={}, i=new Proxy({}, {get(t,k){
            if(k==='next')return ()=>({ value: 1 });
            if(k==='return')n++;
            throw 8;
        }});
        try{Iterator.prototype.some.call(i,()=>{throw reason;});}
        catch(e){if(e===reason)n++;}
        const p=Proxy.revocable({}, {});
        p.revoke();
        try{Iterator.prototype.every.call(p.proxy,()=>true);}
        catch(e){if(e instanceof TypeError)n++;}
        n===3;
    "#,
    );
}

/// Rebinding a public next property cannot change the captured closure.
/// Both encodings retain identity, closure state and a non-callable next.
#[test]
fn snapshots() {
    let policy = Policy::default();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        let first = execute(
            &realm,
            r#"
            function make() {
                let n=0;
                return {next(){return {value:++n,done:false};}};
            }
            const i=make(), w=Iterator.from(i), alias=w;
            const broken={next:{}}, blocked=Iterator.from(broken);
            broken.next=i.next.bind(i);
            i.next=0;
            w.next().value;
        "#,
        );
        assert_eq!(first, Value::Number(1.0));
        let mut image = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut image).unwrap();
        let copy = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut image.input(),
        ))
        .unwrap();
        for r in [&realm, &copy] {
            assert_eq!(
                execute(
                    r,
                    r"
                    let rejected=false;
                    try { blocked.next() } catch (error) { rejected=error instanceof TypeError }
                    rejected && alias===w && alias.next().value===2 &&
                        w.next().value===3 && broken.next().value===4
                    "
                ),
                Value::Boolean(true)
            );
        }
    }
}
