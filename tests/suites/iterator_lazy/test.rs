//! Iterator helper effects, re-entry and persistence at yield boundaries.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Program, Realm, Resource, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

fn program(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("compile {source}: {e}"))
}

fn execute(realm: &Realm<'_, Local>, source: &str) {
    let code = program(source);
    let value = run(realm.execute(&code)).unwrap_or_else(|e| panic!("execute {source}: {e}"));
    assert_eq!(value, Value::Boolean(true), "{source}");
}

fn check(source: &str) {
    for policy in [Policy::default(), Policy::permissive()] {
        execute(&Realm::new(&Local, &policy), source);
    }
}

fn exhausted(realm: &Realm<'_, Local>, source: &str, resource: Resource) {
    let code = program(source);
    assert!(matches!(
        run(realm.execute(&code)),
        Err(ExecutionError::Fault(Fault::Exhausted(limit))) if limit == resource
    ));
}

/// Mapping and filtering are lazy, with separate indices. Captures
/// ignore later replacement of next, and callbacks receive no receiver.
#[test]
fn chaining() {
    check(
        r#"
        let opened=0, n=0, calls=0;
        const obj={get next(){
            opened++;
            return function(){if(this!==obj||arguments.length) throw 1; return {value:++n};};
        }};
        const mapped=Iterator.prototype.map.call(obj,function(v,i){
            "use strict";
            if(this!==undefined || arguments.length!==2 || i!==calls++)throw 2;
            return v+i;
        });
        const h=mapped.filter((v,i)=>i%2).take(2);
        Object.defineProperty(obj,'next',{value:1});
        opened===1 && n===0 && calls===0 && h instanceof Iterator && h[Symbol.iterator]()===h &&
            h.next(8).value===3 && h.next().value===7 && h.next().done &&
            h.return(9).value===undefined && n===4 && calls===4 && mapped.next().done;
    "#,
    );
}

/// Skip without accessing value. Coerce take/drop limits once before
/// the next getter. A limit of zero closes only when first advanced.
#[test]
fn limits() {
    check(
        r#"
        let log="", n=0;
        const obj={get next(){
            log+="N";
            return ()=>({get done(){n++;return false;}, get value(){if(n<=2)throw 4;return n;}});
        },return(){log+="R";return {};}};
        const p=Iterator.prototype, limit={[Symbol.toPrimitive](hint){log+=hint;return "2.7";}};
        const a=p.drop.call(obj,limit).take(Infinity);
        const zero=p.take.call(obj,-0.7);
        log==="numberNN" && n===0 && zero.next().done && log==="numberNNR" &&
            a.next().value===3 && a.next().value===4 && a.return().done && log==="numberNNRR" &&
            [8].values().drop(Infinity).next().done;
    "#,
    );
}

/// Validation and conversion errors close before next. Rejection of a
/// primitive receiver takes precedence over any limit conversion.
#[test]
fn invalid() {
    check(
        r#"
        let n=0,ok=0;
        const p=Iterator.prototype, reason={};
        const i={get next(){throw 9;},get return(){n++;throw 8;}};
        const t={valueOf(){throw reason;}};
        for(const f of [p.map,p.filter,p.flatMap]){
            try{f.call(i,null);}catch(e){if(e instanceof TypeError)ok++;}
        }
        for(const f of [p.take,p.drop]){
            for(const x of [undefined,NaN,-Infinity,-1,9007199254740992]){
                try{f.call(i,x);}catch(e){if(e instanceof RangeError)ok++;}
            }
            try{f.call(i,Symbol());}catch(e){if(e instanceof TypeError)ok++;}
            try{f.call(i,t);}catch(e){if(e===reason)ok++;}
            try{f.call(1,t);}catch(e){if(e instanceof TypeError)ok++;}
        }
        ok===19 && n===17;
    "#,
    );
}

/// Returning before the first yield completes the helper before close.
/// Later returns and callbacks reject both recursive helper methods.
#[test]
fn states() {
    check(
        r#"
        let h, count=0;
        const i={get return(){
            if(h.next().done && h.return().done)count++;
            throw 7;
        }};
        h=Iterator.prototype.take.call(i,1);
        try{h.return();}catch(e){if(e===7)count++;}
        function probe(){
            try{h.next();}catch(e){if(e instanceof TypeError)count++;}
            try{h.return();}catch(e){if(e instanceof TypeError)count++;}
            return {};
        }
        const j={next(){return {value:1};},return:probe};
        h=Iterator.prototype.map.call(j,probe);
        const plain=Object.create(h);
        try{plain.next();}catch(e){if(e instanceof TypeError)count++;}
        try{plain.return();}catch(e){if(e instanceof TypeError)count++;}
        !h.next().done && h.return(9).value===undefined && h.next().done && count===8;
    "#,
    );
}

/// Source errors complete without close. Callback and inner errors
/// close only the outer source and preserve the initial exception.
#[test]
fn abrupt() {
    check(
        r#"
        let closed=0, ok=0;
        const j={next(){return {value:4};},return(){closed++;throw 8;}};
        const bad={next(){return {get value(){throw 6;}};},return(){throw 11;}};
        const p=Iterator.prototype;
        for(const h of [p.take.call(bad,1),p.map.call(j,()=>{throw 6;}),p.flatMap.call(j,()=>bad)]){
            try{h.next();}catch(e){if(e===6)ok++;}
            if(h.next().done && h.return().done)ok++;
        }
        for(const x of ["a", null, {},{next:{}}]){
            const h=p.flatMap.call(j,()=>x);
            try{h.next();}catch(e){if(e instanceof TypeError && h.next().done)ok++;}
        }
        const missing=p.take.call({},1);
        try{missing.next();}catch(e){if(e instanceof TypeError && missing.next().done)ok++;}
        closed===6 && ok===11;
    "#,
    );
}

