//! Observable joint iteration through the public compiler, VM and codecs.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{BuiltinStep, Call, CallStep, WorkStep};
use jillclimb_heap::{GeneratorState, Heap, JointItem, JointKind, ObjectKind, ZipMode};
use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Budget, CompileOptions, ExecutionError, Fault, Limit, ObjectId, Policy, Realm, Resource, Value,
    compile,
};
use jillclimb_intrinsic::{Builtin, FunctionMethod, Intrinsic, IteratorMethod, WellKnownSymbol};
use jillclimb_iterator_joint_step::Resume;
use jillclimb_snapshot_examples::{Encoding, Output};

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

/// An undefined yield still counts as a value. Strict mode rejects a
/// later exhaustion and longest mode emits exactly one all-undefined row.
#[test]
fn undefined_yield_is_distinct_from_exhaustion() {
    check(
        r"
        let log = '';
        function input(name, live) {
            return {
                next() {
                    log += name;
                    if (!live) return {done:true, get value() { throw 1 }};
                    live = false;
                    return {get value() { log += 'v' }};
                },
                return() { log += name; throw 2 }
            };
        }
        const a = Iterator.zip([input('a',true), input('b'), input('c')], {mode:'strict'});
        let typed = false;
        try { a.next() } catch (e) { typed = e instanceof TypeError }
        if (!typed || !a.next().done || log !== 'avbca') throw 3;
        log = '';
        const b = Iterator.zipKeyed({x:input('x'), y:input('y',true), z:input('z')},
                                    {mode:'longest'});
        const row = b.next();
        !row.done && Object.keys(row.value).join('') === 'xyz' &&
            row.value.x === undefined && row.value.y === undefined && row.value.z === undefined &&
            b.next().done && b.next().done && log === 'xyvzy';
        ",
    );
}

