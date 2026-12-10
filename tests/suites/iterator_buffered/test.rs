//! Check buffered iteration through compilation, execution and snapshots.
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

fn check(source: &str) {
    let code = program(source);
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result = run(realm.execute(&code)).unwrap_or_else(|e| panic!("execute {source}: {e}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// Full and partial chunks, overlapping windows and width-one rows
/// are fresh arrays. Changing a row cannot alter private history.
#[test]
fn rows() {
    check(
        r#"
        const a=[0,1,2,3,4,5,6], h=a.values().chunks(3);
        const rows=h.toArray();
        if(rows.length!==3 || rows[0].length!==3 || rows[1][2]!==5 ||
           rows[2].length!==1 || rows[2][0]!==6)throw 1;
        const w=a.values().windows(3,'allow-partial');
        for(let i=0;i<5;i++){
            const row=w.next().value;
            if(row.length!==3 || row[0]!==i || row[1]!==i+1 || row[2]!==i+2)throw 2;
            row[1]=99; row[2]=33;
        }
        const small=a.values().windows(1), first=small.next().value;
        w.next().done && h.next().done && first[0]===0 &&
            first!==small.next().value && small.next().value[0]===2;
    "#,
    );
}
/// Width and window policy never coerce. Validation closes the source
/// before reading next and takes precedence over an abrupt close.
#[test]
fn argument_domains() {
    check(
        r#"
        const p=Iterator.prototype;
        let closes=0, next=0, coerced=0;
        const src={
            get next(){next++; throw 4;},
            get return(){closes++; throw 5;}
        };
        const arg={valueOf(){coerced++; return 1;},toString(){coerced++;return 'only-full';}};
        function reject(f,n,mode,kind){
            let before=closes, caught=false;
            try{f.call(src,n,mode);}catch(e){caught=e instanceof kind;}
            if(!caught || closes!==before+1)throw 6;
        }
        const types=[undefined,null,false,"1",arg,1n,Symbol(),new Number(1),
                     0.4,-0.4,NaN,Infinity,-Infinity];
        const ranges=[0,-0,-1,4294967296,1e50];
        const opts=["allow","ONLY-FULL",null,true,1,arg,new String("only-full")];
        for(const f of [p.chunks,p.windows]){
            for(const x of types)reject(f,x,arg,TypeError);
            for(const x of ranges)reject(f,x,arg,RangeError);
            let caught=false;
            try{f.call(0,0);}catch(e){caught=e instanceof TypeError;}
            if(!caught)throw 7;
        }
        for(const x of opts)reject(p.windows,1,x,TypeError);
        const a=[1].values().windows(1,'only-full'), b=[2].values().chunks(1,arg);
        next===0 && coerced===0 && a.next().value[0]===1 && b.next().value[0]===2;
    "#,
    );
}

/// The largest width must work on a short sequence under finite memory.
/// Final partial yields and empty input do not close or re-read a done iterator.
#[test]
fn undersized() {
    check(
        r#"
        const p=Iterator.prototype, width=4294967295;
        let reads=0, closed=0;
        function small(){let n=0;return{
            next(){reads++; n++; return {done:n>2,value:n};},
            return(){closed++;throw 5;}
        };}
        const c=p.chunks.call(small(),width);
        const w=p.windows.call(small(),width,'allow-partial');
        for(const it of [c,w]){
            const a=it.next();
            if(a.done || a.value.length!==2 || a.value[0]!==1 || a.value[1]!==2)throw 1;
            if(!it.return(9).done || !it.next().done)throw 2;
        }
        const s=p.windows.call(small(),width,'only-full');
        if(!s.next().done || !s.return().done)throw 3;
        [].values().chunks(1).next().done && [].values().windows(2,'allow-partial').next().done &&
            reads===9 && closed===0;
    "#,
    );
}

/// Each helper captures next once. Early return completes before calling
/// the source. Return after yielding keeps the helper busy while closing.
#[test]
fn capture_and_close() {
    check(
        r#"
        const p=Iterator.prototype;
        let log='', h;
        function busy(){
            try{h.next();throw 3;}catch(e){if(!(e instanceof TypeError))throw e;}
            try{h.return();throw 4;}catch(e){if(!(e instanceof TypeError))throw e;}
        }
        for(const f of [p.chunks,p.windows]){
            for(const early of [true,false]){
                const s={
                    get next(){log+='g';return function(){
                        busy(); if(this!==s)throw 5;
                        log+='n';return {value:2};
                    };},
                    get return(){
                        if(early){
                            if(!h.next().done || !h.return().done)throw 6;
                        }else busy();
                        log+='r';
                        return function(){
                            if(this!==s)throw 7;
                            log+='f';return {};
                        };
                    }
                };
                h=f.call(s,2);
                Object.defineProperty(s,'next',{value:null});
                if(!early && h.next().value[1]!==2)throw 8;
                const out=h.return(77);
                if(!out.done || out.value!==undefined || !h.next().done || !h.return().done)throw 9;
            }
        }
        log==='grfgnnrfgrfgnnrf';
    "#,
    );
}

/// A failed next, done or value discards any partial row without closing.
/// Invalid next and return methods fail at use and leave the helper complete.
#[test]
fn abrupt_steps() {
    check(
        r#"
        for(const f of [Iterator.prototype.chunks,Iterator.prototype.windows]){
            let closes=0;
            for(let stage=0;stage<4;stage++){
                let n=0,caught=false;
                const h=f.call({
                    next(){
                        if(!n++){return {value:1};}
                        if(stage===0)throw 41;
                        if(stage===1)return null;
                        if(stage===2)return {get done(){throw 41;}};
                        return {get value(){throw 41;}};
                    },
                    return(){closes++;throw 42;}
                },2);
                try{h.next();}catch(e){caught=stage===1 ? e instanceof TypeError : e===41;}
                if(!caught || !h.next().done || !h.return().done || closes!==0)throw 1;
            }
            const bad=f.call({next:42},2), no=f.call({return(){return 17;}},2);
            let errors=0;
            try{bad.next();}catch(e){if(e instanceof TypeError)errors++;}
            try{no.return();}catch(e){if(e instanceof TypeError)errors++;}
            if(errors!==2 || !bad.next().done || !no.return().done)throw 2;
        }
        true;
    "#,
    );
}
/// Proxy traps observe the original receiver, getter order, and an
/// executing helper. Replacing Reflect.get cannot redirect these reads.
#[test]
fn protected_reads() {
    check(
        r#"
        let log='', h, count=0;
        const src=new Proxy({},{
            get(t,key,receiver){
                if(receiver!==src)throw 1;
                log+=key;
                if(key==='return')return function(){
                    if(this!==src)throw 2;
                    log+='end';return {};
                };
                if(key!=='next')throw 3;
                return function(){
                    if(this!==src)throw 4;
                    count++;
                    const result=new Proxy({}, {get(o,k,r){
                        if(r!==result)throw 5;
                        try{h.return();throw 6;}catch(e){
                            if(!(e instanceof TypeError))throw e;
                        }
                        log+=k;
                        if(k==='done')return false;
                        if(k==='value')return count;
                        throw 7;
                    }});
                    return result;
                };
            }
        });
        Reflect.get=()=>{throw 8;};
        h=Iterator.prototype.windows.call(src,2);
        const a=h.next().value, b=h.next().value, c=h.return(5);
        a[0]===1 && a[1]===2 && b[0]===2 && b[1]===3 && c.done &&
            log==='nextdonevaluedonevaluedonevaluereturnend';
    "#,
    );
}

/// Restoring preserves history across block rotations, aliases, captured
/// next methods, completion and spent fuel under both snapshot encodings.
#[test]
fn snapshot() {
    let setup = program(
        r#"
        const obj={n: 0}, sym=Symbol('key'), src=[9,obj,sym,11n,obj,2,3,4,5,6];
        const w=src.values().windows(4,'allow-partial'), alias=w;
        const h=src.values().chunks(4), idle=src.values().windows(12,'allow-partial');
        const partial=[obj].values().chunks(3);
        let n=0;
        const proxy=Proxy.revocable({},{
            get(){return function(){if(this!==proxy.proxy)throw 1;return {value:++n};};}
        });
        const revoked=Iterator.prototype.windows.call(proxy.proxy,3);
        const first=w.next().value, second=w.next().value;
        first[1]=7;second[1]=17;second[2]=27;second[3]=37;
        if(revoked.next().value[2]!==3)throw 2;
        proxy.revoke();
        partial.next().value[0]===obj && h.next().value[1]===obj && second[0]===obj;
"#,
    );
    let resume = program(
        r#"
        try {
            obj.n=8;
            const a=alias.next().value;
            if(a[0]!==sym || a[1]!==11n || a[2]!==obj || a[3]!==2)throw 3;
            const b=w.next().value, c=w.next().value;
            if(b[0]!==11n || b[1].n!==8 || c[0]!==obj || c[3]!==4)throw 4;
            const d=w.next().value, e=w.next().value;
            if(d[0]!==2 || d[3]!==5 || e[0]!==3 || e[3]!==6 || !w.next().done)throw 5;
            if(h.next().value[0]!==obj || h.next().value[1]!==6 || !h.next().done)throw 6;
            if(revoked.next().value[2]!==4)throw 7;
            let caught=false;
            try{revoked.return();}catch(err){caught=err instanceof TypeError;}
            caught && revoked.next().done && alias===w && partial.return().done &&
                idle.next().value[1]===obj && idle.next().done;
        }catch(err){false;}
"#,
    );
    check_restore(&setup, &resume);
}

/// After a suspended inner iterator finishes, the next window retains its
/// aliases. Join preserves its conversion error through both failing closes.
#[test]
fn join_closes_restored_inner_and_window_in_order() {
    let setup = program(
        r#"
        const marker = {}, bad = {toString(){log += 'x'; throw marker}};
        let log = '', calls = 0, reads = 0, first;
        const src = {
            next(){
                if (++calls > 4) throw 1;
                return {value: calls === 2 ? marker : calls};
            },
            return(){log += 'o'; throw 2}
        };
        const w = Iterator.prototype.windows.call(src, 3);
        const f = w.flatMap(function(row, index){
            if (index === 0) { first = row; return [row[0]] }
            if (index !== 1 || row[0] !== marker || row[1] !== 3 || row[2] !== 4) throw 3;
            return {
                get next(){
                    let blocked = false;
                    try { f.next() } catch(e) { blocked = e instanceof TypeError }
                    if (!blocked) throw 4;
                    log += 'g';
                    return function(){
                        if (++reads > 2) throw 5;
                        log += 'n';
                        return {value: reads === 1 ? undefined : bad};
                    };
                },
                return(){log += 'i'; throw 6}
            };
        });
        const alias = f, value = f.next().value;
        first[1] = null;
        value === 1 && calls === 3 && log === '';
        "#,
    );
    let resume = program(
        r#"
        let caught = false;
        try { alias.join({toString(){log += 's'; return ','}}) }
        catch(e) { caught = e === marker }
        caught && alias === f && first[1] === null && calls === 4 && reads === 2 &&
            f.next().done && w.next().done && log === 'sgnnxio';
        "#,
    );
    check_restore(&setup, &resume);
}

fn check_restore(setup: &Program<Vec<u8>>, resume: &Program<Vec<u8>>) {
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let original = Realm::new(&Local, &policy);
            assert_eq!(run(original.execute(setup)).unwrap(), Value::Boolean(true));
            let mut output = Output::new(encoding);
            let checkpoint = original.snapshot(&mut output).unwrap();
            assert_eq!(run(original.execute(resume)).unwrap(), Value::Boolean(true));
            let used = original
                .snapshot(&mut Output::new(encoding))
                .unwrap()
                .budget()
                .used(Resource::Fuel);
            for fuel in [used, used.checked_sub(1).unwrap()] {
                let mut ceiling = policy.clone();
                ceiling.set(Resource::Fuel, Limit::Finite(fuel));
                let restored = run(Realm::restore(
                    &Local,
                    &ceiling,
                    &checkpoint,
                    &mut output.input(),
                ))
                .unwrap();
                if fuel == used {
                    assert_eq!(run(restored.execute(resume)).unwrap(), Value::Boolean(true));
                    let final_state = restored.snapshot(&mut Output::new(encoding)).unwrap();
                    assert_eq!(used, final_state.budget().used(Resource::Fuel));
                } else {
                    assert!(jillclimb_host::poll(restored.execute(resume)).is_pending());
                }
            }
        }
    }
}

/// Nested stepping and closing stay on the metered VM stack.
/// Re-enabling only the frame quota yields an uncatchable exhaustion.
#[test]
fn nesting() {
    let source = r#"
        let h=[8,9].values();
        for(let i=0;i<64;i++) h=i%2 ? h.chunks(1) : h.windows(1);
        try {
            let a=h.next().value,b=h.next().value;
            for(let i=0;i<64;i++){a=a[0];b=b[0];}
            a===8 && b===9 && h.return().done && h.next().done;
        }catch(err){false;}
"#;
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || check(source))
        .unwrap()
        .join()
        .unwrap();
    let code = program(source);
    let mut policy = Policy::permissive();
    policy.set(Resource::Frames, Limit::Finite(12));
    let realm = Realm::new(&Local, &policy);
    assert!(matches!(
        run(realm.execute(&code)),
        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
    ));
}
