//! Public typed-array construction and factory semantics.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};

fn check(source: &str) {
    let script = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("{e}: {source}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            run(realm.execute(&script)).unwrap_or_else(|e| panic!("{e}: {source}")),
            Value::Boolean(true),
            "{source}"
        );
    }
}

/// A primitive index is converted before prototype lookup. For
/// object sources the prototype lookup precedes their observable reads.
#[test]
fn constructor_prototype_order() {
    check(
        "let log='', proto={};
        let C=new Proxy(function(){}, {get(t,k){
            if(k!=='prototype')throw k;
            log+='p';return proto;
        }});
        try{Reflect.construct(Uint8Array,[-1],C)}catch(e){if(e instanceof RangeError)log+='r'}
        let source={ get length(){log+='l';return 1}, 0:8 };
        let r=Reflect.construct(Uint8Array,[source],C);
        Object.getPrototypeOf(r)===proto && r[0]===8 && log==='rpl'",
    );
}

/// Alignment is checked before length. A supplied object converting to
/// undefined specifies a fixed zero length, never a tracking view.
#[test]
fn buffer_coercion_order() {
    check(
        "let b=new ArrayBuffer(4, { maxByteLength: 16 }), log='';
        let offset={valueOf(){log+='o'; b.resize(8); return 4}};
        let length={valueOf(){log+='l'; return undefined}};
        let a=new Uint16Array(b,offset,length);
        b.resize(12);
        let fixed=a.byteOffset===4 && a.length===0;
        b.transfer();
        try{new Uint16Array(b,{valueOf(){log+='m';return 1}},length)}
        catch(e){if(e instanceof RangeError)log+='r'}
        try{new Uint16Array(b,0,length)}
        catch(e){if(e instanceof TypeError)log+='t'}
        fixed && log==='olmrlt'",
    );
}

/// For an aligned offset, typed construction converts the supplied length
/// before checking buffer bounds. `DataView` construction checks bounds first.
#[test]
fn aligned_offsets_preserve_conversion_order() {
    check(
        "const b=new ArrayBuffer(0), d=new DataView(b), marker={};
        const arg={valueOf(){throw marker}};
        function observe(f){
            try{f()}catch(e){
                if(e===marker)return 'm';
                if(e instanceof RangeError)return 'r';
                throw e;
            }
            return '-';
        }
        function at(i){
            return observe(()=>new Uint8Array(b,i,arg))
                 + observe(()=>new Uint16Array(b,i,arg))
                 + observe(()=>new DataView(b,i,arg))
                 + observe(()=>d.setUint8(i,arg));
        }
        at(-0.75)==='mmmm' && at(1)==='mrrm' && at(2)==='mmrm'
            && at(2**53-1)==='mrrm' && at(2**53)==='rrrr'",
    );
}

/// Typed construction ignores public properties and clones raw bytes,
/// while from must observe the source's iterator getter.
#[test]
fn typed_source_slots() {
    check(
        "let bits=new Uint32Array([0x7f800003]), src=new Float32Array(bits.buffer);
        Object.defineProperty(src,Symbol.iterator,{get(){throw 5}});
        Object.defineProperty(src,'length',{get(){throw 6}});
        Object.defineProperty(src,'constructor',{get(){throw 7}});
        let copy=new Float32Array(src), caught;
        try{Float32Array.from(src)}catch(e){caught=e}
        bits[0]=0;
        new Uint32Array(copy.buffer)[0]===0x7f800003 && caught===5",
    );
}

/// Typed construction checks the content types even at length zero.
/// Static from converts each value after mapping, so empty and mapped
/// sources may cross the Number/BigInt boundary.
#[test]
fn content_type_at_conversion() {
    check(
        "function typeError(f) {
            try { f(); return false } catch (e) { return e instanceof TypeError }
        }
        let empty = new BigInt64Array(0), source = BigInt64Array.of(-2n);
        typeError(() => new Uint8Array(empty)) &&
        Uint8Array.from(empty).length === 0 &&
        BigInt64Array.from(new Uint8Array(0)).length === 0 &&
        typeError(() => Uint8Array.from(source)) &&
        Uint8Array.from(source, Number)[0] === 254 &&
        BigInt64Array.from(Uint8Array.of(254), BigInt)[0] === 254n",
    );
}