/// A strict end probe that throws in done closes only the remaining
/// inputs. Neither a value getter nor a failing return can replace it.
#[test]
fn strict_end_probe_keeps_the_original_throw() {
    check(
        r"
        const cause = {};
        let log = '';
        function input(name) {
            return {
                next() {
                    return {
                        get done() { log += name; if (name === 'c') throw cause; return true },
                        get value() { throw 1 }
                    };
                },
                get return() { log += name; throw 2 }
            };
        }
        const h = Iterator.zip(['a','b','c','d','e'].map(input), {mode:'strict'});
        let thrown;
        try { h.next() } catch (e) { thrown = e }
        thrown === cause && log === 'abced' && h.next().done;
        ",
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

/// Inherited traps see the original receiver. Opening occurs lazily,
/// through the captured method, after its supplying proxy is revoked.
#[test]
fn inherited_traps() {
    check(
        r#"
        let log='';
        const pair=Proxy.revocable({}, {get(target,key,receiver) {
            if(key!==Symbol.iterator || receiver!==input) throw 1;
            log+='i';
            return function() {
                if(this!==input || arguments.length) throw 2;
                log+='o'; return [7].values();
            };
        }});
        const input=Object.create(pair.proxy);
        const h=Iterator.concat(input);
        pair.revoke();
        const opts=Object.create(new Proxy({}, {get(t,k,r) {
            if(r!==opts) throw 3;
            log+=k;
            return k==='mode'?'longest':[2,3];
        }}));
        const z=Iterator.zip([h,[]],opts), row=z.next().value;
        log==='imodepaddingo' && row[0]===7 && row[1]===3 && z.next().done;
    "#,
    );
}

/// A protected ownKeys list is fixed before descriptor and value
/// lookups. Each key observes the current descriptor and a separate get.
#[test]
fn protected_keys() {
    check(
        r#"
        let log='';
        const s=Symbol(), keys=[s,'a','b','gone','missing'];
        const name=k=>k===s?'s':k;
        const source=new Proxy({}, {
            ownKeys(){log+='K'; return keys},
            getOwnPropertyDescriptor(t,k){
                log+='D'+name(k);
                if(k==='gone') return;
                return {enumerable:k!=='b',configurable:true,value:0};
            },
            get(t,k,r){
                if(r!==source)throw 1;
                log+='G'+name(k);
                keys[1]='changed';
                if(k!=='missing')return k===s?[]:[4];
            }
        });
        const padding=new Proxy({}, {get(t,k,r){
            if(r!==padding)throw 2; log+='P'+name(k); return 9;
        }});
        const list=Reflect.ownKeys;
        Reflect.ownKeys=Reflect.getOwnPropertyDescriptor=Reflect.get=()=>{throw 3};
        const h=Iterator.zipKeyed(source,{mode:'longest',padding});
        const row=h.next().value;
        log==='KDsGsDaGaDbDgoneDmissingGmissingPsPa' &&
            row[s]===9 && row.a===4 && list(row).length===2 &&
            Object.getPrototypeOf(row)===null && h.next().done;
    "#,
    );
}

/// A descriptor error closes only previously opened inputs. Duplicate
/// proxy keys and revoked sources fail before any keys can be acquired.
#[test]
fn protected_failures() {
    check(
        r#"
        let log='', n=0;
        const source=new Proxy({},{
            ownKeys(){return ['a','b','c']},
            getOwnPropertyDescriptor(t,k){
                log+=k;
                if(k==='c')throw 9;
                return {enumerable:true,configurable:true};
            },
            get(t,k){return {return(){log+=k;throw 8}}}
        });
        try{Iterator.zipKeyed(source)}catch(e){if(e===9)n++}
        const bad=new Proxy({}, {
            ownKeys(){return ['x','x']},
            getOwnPropertyDescriptor(){throw 1}
        });
        try{Iterator.zipKeyed(bad)}catch(e){if(e instanceof TypeError)n++}
        const revoked=Proxy.revocable({},{}); revoked.revoke();
        try{Iterator.zipKeyed(revoked.proxy)}catch(e){if(e instanceof TypeError)n++}
        try{Iterator.concat(revoked.proxy)}catch(e){if(e instanceof TypeError)n++}
        try{Iterator.zip([],revoked.proxy)}catch(e){if(e instanceof TypeError)n++}
        n===5 && log==='abcba';
    "#,
    );
}

/// A strict probe bypasses value and keeps the mismatch error through
/// a failed return. Ordinary stepping reads both protected properties.
#[test]
fn protected_step() {
    check(
        r#"
        let log='';
        const result=new Proxy({}, {get(t,k,r) {
            if (r!==result) throw 1;
            log+=k; return k==='value'?17:false;
        }});
        const it=new Proxy({}, {get(t,k,r){
            if(r!==it) throw 2;
            if(k===Symbol.iterator){ log+='i'; return ()=>it }
            log+=k;
            if(k==='next')return function(){if(this!==it)throw 3;return result};
            if(k==='return')throw 4;
        }});
        const h=Iterator.zip([[],it],{mode:'strict'});
        let typed=false;
        try{h.next()}catch(e){typed=e instanceof TypeError}
        const c=Iterator.concat(it);
        typed && c.next().value===17 && log==='inextdonereturninextdonevalue' && h.next().done;
    "#,
    );
}

/// A value getter failure removes only its own iterator. The remaining
/// inputs close in reverse order and the first error completes the helper.
#[test]
fn failed_row() {
    check(
        r"
        const cause = {};
        let log = '';
        function normal(tag) {
            return {next(){ return {value: tag}; }, return(){ log += tag; throw 1; }};
        }
        const broken = {
            next(){ return {get value(){ throw cause; }}; },
            return(){ log += 'bad'; return {}; }
        };
        const h = Iterator.zipKeyed({a: normal('a'), b: broken, c: normal('c')});
        let thrown;
        try { h.next(); } catch(e) { thrown = e; }
        thrown === cause && log === 'ca' && h.next().done && h.return().done
    ",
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

/// Borrowed helper methods act on their receiver across both codecs.
/// A strict mismatch completes just that iterator and cannot throw again.
#[test]
fn borrowed_methods_follow_the_receiver() {
    replay(
        r"
        const empty = Iterator.zip([]), indexed = Iterator.zip([[3, 5]]);
        let closes = 0;
        const source = {next() { return {value: 4} }, return() { closes++; return {} }};
        const keyed = Iterator.zipKeyed({v: source});
        const next = empty.next, close = indexed.return;
        const failed = Iterator.zip([[], [42]], {mode: 'strict'});
        let error;
        try { next.call(failed) } catch (e) { error = e }
        error instanceof TypeError && indexed.next === next && keyed.next === next &&
            next.call(indexed).value[0] === 3 && indexed.next.call(keyed).value.v === 4;
        ",
        r"
        failed.next().done && next.call(failed).done && closes === 0 &&
            close.call(keyed).done && close.call(keyed).done && closes === 1 &&
            keyed.next.call(indexed).value[0] === 5 &&
            keyed.next().done && indexed.next().done && empty.next().done;
        ",
    );
}

/// Both encodings retain suspended concat and longest zip state, aliases,
/// live methods and padding, including symbol keys and large integers.
#[test]
fn snapshots() {
    replay(
        r#"
        const s=Symbol(), tail=[3];
        const n=12345678901234567890123456789n;
        const c=Iterator.concat([1,2],tail), alias=c;
        const h=Iterator.zipKeyed({a:c,[s]:[]},{mode:'longest',padding:{[s]:n}});
        tail[Symbol.iterator]=0;
        const row=h.next().value;
        row.a===1 && row[s]===n;
    "#,
        r#"
        const row2=h.next().value;
        row2.a===2 && row2[s]===n && alias===c && alias.next().value===3 &&
            h.next().done && c.next().done;
    "#,
    );
}

/// A zip source and its bound next method own different adjacent records.
/// Restore must retain both receivers and every argument across an empty zip.
#[test]
fn bound_sources_survive_restore() {
    replay(
        r#"
        const key='a\uD800z', state={[key]:0};
        const advance=function(k,d){ return {value:this[k]+=d} }.bind(state,key,3);
        const empty=Iterator.zip([]);
        const zip=Iterator.zip([{next:advance},[4,5]]);
        const next=zip.next.bind(zip);
        const first=next().value;
        first[0]===3 && first[1]===4 && state[key]===3;
    "#,
        r#"
        const second=next().value;
        second[0]===6 && second[1]===5 && state[key]===6 &&
            empty.next().done && next().done;
    "#,
    );
}

/// A revoked source cannot be looked up again. Its previously captured
/// next method remains callable with the same receiver and closed-over state.
#[test]
fn revoked_snapshot() {
    replay(
        r#"
        let n=0, reads=0;
        const pair=Proxy.revocable({}, {get(t,k){
            if(k!=='next')throw 1;
            reads++;
            return function(){
                if(this!==pair.proxy)throw 2;
                return {value:++n};
            };
        }});
        const c=Iterator.concat({[Symbol.iterator](){return pair.proxy}});
        const h=Iterator.zipKeyed({item:c}), alias=h;
        const first=h.next();
        pair.revoke();
        reads===1 && first.value.item===1;
    "#,
        r#"
        let typed=false;
        const second=alias.next();
        try { h.return() } catch(e){ typed=e instanceof TypeError }
        reads===1 && n===2 && h===alias && second.value.item===2 && typed &&
            h.next().done && c.next().done;
    "#,
    );
}

/// A parked generator, a sliding window and a closure over the first row
/// survive restore. Nested iterator calls keep independent registers and
/// close the earlier source when the shorter sequence finishes.
#[test]
fn parked_window_and_nested_join() {
    replay(
        r#"
        let reads=0, closed=0;
        function* source(){
            try {while(reads<9)yield reads++;}
            finally {closed++;}
        }
        const gen=source(), key=Symbol();
        const input={a:gen.windows(4),[key]:[5,6,7,8].values().chunks(2)};
        const zipped=Iterator.zipKeyed(new Proxy(input,{}));
        const outer=Iterator.concat(zipped,[{a:[-1],[key]:[11]}]);
        const derived=outer.map(row=>({
            toString(){
                const pairs=Iterator.zip([row.a,row[key]]).toArray();
                return pairs[0].values().join(',');
            }
        }));
        const first=derived.next().value;
        first.toString()==='0,5' && reads===4 && closed===0;
    "#,
        r#"
        const sep={toString(){return Iterator.concat([';']).join('');}};
        const text=derived.join(sep);
        text==='1,7;-1,11' && first.toString()==='0,5' &&
            reads===6 && closed===1 && gen.next().done && zipped.next().done;
    "#,
    );
}

/// Padding cannot create a row after the last real yield, even when
/// every column is undefined. Concat must then open the tail exactly once.
#[test]
fn exhausted_columns_do_not_extend_a_restored_iterator() {
    replay(
        r#"
        let calls = '', remaining = 2;
        const empty = {
            next(){ calls += 'e'; return {done:true, get value(){throw 1}} },
            return(){ throw 2 }
        };
        const more = {
            next(){ calls += 'm'; return {done: remaining-- === 0} },
            return(){ throw 3 }
        };
        const tail = {[Symbol.iterator](){ calls += 't'; return [7].values() }};
        const key = Symbol(), mode = {mode:'longest'};
        const zipped = Iterator.zipKeyed({empty, [key]:more}, mode);
        const sequence = Iterator.concat(zipped, tail);
        function valid(row) {
            return !row.done && Object.getPrototypeOf(row.value) === null &&
                Object.hasOwn(row.value,'empty') && row.value.empty === undefined &&
                Object.hasOwn(row.value,key) && row.value[key] === undefined;
        }
        const first = sequence.next();
        calls === 'em' && valid(first);
        "#,
        r#"
        const second = sequence.next();
        calls === 'emm' && valid(second) && valid(first) &&
            second.value !== first.value && sequence.next().value === 7 &&
            sequence.next().done && zipped.next().done && calls === 'emmmt';
        "#,
    );
}

fn replay(before: &str, after: &str) {
    let compile_source = |source: &str| {
        run(compile(
            &Local,
            source,
            CompileOptions::default(),
            &Policy::default(),
        ))
        .unwrap()
    };
    let setup = compile_source(before);
    let resume = compile_source(after);
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&setup)).unwrap(), Value::Boolean(true));
            let mut snapshot = Output::new(encoding);
            let checkpoint = realm.snapshot(&mut snapshot).unwrap();
            assert_eq!(run(realm.execute(&resume)).unwrap(), Value::Boolean(true));
            let final_state = realm.snapshot(&mut Output::new(encoding)).unwrap();
            let used = final_state.budget().used(Resource::Fuel);
            assert!(used > checkpoint.budget().used(Resource::Fuel));
            let mut ceiling = policy.clone();
            ceiling.set(Resource::Fuel, Limit::Finite(used));
            let restored = run(Realm::restore(
                &Local,
                &ceiling,
                &checkpoint,
                &mut snapshot.input(),
            ))
            .unwrap();
            assert_eq!(
                run(restored.execute(&resume)).unwrap(),
                Value::Boolean(true)
            );
            let final_state = restored.snapshot(&mut Output::new(encoding)).unwrap();
            assert_eq!(used, final_state.budget().used(Resource::Fuel));

            ceiling.set(Resource::Fuel, Limit::Finite(used.checked_sub(1).unwrap()));
            let short = run(Realm::restore(
                &Local,
                &ceiling,
                &checkpoint,
                &mut snapshot.input(),
            ))
            .unwrap();
            assert!(jillclimb_host::poll(short.execute(&resume)).is_pending());
        }
    }
}

