//! Observable joint iteration through the public compiler, VM and codecs.
#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use snapshot_examples::{Encoding, Output};

fn check(source: &str) {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("compile {source}: {e}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result = run(realm.execute(&code)).unwrap_or_else(|e| panic!("execute {source}: {e}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// Concatenation reads all opening methods at creation, calls each lazily
/// with the original receiver, and closes only a suspended input.
#[test]
fn concatenation() {
    check(
        r#"
        let log = '';
        function item(n) {
            const o = {get [Symbol.iterator]() {
                log += n;
                return function() {
                    if (this !== o || arguments.length) throw 1;
                    log += 'o';
                    return {next(){return {value:n}}, return(){log += 'c'; return {}}};
                }
            }};
            return o;
        }
        const a = item('a'), b = item('b');
        const h = Iterator.concat([], a, b);
        if (log !== 'ab') throw 2;
        delete a[Symbol.iterator];
        const first = h.next(7);
        const end = h.return(99);
        log === 'aboc' && first.value === 'a' && !first.done &&
            end.value === undefined && end.done && h.next().done &&
            h[Symbol.toStringTag] === 'Iterator Helper' && h[Symbol.iterator]() === h;
    "#,
    );
}

/// An invalid source is rejected eagerly. Failure of the cached opening
/// method happens lazily and permanently completes the helper.
#[test]
fn concat_errors() {
    check(
        r#"
        let n=0;
        for (const bad of [0, 'abc', null, {}, {next(){}}, {[Symbol.iterator]:1}]) {
            try {Iterator.concat([],bad)} catch(e){ if(e instanceof TypeError)n++ }
        }
        const h=Iterator.concat({[Symbol.iterator](){return 1}});
        try {h.next()} catch(e){if(e instanceof TypeError)n++}
        n===7 && h.next().done && Iterator.concat().next().done &&
            Iterator.concat({[Symbol.iterator](){throw 1}}).return().done;
    "#,
    );
}

/// Shortest mode and return close live inputs in reverse acquisition
/// order. A later close error must never hide the first throw.
#[test]
fn shortest() {
    check(
        r#"
        let log='';
        function input(n) {
            return {next(){log+=n;return {value:n,done:n===2}},
                get return(){log+='r'+n;return function(){throw n}}};
        }
        const h=Iterator.zip([input(1),input(2),input(3)]);
        let thrown;
        try { h.next() } catch(e){ thrown=e }
        thrown===3 && log==='12r3r1' && h.next().done && h.return().done;
    "#,
    );
}

/// Strict exhaustion of the first input probes later done getters but
/// never reads value or steps an input beyond the first mismatch.
#[test]
fn strict() {
    check(
        r#"
        let log='';
        function input(n) {
            return {next(){ log+=n; return {done:n<3, get value(){throw 7}} },
                return(){log+='r'+n;throw 4}};
        }
        const h=Iterator.zip([input(1),input(2),input(3),input(4)],{mode:'strict'});
        let typed=false;
        try {h.next()} catch(e){typed=e instanceof TypeError}
        const equal=Iterator.zip([[3],[4]],{mode:'strict'});
        const row=equal.next().value;
        typed && log==='123r4r3' && row.length===2 && row[0]===3 && row[1]===4 &&
            equal.next().done && h.next().done;
    "#,
    );
}

/// Longest mode consumes at most one padding value per iterator. A
/// still-open padding iterator is closed even for zero inputs.
#[test]
fn longest() {
    check(
        r#"
        let pulls=0, closes=0;
        const pad={ [Symbol.iterator](){return this}, next(){return {value:++pulls}},
            return(){closes++; return {}} };
        const empty=Iterator.zip([], {mode:'longest',padding:pad});
        if (!empty.next().done || pulls!==0 || closes!==1) throw 1;
        const h=Iterator.zip([[],[4,5],[]],{mode:'longest',padding:pad});
        const a=h.next(), b=h.next(), c=h.next();
        pulls===3 && closes===2 && a.value[0]===1 && a.value[1]===4 && a.value[2]===3 &&
            b.value[0]===1 && b.value[1]===5 && b.value!==a.value && c.done;
    "#,
    );
}

/// An abrupt inner acquisition closes previous inputs before the
/// outer iterator. An outer step failure must not close the outer.
#[test]
fn acquisition_errors() {
    check(
        r#"
        let log='';
        function make(stepError) {
            let i=0;
            return {
                [Symbol.iterator](){return this},
                next(){
                    if (++i===3) {
                        if(stepError)throw 11;
                        return {value:{get next(){throw 12}}};
                    }
                    const n=i;
                    return {value:{return(){log+=n;throw 13}}}
                },
                return(){log+='o';throw 14}
            }
        }
        let a,b;
        try{Iterator.zip(make(false))}catch(e){a=e}
        try{Iterator.zip(make(true))}catch(e){b=e}
        a===12 && b===11 && log==='21o21';
    "#,
    );
}

/// Malformed step results and throwing result accessors close the other
/// live inputs, preserve the error, and complete the helper permanently.
#[test]
fn abrupt_step_results() {
    check(
        r#"
        let closed=0, errors=0;
        for (const next of [()=>0, ()=>({get done(){throw 9}}), ()=>({get value(){throw 9}})]) {
            const h=Iterator.zip([{next,return(){throw 8}},{return(){closed++;return false}}]);
            try { h.next() } catch(e) { if (closed===1 ? e instanceof TypeError : e===9)errors++ }
            if (!h.next().done) throw 7;
        }
        closed===3 && errors===3;
    "#,
    );
}

/// Separate captures of the same object can have different next methods.
/// The first invalid return result wins over a later close exception.
#[test]
fn aliased_inputs() {
    check(
        r#"
        let reads=0, log='';
        const x={
            get next(){const done=++reads===2; return ()=>({done})},
            return(){log+='x'; throw 1}
        };
        const y={next(){return {}}, return(){log+='y'; return false}};
        const h=Iterator.zip([x,y,x]);
        let typed=false;
        try {h.next()} catch(e){typed=e instanceof TypeError}
        reads===2 && typed && log==='yx' && h.next().done;
    "#,
    );
}

/// Reject non-object iterators immediately, never close a failed
/// acquisition and never inspect a completed padding result's value.
#[test]
fn incomplete_acquisition() {
    check(
        r#"
        let closed=0, errors=0;
        try { Iterator.zip([{[Symbol.iterator](){return false}}]) }
        catch(e) { if (e instanceof TypeError)errors++ }
        const item={[Symbol.iterator](){
            return {get next(){throw 9}, return(){closed++;return {}}}
        }};
        try { Iterator.zipKeyed({item}) } catch(e) { if(e===9)errors++ }
        const padding={
            [Symbol.iterator](){return this},
            next(){return {done:true, get value(){throw 7}}},
            return(){closed++;return {}}
        };
        const h=Iterator.zip([[],[1]],{mode:'longest',padding});
        const row=h.next().value;
        errors===2 && closed===0 && row[0]===undefined && row[1]===1 && h.next().done;
    "#,
    );
}

/// Keyed zip snapshots all keys, rechecks enumerability after each
/// effect, omits undefined entries and creates null-prototype rows.
#[test]
fn keyed() {
    check(
        r#"
        const s=Symbol('key');
        let log='';
        const source={
            get a(){
                log+='a'; delete source.b;
                Object.defineProperty(source,'c',{ enumerable: true });
                source.late=4; return [];
            },
            b:[], c:[3,4], missing:undefined, [s]:[6]
        };
        Object.defineProperty(source,'c',{ enumerable: false });
        const padding={get a(){log+='A';return 9},get c(){log+='C'},get [s](){log+='S';return 7}};
        const h=Iterator.zipKeyed(source,{mode:'longest', padding});
        const x=h.next().value, y=h.next().value;
        log==='aACS' && Object.getPrototypeOf(x)===null && Reflect.ownKeys(x).length===3 &&
            x.a===9 && x.c===3 && x[s]===6 && y[s]===7 && y.c===4 && h.next().done;
    "#,
    );
}

/// Options are inspected before acquiring any iterator. Reject invalid
/// mode types without coercion and do not read padding outside longest.
#[test]
fn options() {
    check(
        r#"
        let log='', errors=0;
        const source={get [Symbol.iterator](){log+='i'; return function(){return [].values()}}};
        const options={get mode(){log+='m';return 'strict'},get padding(){throw 7}};
        Iterator.zip(source,options);
        for(const mode of [0, null, 'other', {toString(){throw 8}}]){
            try{Iterator.zip(source,{mode})}catch(e){if(e instanceof TypeError)errors++}
        }
        try{Iterator.zip(source,{mode:'longest',padding:null})}catch(e){if(e instanceof TypeError)errors++}
        try{Iterator.zip(null,options)}catch(e){if(e instanceof TypeError)errors++}
        try{Iterator.zipKeyed({},null)}catch(e){if(e instanceof TypeError)errors++}
        log==='mi' && errors===7 && Iterator.zip.length===1 && Iterator.zipKeyed.length===1 &&
            Iterator.concat.length===0;
    "#,
    );
}

/// Early return completes the helper before closing. Normal iteration
/// and return after a yield keep it busy during all guest callbacks.
#[test]
fn reentry() {
    check(
        r#"
        let h,n=0;
        const source={
            next(){
                try{h.next()}catch(e){if(e instanceof TypeError)n++}
                return {value:1};
            },
            return(){
                try{if(h.next().done)n+=10}catch(e){if(e instanceof TypeError)n+=100}
                return {};
            }
        };
        h=Iterator.zip([source]); h.return();
        h=Iterator.zip([source]); h.next(); h.return();
        n===111 && h.next().done;
    "#,
    );
}

/// Both encodings retain suspended concat and longest zip state, aliases,
/// live methods and padding, including symbol keys and large integers.
#[test]
fn snapshots() {
    let policy = Policy::default();
    let compile_source =
        |source: &str| run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let setup = compile_source(
        r#"
        const s=Symbol(), tail=[3];
        const n=12345678901234567890123456789n;
        const c=Iterator.concat([1,2],tail), alias=c;
        const h=Iterator.zipKeyed({a:c,[s]:[]},{mode:'longest',padding:{[s]:n}});
        tail[Symbol.iterator]=0;
        const row=h.next().value;
        row.a===1 && row[s]===n;
    "#,
    );
    let resume = compile_source(
        r#"
        const row2=h.next().value;
        row2.a===2 && row2[s]===n && alias===c && alias.next().value===3 &&
            h.next().done && c.next().done;
    "#,
    );
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&setup)).unwrap(), Value::Boolean(true));
        let mut snapshot = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut snapshot).unwrap();
        let other = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut snapshot.input(),
        ))
        .unwrap();
        for r in [&other, &realm] {
            assert_eq!(run(r.execute(&resume)).unwrap(), Value::Boolean(true));
        }
    }
}

/// Nested opening and stepping uses metered VM frames. A single quota
/// cannot be caught by guest code, even under a permissive policy.
#[test]
fn nesting() {
    let source = r#"
        let h=[8];
        for (let i=0;i<64;i++) h=Iterator.concat(h);
        try {h.next().value===8 && h.next().done} catch(e){false}
    "#;
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || check(source))
        .unwrap()
        .join()
        .unwrap();
    let mut policy = Policy::permissive();
    let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    policy.set(Resource::Frames, Limit::Finite(12));
    let realm = Realm::new(&Local, &policy);
    assert!(matches!(
        run(realm.execute(&code)),
        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
    ));
}