/// Static from captures the iterator's next method once and reads live
/// elements. Typed construction bypasses that method and clones first.
#[test]
fn replaced_iterator_next() {
    check(
        "let a = Uint8Array.of(3, 5), p = Object.getPrototypeOf(a.values());
        let next = p.next, count = 0;
        p.next = function() {
            if (++count === 1) {
                p.next = null;
                a[1] = 9;
            }
            return next.call(this);
        };
        let copy = new Int16Array(a), collected = Int16Array.from(a);
        p.next = next;
        count === 3 && copy[0] === 3 && copy[1] === 5 &&
        collected.length === 2 && collected[0] === 3 && collected[1] === 9",
    );
}

/// The factory allocates after the length getter and before the first
/// indexed getter. Only the getter's throw can reach the guest catch.
#[test]
fn factory_limit_precedes_indexed_read() {
    let source = "(size => {
        let input = {get length() { return size }, get 0() { throw input }};
        try { Uint8Array.from(input); return false }
        catch (e) { return e === input }
    })";
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    let bytes = 2_u32 * 1024 * 1024;
    let probe = |policy: &Policy| {
        let realm = Realm::new(&Local, policy);
        let Value::Object(f) = run(realm.execute(&program)).unwrap() else {
            panic!()
        };
        assert_eq!(
            run(realm.call(f, Value::Undefined, &[Value::Number(1.0)])).unwrap(),
            Value::Boolean(true)
        );
        run(realm.call(f, Value::Undefined, &[Value::Number(f64::from(bytes))]))
    };
    for mut policy in [Policy::default(), Policy::permissive()] {
        assert_eq!(probe(&policy).unwrap(), Value::Boolean(true));
        policy.set(
            Resource::MemoryBytes,
            Limit::Finite(usize::try_from(bytes).unwrap()),
        );
        assert!(matches!(
            probe(&policy),
            Err(ExecutionError::Fault(Fault::Exhausted(
                Resource::MemoryBytes
            )))
        ));
    }
}

/// All iterator steps finish before conversion starts. A value coercion
/// must not close an already exhausted iterator.
#[test]
fn construct_iterable() {
    check(
        "let log='',src={};
        src[Symbol.iterator]=function(){
            if(this!==src)throw 11;
            let k=0;
            return {
                get next(){log+='n'; return function(){
                    log+='s'; if(k++===2)return { done:true };
                    return { value:{valueOf(){log+='v';return k}} };
                }},
                return(){log+='r'; throw 12}
            };
        };
        let a=new Uint8Array(src);
        log==='nsssvv' && a.length===2 && a[0]===3 && a[1]===3",
    );
}

/// A non-iterable source has one length conversion and alternating
/// indexed reads and conversions. Missing Number elements become NaN.
#[test]
fn construct_array_like() {
    check(
        "let log='',src={
            get length(){log+='l';return {valueOf(){log+='v';return 3}}},
            get 0(){log+='a';return {valueOf(){src[1]=7;return 1}}}
        };
        let a=new Float32Array(src);
        log==='lva' && a[0]===1 && a[1]===7 && Number.isNaN(a[2])",
    );
}

/// Static from rejects an invalid constructor or mapper before reading
/// the iterator. Strings use their iterator when passed to from.
#[test]
fn factory_validation() {
    check(
        "let source={}, n=0;
        Object.defineProperty(source,Symbol.iterator,{get(){throw 9}});
        try {Uint8Array.from.call(()=>{},source)}catch(e){if(e instanceof TypeError)n++}
        try {Uint8Array.from(source,null)}catch(e){if(e instanceof TypeError)n++}
        try {Uint8Array.from(source)}catch(e){if(e===9)n++}
        let a=Uint8Array.from('12');
        n===3 && a.length===2 && a[0]===1 && a[1]===2 && new Uint8Array('12').length===12",
    );
}

/// A custom factory sees the complete iterator length before mapping.
/// Each mapper receives the selected this and exactly two arguments.
#[test]
fn iterable_mapper_order() {
    check("let log='', context={}, src={};
        src[Symbol.iterator]=function(){let k=0;return {next(){log+='n';return {done:k===2,value:k++}}}};
        function C(n){log+='c'+n;return new BigInt64Array(n+1)}
        function map(value,i){
            if(this!==context || arguments.length!==2 || i!==value) throw 3;
            log+='m'+i; return {valueOf(){log+='v';return -1n}};
        }
        let r=Uint8Array.from.call(C,src,map,context);
        log==='nnnc2m0vm1v' && r.length===3 && r[0]===-1n && r[1]===-1n && r[2]===0n");
}

/// Array-like indexing begins after construction. A user-visible
/// destination keeps prior writes if a later mapper throws.
#[test]
fn array_like_factory_effects() {
    check(
        "let log='', a=new Uint8Array(2), src={get length(){log+='l';return 2},
          get 1(){log+='g';return a[0]}};
        function C(n){log+='c';src[0]=7;return a}
        function map(x,i){log+=x;if(i)throw a;return 8}
        try{Uint8Array.from.call(C,src,map)}catch(e){if(e===a)log+='e'}
        log==='lc7g8e' && a[0]===8 && a[1]===0",
    );
}