/// Nested opening and stepping uses metered VM frames. A single quota
/// cannot be caught by guest code, even under a permissive policy.
#[test]
fn nesting() {
    exercise_frames(
        r#"
        let h=[8];
        for (let i=0;i<64;i++) h=Iterator.concat(h);
        try {h.next().value===8 && h.next().done} catch(e){false}
    "#,
    );
}

/// Nested proxy callbacks use the same guest frame quota and bounded
/// native dispatch loop as ordinary helper calls.
#[test]
fn nested_traps() {
    exercise_frames(
        r#"
        function run(n) {
            const source=new Proxy({}, {
                ownKeys(){return ['x']},
                getOwnPropertyDescriptor(){return {enumerable:true,configurable:true}},
                get(){return [n===0 ? 5 : run(n-1)]}
            });
            return 1+Iterator.zipKeyed(source).next().value.x;
        }
        try {run(64)===70} catch(e){false}
    "#,
    );
}

fn create_pair(
    heap: &mut Heap<Local>,
    budget: &mut Budget,
    kind: JointKind,
) -> (ObjectId, JointItem) {
    let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 5;
    run(heap.reserve(&Local, budget, slots, 0)).unwrap();
    heap.initialize_roots(&Local, budget).unwrap();
    let object = heap
        .create_object(&Local, budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::IteratorHelperPrototype, object)
        .unwrap();
    let next = ObjectKind::Builtin(Builtin::Function(FunctionMethod::Call));
    let method = heap.create_object(&Local, budget, next, None).unwrap();
    let item = JointItem {
        object,
        method: Some(method),
        key: None,
        padding: Value::Undefined,
        done: false,
    };
    let id = heap
        .create_joint_iterator(&Local, budget, kind, 2, |_| Ok(item))
        .unwrap();

    (id, item)
}