/// A suspended inner closes first, then the outer even if both throw.
/// No return is looked up on finished or empty inner iterators.
#[test]
fn flattening() {
    check(
        r#"
        let log="", n=0;
        const a={next(){return {value:n++};}, get return(){log+="A";throw 8;}};
        const b={next(){return {value:7};}, get return(){log+="B";throw 6;}};
        const h=Iterator.prototype.flatMap.call(a,(v,i)=>v===0 ? [] : i===1 ? b : null);
        if(h.next().value!==7)throw 3;
        let first;
        try{h.return();}catch(e){first=e;}
        first===6 && log==="BA" && n===2 && h.next().done && h.return().done;
    "#,
    );
}

/// Iterating empty results under a finite heap limit must leave enough
/// fuel for every callback and for observing completion again.
#[test]
fn flattening_with_limited_heap() {
    let code = program(
        r#"(() => {
            let calls = 0;
            const entries = 2300;
            const it = new Array(entries).values().flatMap(() => { ++calls; return []; });
            return it.next().done && it.next().done && calls === entries;
        })()"#,
    );
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::MemoryBytes, Limit::Finite(4 * 1024 * 1024));
        policy.set(Resource::Fuel, Limit::Finite(2_000_000));
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    }
}

/// Flattened proxy methods retain the original receiver. Capture each
/// inner next exactly once and never close an exhausted inner.
#[test]
fn inner_capture() {
    check(
        r#"
        let reads=0, n=0;
        const inner=new Proxy({}, {get(t,k,r){
            if(r!==inner)throw 1;
            if(k===Symbol.iterator)return undefined;
            if(k!=='next'||++reads!==1)throw 2;
            return function(){if(this!==inner)throw 3;return {value:++n,done:n>2}};
        }});
        Reflect.get=null;
        const h=[0,1].values().flatMap(i=>i===0 ? inner : [9]);
        h.next().value===1 && h.next().value===2 && h.next().value===9 &&
            h.return().done && reads===1 && n===3;
    "#,
    );
}

/// Joint and unary helpers share next and return without accepting
/// forged receivers. Closing a live row closes the nested sources.
#[test]
fn joint_helpers() {
    check(
        r#"
        let log="";
        function source(n){
            return Iterator.prototype.map.call({
                next(){return {value:n}},return(){log+=n;return {}}
            },x=>x);
        }
        const a=source(1), b=source(2);
        const c=Iterator.concat(a,b), z=Iterator.zip([c,b]);
        const one=z.map(x=>x[0]+x[1]).take(1);
        a.next===z.next && one.return===c.return && one.next().value===3 &&
            one.next().done && z.next().done && c.next().done && log==="21";
    "#,
    );
}

/// Aliases, subsequent callbacks and a later-created inner record
/// behave identically after restore through either host encoding.
#[test]
fn snapshots() {
    let policy = Policy::default();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        execute(
            &realm,
            r#"
            const a=[5,8,9].values().drop(1).take(2).filter(x=>x).map((x,i)=>x+i);
            const h=a.flatMap((x,i)=>[x,i]), alias=h;
            const idle=Iterator.prototype.take.call({},0);
            const finished=[].values().map(x=>x);
            h.next().value===8 && finished.next().done;
        "#,
        );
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
            execute(
                r,
                r#"
                h===alias && alias.next().value===0 && h.next().value===10 &&
                    alias.next().value===1 && h.next().done && idle.next().done &&
                    a.next().done && finished.next().done;
            "#,
            );
        }
    }
}

/// A suspended flatMap holds two live generators with independent
/// frames. Both codecs preserve cached methods, aliases and close order.
#[test]
fn parked_generators() {
    let start = r#"
        let trace='', current;
        function* outer() {
            try {yield 3; yield 5}
            finally {trace+='O'}
        }
        function* inner(value) {
            try {yield value; yield value+1}
            finally {trace+=value}
        }
        const source=outer();
        const helper=source.flatMap(x=>current=inner(x));
        const first=helper.next(), saved=current, alias=helper;
        source.next=current.next=function(){throw 12};
        !first.done && first.value===3 && trace===''
    "#;
    let finish = r#"
        helper===alias && current===saved &&
        alias.next().value===4 && helper.next().value===5 &&
        current!==saved && trace==='3' &&
        helper.return().done && alias.next().done && trace==='35O'
    "#;
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let realm = Realm::new(&Local, &policy);
            execute(&realm, start);
            let mut image = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut image).unwrap();
            let copy = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut image.input(),
            ))
            .unwrap();
            for instance in [&realm, &copy] {
                execute(instance, finish);
            }
        }
    }
}

/// Nested helpers consume metered guest frames, even under an otherwise
/// permissive policy. Guest catch cannot intercept exhaustion.
#[test]
fn guest_frames() {
    let source = r#"
        let it=[1].values();
        for(let n=0;n<80;n++)it=it.map(x=>x+1);
        try{it.next().value===81 && it.return().done;}catch(e){false;}
    "#;
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || check(source))
        .unwrap()
        .join()
        .unwrap();
    let mut policy = Policy::permissive();
    policy.set(Resource::Frames, Limit::Finite(12));
    let realm = Realm::new(&Local, &policy);
    exhausted(&realm, source, Resource::Frames);
}