/// Of validates the live view and minimum length before conversions.
/// Custom constructors may return another content type.
#[test]
fn of_constructor_result() {
    check(
        "let log='', v={valueOf(){log+='v';return -2n}};
        function make(n){log+=n;return new BigUint64Array(n+1)}
        let r=Uint8Array.of.call(make,v);
        function reject(C){
            try{Uint8Array.of.call(C,v)}catch(e){if(e instanceof TypeError) log+='t'}
        }
        reject(function(){return new Uint8Array(0)});
        reject(function(){let a=new Uint8Array(1); a.buffer.transfer(); return a});
        reject(function(){return new Proxy(new Uint8Array(2),{})});
        log==='1vttt' && r.length===2 && r[0]===18446744073709551614n && r[1]===0n",
    );
}

/// Nested iterator collection and conversion stay on metered guest
/// frames. A single reinstated frame quota is uncatchable.
#[test]
fn bounded_native_stack() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = "let k=64, x={valueOf(){return --k ? Uint8Array.from([x])[0]+1 : 1}};
            try{Uint8Array.from([x])[0]===64}catch(e){false}";
            check(source);
            let mut policy = Policy::permissive();
            let script = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            policy.set(Resource::Frames, Limit::Finite(16));
            assert!(matches!(
                run(Realm::new(&Local, &policy).execute(&script)),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
            ));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Static factories keep a custom alias live across length changes, even
/// when a conversion revives an index after a mapper shrinks it away.
#[test]
fn alias_revives_during_conversion() {
    check(
        "let b=new ArrayBuffer(3,{maxByteLength: 5}), a=new Int8Array(b); \
         function C(n){if(n!==3)throw 1;return a} \
         let r=Uint8Array.from.call(C,[6,8,9],function(x,i){ \
             if(i===1)b.resize(1);return {valueOf(){if(i===2)b.resize(4);return x}} \
         });r===a && r.length===4 && r[0]===6 && r[1]===0 && r[2]===9",
    );
}

/// A primitive iterator getter receives the raw primitive. The subsequent
/// array-like length and indexed getters share a single boxed receiver.
#[test]
fn primitive_source_receivers() {
    check(
        "'use strict';let n=0,seen; \
         Object.defineProperty(Number.prototype,Symbol.iterator,{get(){ \
            if(this!==5)throw 1; n++;return null}}); \
         Object.defineProperty(Number.prototype,'length',{get(){ \
             if(typeof this!=='object')throw 2;seen=this;n++;return 1}}); \
         Object.defineProperty(Number.prototype,'0',{get(){if(this!==seen)throw 3;n++;return 27}}); \
         Uint8Array.from(5)[0]===27 && n===3",
    );
}

/// Protected iterator and prototype lookups honor proxy effects. Failed
/// iteration propagates before construction without invoking return.
#[test]
fn proxy_factory_paths() {
    check(
        "let trace='', target=new Uint8Array(2); \
         let C=new Proxy(function(){},{construct(t,args,newTarget){ \
             if(args.length!==1||args[0]!==2||newTarget!==C)throw 1; \
             trace+='c';return target}}); \
         let src=new Proxy({}, {get(t,k,r){if(r!==src)throw 2; \
             if(k===Symbol.iterator){trace+='i'; return undefined} \
             if(k==='length'){trace+='l';return 2};trace+=k;return k}}); \
         Reflect.get=undefined; \
         Uint8Array.from.call(C,src)===target && trace==='ilc01' && target[1]===1",
    );
    check(
        "let n=0,src={};src[Symbol.iterator]=function(){return { \
             next(){n++;return {get value(){throw 7}}},return(){throw 3}}}; \
         let hit=false; try{Uint8Array.from.call(function(){throw 2},src)}catch(e){hit=e===7} \
         hit && n===1",
    );
}