fn prepare_pair(heap: &mut Heap<Local>, budget: &mut Budget, id: ObjectId) -> Resume {
    let call = Call {
        receiver: Value::Object(id),
        new_target: None,
        args: &[],
    };
    let work = run(jillclimb_iterator_joint_step::begin(
        &Local,
        budget,
        heap,
        IteratorMethod::HelperNext,
        call,
    ))
    .unwrap();
    let WorkStep::Prepare {
        slots: 2,
        resume: prepare,
    } = work
    else {
        panic!("{work:?}")
    };
    prepare
}

/// Every cut between preparing a row and closing after a guest throw stops
/// outside the guest. Only the fully funded close completes the helper.
#[test]
fn a_fuel_cut_never_publishes_a_partial_close() {
    let attempt = |limits: &Policy| {
        let mut heap = Heap::new();
        let mut budget = Budget::new(limits);
        let (id, item) = create_pair(&mut heap, &mut budget, JointKind::Zip(ZipMode::Shortest));
        let prepare = prepare_pair(&mut heap, &mut budget, id);
        let slots = heap.slot_count().unwrap();
        let start = budget.used(Resource::Fuel);
        let marker = Value::Object(item.object);
        let mut row = [Value::Null; 2];
        let step = run(prepare.resume(
            &Local,
            &mut budget,
            &mut heap,
            &mut row,
            Ok(Value::Undefined),
        ));
        let outcome = match step {
            Ok(WorkStep::Run(CallStep::Call {
                callee,
                receiver,
                resume,
                ..
            })) => {
                assert_eq!(Some(callee), item.method);
                assert_eq!(receiver, marker);
                run(resume.resume(&Local, &mut budget, &mut heap, &mut row, Err(marker)))
            }
            Err(fault) => Err(fault),
            Ok(other) => panic!("{other:?}"),
        };
        let ObjectKind::JointIterator(joint) = heap.kind(id).unwrap() else {
            panic!("lost helper");
        };
        assert_eq!(row, [Value::Null; 2]);
        assert_eq!(heap.slot_count().unwrap(), slots);

        match outcome {
            Err(Fault::Exhausted(Resource::Fuel)) => {
                assert_ne!(joint.state, GeneratorState::Completed);
                assert!(matches!(
                    budget.check(&Local),
                    Err(Fault::Exhausted(Resource::Fuel))
                ));
            }
            Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Throw(thrown)))) => {
                assert_eq!(thrown, marker);
                assert_eq!(joint.state, GeneratorState::Completed);
                assert!(heap.joint_item(id, 0).unwrap().done);
            }
            other => panic!("{other:?}"),
        }
        (start, budget.used(Resource::Fuel), joint.state)
    };
    for policy in [Policy::default(), Policy::permissive()] {
        let (start, end, state) = attempt(&policy);
        assert_eq!(state, GeneratorState::Completed);
        assert!(start < end);
        let mut limited = policy.clone();
        for fuel in start..=end {
            limited.set(Resource::Fuel, Limit::Finite(fuel));
            let (began, spent, state) = attempt(&limited);
            assert_eq!(began, start);
            assert!(spent <= fuel);
            assert_eq!(state == GeneratorState::Completed, fuel == end);
        }
    }
}

/// A prepared zip cannot enter a concat with the same local ID. A
/// shortest zip cannot treat a retired input as a source of padding.
#[test]
fn resumed_step_rechecks_the_kind_and_live_input() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        let (id, item) = create_pair(&mut heap, &mut budget, JointKind::Zip(ZipMode::Shortest));
        let prepare = prepare_pair(&mut heap, &mut budget, id);
        let mut other = Heap::new();
        let mut second = Budget::new(&policy);
        let (same, _) = create_pair(&mut other, &mut second, JointKind::Concat(None));
        assert_eq!(id, same);
        let mut row = [Value::Null; 2];
        let wrong = run(prepare.resume(
            &Local,
            &mut second,
            &mut other,
            &mut row,
            Ok(Value::Undefined),
        ));
        assert!(matches!(wrong, Err(Fault::InvalidState)));
        assert_eq!(row, [Value::Null; 2]);
        assert!(matches!(other.kind(same), Ok(ObjectKind::JointIterator(j))
            if j.state == GeneratorState::SuspendedStart));

        let first = run(prepare.resume(
            &Local,
            &mut budget,
            &mut heap,
            &mut row,
            Ok(Value::Undefined),
        ))
        .unwrap();
        let WorkStep::Run(CallStep::Call { resume, .. }) = first else {
            panic!("{first:?}")
        };
        heap.finish_joint_item(&Local, &mut budget, id, 1).unwrap();
        let slots = heap.slot_count().unwrap();
        let next = run(resume.resume(
            &Local,
            &mut budget,
            &mut heap,
            &mut row,
            Ok(Value::Object(item.object)),
        ));
        assert!(matches!(next, Err(Fault::InvalidState)));
        assert_eq!(row, [Value::Undefined, Value::Null]);
        assert_eq!(heap.slot_count().unwrap(), slots);
        assert!(matches!(heap.kind(id), Ok(ObjectKind::JointIterator(j))
            if j.state == GeneratorState::Executing));
    }
}

/// Each resumed row needs the entire prepared register window. Invalid
/// views must neither write a prefix nor request another guest call.
#[test]
fn changed_registers_do_not_consume_a_row() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        let (id, item) = create_pair(&mut heap, &mut budget, JointKind::Zip(ZipMode::Shortest));
        let object = item.object;
        let method = item.method.unwrap();
        for receiver in [Value::Null, Value::Object(object)] {
            let result = run(jillclimb_iterator_joint_step::begin(
                &Local,
                &mut budget,
                &mut heap,
                IteratorMethod::HelperNext,
                Call {
                    receiver,
                    new_target: None,
                    args: &[],
                },
            ));
            assert!(matches!(result, Err(Fault::InvalidState)));
            assert!(matches!(heap.kind(id), Ok(ObjectKind::JointIterator(j))
                    if j.state == GeneratorState::SuspendedStart));
        }
        let prepare = prepare_pair(&mut heap, &mut budget, id);
        let mut respond =
            |pending: Resume, heap: &mut Heap<Local>, window: &mut [Value], result| {
                run(pending.resume(&Local, &mut budget, heap, window, result))
            };
        let mut registers = [Value::Null; 3];
        for wrong in [Ok(Value::Null), Err(Value::Undefined)] {
            let r = respond(prepare, &mut heap, &mut registers[..2], wrong);
            assert!(matches!(r, Err(Fault::InvalidState)), "{r:?}");
            assert_eq!(registers, [Value::Null; 3]);
        }
        let mut resume = prepare;
        for (state, result) in [
            (GeneratorState::SuspendedStart, Ok(Value::Undefined)),
            (GeneratorState::Executing, Ok(Value::Object(object))),
            (GeneratorState::Executing, Err(Value::Number(3.0))),
        ] {
            let saved = registers;
            for len in [0, 1, 3] {
                let r = respond(resume, &mut heap, &mut registers[..len], result);
                assert!(matches!(r, Err(Fault::InvalidState)), "{r:?}");
                assert_eq!(registers, saved);
                assert!(
                    matches!(heap.kind(id), Ok(ObjectKind::JointIterator(j)) if j.state == state)
                );
                assert!(!heap.joint_item(id, 1).unwrap().done);
            }
            let step = respond(resume, &mut heap, &mut registers[..2], result).unwrap();
            if result.is_err() {
                assert!(matches!(
                    step,
                    WorkStep::Run(CallStep::Complete(BuiltinStep::Throw(Value::Number(3.0))))
                ));
            } else {
                let WorkStep::Run(CallStep::Call {
                    callee,
                    receiver,
                    resume: next,
                    ..
                }) = step
                else {
                    panic!("{step:?}")
                };
                assert_eq!(callee, method);
                assert_eq!(receiver, Value::Object(object));
                resume = next;
            }
        }
        assert_eq!(registers, [Value::Undefined, Value::Null, Value::Null]);
        assert!(heap.joint_item(id, 1).unwrap().done);
        assert!(
            matches!(heap.kind(id), Ok(ObjectKind::JointIterator(j)) if j.state == GeneratorState::Completed)
        );
        for stale in [prepare, resume] {
            assert!(matches!(
                respond(stale, &mut heap, &mut registers[..2], Ok(Value::Undefined)),
                Err(Fault::InvalidState)
            ));
        }
    }
}

fn exercise_frames(source: &'static str) {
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

/// Input and option failures report the rejected role without observing
/// object conversion hooks, symbol descriptions or later options.
#[test]
fn rejects_inputs_without_guest_conversion() {
    check(
        r#"
        const T = TypeError;
        TypeError = function(){throw 1};
        let calls = 0;
        const opaque = new Proxy({}, { get(){calls++; throw 2} });
        function reject(op, message) {
            try {op(); throw 3}
            catch(e) {
                if (!(e instanceof T) || e.message !== message) throw 4;
                const d = Object.getOwnPropertyDescriptor(e, 'message');
                if (!d.writable || !d.configurable || d.enumerable || d.value !== message) throw 5;
            }
        }
        reject(() => Iterator.concat([], Symbol.match), 'Symbol(Symbol.match) is not an object');
        reject(() => Iterator.from(Symbol('hidden')), 'symbol is not a string or an object');
        reject(() => Iterator.from({[Symbol.iterator]:opaque}), 'object is not a function');
        reject(() => Iterator.concat({[Symbol.iterator]:-42}), '-42 is not a function');
        reject(() => Iterator.from({[Symbol.iterator](){return null}}), 'null is not an object');
        for (let zip of [Iterator.zip, Iterator.zipKeyed]) {
            reject(() => zip(0, opaque), '0 is not an object');
            reject(() => zip([], 1), 'Options is not an object');
            reject(() => zip(opaque, {mode:'custom',get padding(){calls++}}),
                   'custom is not a valid value for option mode');
            reject(() => zip(opaque, {mode:opaque}), 'object is not a valid value for option mode');
            reject(() => zip(opaque, {mode:'longest',padding:23n}),
                   'bigint is not a valid value for option padding');
            for (let bad of ['\udfff','\0','x'.repeat(256)]) {
                reject(() => zip(opaque, {mode:bad}), 'string is not a valid value for option mode');
            }
        }
        calls === 0;
        "#,
    );
}

/// Acquisition failures close only opened iterators in reverse order.
/// Guest throws are forwarded verbatim even when a close also throws.
#[test]
fn protocol_errors_survive_close_without_repeating_effects() {
    check(
        r#"
        const marker = new TypeError('original');
        let log = '';
        function input(k) {
            return {next(){throw 1},return(){log+=k; throw 2}};
        }
        function* sources(bad) {
            try {yield input('a'); yield input('b'); yield bad}
            finally {log+='o'}
        }
        function collect(bad) {
            log = '';
            try {Iterator.zip(sources(bad))}
            catch(e){return e}
            throw 3;
        }
        const obj = {get [Symbol.iterator]() {log+='g';return true}};
        const first = collect(obj);
        if (log!=='gbao' || first.message !== 'true is not a function') throw 4;
        const second = collect({[Symbol.iterator](){log+='m';return Symbol.iterator}});
        if (log!=='mbao' || second.message !== 'Symbol(Symbol.iterator) is not an object') throw 5;
        const third = collect({get [Symbol.iterator](){log+='g';throw marker}});
        if (log!=='gbao' || third!==marker) throw 6;
        const h = Iterator.concat({[Symbol.iterator](){return {next(){return 2}}}});
        let last;
        try {h.next()} catch(e){last=e}
        first instanceof TypeError && second instanceof TypeError && last instanceof TypeError &&
            last.message === 'iterator.next() returned a non-object value' && h.next().done;
        "#,
    );
}

/// Restored iterators use the original error prototype and retained
/// opening method. A caught protocol error cannot replenish fuel.
#[test]
fn restored_failure_and_message_keep_their_identities_and_cost() {
    replay(
        r#"
        const original = TypeError;
        TypeError = 0;
        let n = 0, old;
        try { Iterator.zip([], {mode:'Invalid'}) }
        catch (e) { old = e; }
        const ref = old;
        const bad = {[Symbol.iterator]() { n++; return Symbol.isConcatSpreadable; }};
        const lazy = Iterator.concat(bad);
        bad[Symbol.iterator] = function(){throw 1};
        old instanceof original && n === 0;
        "#,
        r#"
        let actual;
        try { lazy.next(); } catch(e) { actual = e; }
        actual instanceof original && old === ref && actual !== ref && n === 1 &&
            ref.message === 'Invalid is not a valid value for option mode' &&
            actual.message === 'Symbol(Symbol.isConcatSpreadable) is not an object' &&
            lazy.next().done;
        "#,
    );
}
