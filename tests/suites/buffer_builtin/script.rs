//! Buffer coercions and species construction through public execution.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Realm, Value, compile};

fn check(source: &str) {
    let p = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let result = run(realm.execute(&p)).unwrap_or_else(|e| panic!("{source} {e:?}"));
        assert_eq!(result, Value::Boolean(true), "{source}");
    }
}

/// Constructing either brand reads length, the maximum property, its
/// value and the new target's prototype in order.
#[test]
fn constructor_order() {
    for ctor in ["ArrayBuffer", "SharedArrayBuffer"] {
        let source = "var C=BRAND, p=C.prototype, log='', target=C.bind(null); \
             Object.defineProperty(target,'prototype',{get:function(){log+='p';return p;}}); \
             var n={valueOf:function(){log+='n';return 2;}}; \
             var opt={get maxByteLength(){log+='g';return {valueOf:function(){log+='m';return 9;}};}}; \
             var b=Reflect.construct(C,[n,opt],target); \
             log==='ngmp' && Object.getPrototypeOf(b)===p && b.byteLength===2 && b.maxByteLength===9";
        check(&source.replace("BRAND", ctor));
    }
    check(
        "var n=0, target=ArrayBuffer.bind(null); \
         Object.defineProperty(target,'prototype',{get:function(){throw 99;}}); \
         try{Reflect.construct(ArrayBuffer,[3,{maxByteLength: 2}],target);}catch(e){if(e instanceof RangeError)n++;} \
         try{new ArrayBuffer(-1,{get maxByteLength(){throw 8;}});}catch(e){if(e instanceof RangeError)n++;} \
         try{new ArrayBuffer(0,{get maxByteLength(){throw 5;}});}catch(e){if(e===5)n++;} \
         n===3 && new ArrayBuffer(0,{maxByteLength:{valueOf:()=>undefined}}).resizable && \
         !new ArrayBuffer(0,{maxByteLength: undefined}).resizable",
    );
}

/// Numeric conversion can mutate the source. Growth, resize and
/// transfer recheck the live extent and detachment after conversion.
#[test]
fn nested_mutation() {
    check(
        "var b=new ArrayBuffer(1,{maxByteLength: 4}), a=new Uint8Array(b); \
         var t=b.transfer({valueOf:function(){b.resize(2);a[1]=42;return 3;}}); \
         b.detached && a.length===0 && t.resizable && t.maxByteLength===4 && \
         t.byteLength===3 && new Uint8Array(t)[1]===42 && new Uint8Array(t)[2]===0 && \
         t.transferToFixedLength({valueOf:()=>undefined}).byteLength===0",
    );
    check(
        "var b=new ArrayBuffer(2,{maxByteLength: 2}), n=0, bad={valueOf:function(){throw 6;}}; \
         try{b.resize({valueOf:function(){b.transfer();return 1;}});}catch(e){if(e instanceof TypeError)n++;} \
         try{b.transfer(bad);}catch(e){if(e===6)n++;} \
         try{b.slice(bad);}catch(e){if(e instanceof TypeError)n++;} \
         try{(new ArrayBuffer(1)).resize(bad);}catch(e){if(e instanceof TypeError)n++;} n===4",
    );
    check(
        "var b=new SharedArrayBuffer(1,{maxByteLength: 5}), n=0; \
         try{b.grow({valueOf:function(){b.grow(4);return 2;}});}catch(e){if(e instanceof RangeError)n++;} \
         try{ArrayBuffer.prototype.transfer.call(b,{valueOf:function(){throw 8;}});}catch(e){if(e instanceof TypeError)n++;} \
         n===2 && b.byteLength===4",
    );
}

/// Numeric bounds use the original length. Shrinking or growing at
/// either bound changes the bytes available when copying.
#[test]
fn slice_extent() {
    check(
        "var b=new ArrayBuffer(6,{maxByteLength: 9}), a=new Uint8Array(b);a[2]=17; \
         var t=b.slice({valueOf:function(){b.resize(3);return -4;}},-1); \
         t.byteLength===3 && !t.resizable && new Uint8Array(t)[0]===17 && \
         new Uint8Array(t)[1]===0 && b.slice(0,{valueOf:()=>undefined}).byteLength===0",
    );
    check(
        "var b=new ArrayBuffer(6,{maxByteLength: 9}); \
         var t=b.slice(4,{valueOf:function(){b.resize(1);return 6;}}); \
         t.byteLength===2 && new Uint8Array(t)[0]===0",
    );
    check(
        "var b=new SharedArrayBuffer(2,{maxByteLength: 4}), a=new Uint8Array(b); \
         var t=b.slice({valueOf:function(){b.grow(4);a[1]=15;return -1;}}); \
         t instanceof SharedArrayBuffer && !t.growable && t.byteLength===1 && new Uint8Array(t)[0]===15",
    );
}

/// A custom result may be larger and prefilled. Shrinking the source
/// during construction must leave the uncopied bytes untouched.
#[test]
fn species_effects() {
    check(
        "var b=new ArrayBuffer(5,{maxByteLength: 9}), a=new Uint8Array(b), \
         dest=new ArrayBuffer(5), v=new Uint8Array(dest), log='', c={}; \
         v[1]=8;v[2]=7;v[4]=6; \
         Object.defineProperty(b,'constructor',{get:function(){if(this===b)log+='c';return c;}}); \
         Object.defineProperty(c,Symbol.species,{get:function(){if(this===c)log+='s'; \
         return function(n){log+=n;b.resize(2);a[1]=42;return dest;};}}); \
         var t=b.slice({valueOf:function(){log+='i';return 1;}},{valueOf:function(){log+='e';return 4;}}); \
         t===dest && log==='iecs3' && v[0]===42 && v[1]===8 && v[2]===7 && v[4]===6",
    );
    check(
        "var b=new ArrayBuffer(1), n=0; \
         b.constructor={};b.constructor[Symbol.species]=function(){throw 38;}; \
         try{b.slice({valueOf:function(){b.transfer();return 0;}});}catch(e){n=e;} n===38",
    );
    check(
        "var b=new SharedArrayBuffer(1), t=new SharedArrayBuffer(2), a=new Uint8Array(t); \
         a[1]=9;new Uint8Array(b)[0]=7;b.constructor={}; \
         b.constructor[Symbol.species]=function(n){if(n!==1)throw 3;return t;}; \
         b.slice()===t && a[0]===7 && a[1]===9",
    );
}

/// Species results must have matching slots, enough bytes and distinct
/// backing. An arrow cannot execute as a constructor.
#[test]
fn invalid_species() {
    check(
        "var b=new ArrayBuffer(2), d=new ArrayBuffer(2);d.transfer(); \
         var caught=0, c={}; b.constructor=c; \
         function reject(x){c[Symbol.species]=x;try{b.slice();}catch(e){if(e instanceof TypeError)caught++;}} \
         reject(function(){return b;});reject(function(){return d;}); \
         reject(function(){return new ArrayBuffer(1);});reject(function(){return new SharedArrayBuffer(2);}); \
         reject(function(){return {};});reject(()=>{throw 7;});reject(8); \
         reject(function(){b.transfer();return new ArrayBuffer(2);});caught===8",
    );
    check(
        "var b=new SharedArrayBuffer(0), n=0; b.constructor={}; \
         b.constructor[Symbol.species]=function(){return b;}; \
         try{b.slice();}catch(e){if(e instanceof TypeError)n++;} \
         b.constructor[Symbol.species]=ArrayBuffer; \
         try{b.slice();}catch(e){if(e instanceof TypeError)n++;} n===2",
    );
}

/// Nested length conversions use guest frames on a bounded native stack.
#[test]
fn nested_conversions() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(
                "var n=64, arg={valueOf:function(){if(n){n--;return new ArrayBuffer(arg).byteLength;}return 3;}}; \
                 new ArrayBuffer(arg).byteLength===3 && n===0",
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Proxy-backed options and constructor properties observe the original
/// receiver. A throwing trap must prevent any subsequent reads.
#[test]
fn proxy_reads() {
    check(
        "var log='', opt=new Proxy({}, {get:function(o,k,r){if(k==='maxByteLength'&&r===opt)log+='o';return 3;}}); \
         var target=new Proxy(ArrayBuffer.bind(null),{get:function(o,k,r){if(k==='prototype'&&r===target)log+='p';return ArrayBuffer.prototype;}}); \
         var b=Reflect.construct(ArrayBuffer,[2,opt],target); \
         var c=new Proxy({}, {get:function(o,k,r){if(k===Symbol.species&&r===c)log+='s';throw 8;}}); \
         b.constructor=c;try{b.slice();}catch(e){if(e===8)log+='x';}log==='opsx' && b.resizable",
    );
}

/// A prototype getter may revoke its own proxy. A primitive return
/// requires realm lookup, whereas a returned object is already usable.
#[test]
fn revoked_prototype() {
    for ctor in ["ArrayBuffer", "SharedArrayBuffer"] {
        let source = "var C=BRAND, result={}, count=0; \
             function make(v){var h=Proxy.revocable(C.bind(null), {get:function(){h.revoke();return v;}}); \
             return Reflect.construct(C,[0],h.proxy);} \
             try{make(2);}catch(e){if(e instanceof TypeError)count++;} \
             count===1 && Object.getPrototypeOf(make(result))===result";
        check(&source.replace("BRAND", ctor));
    }
}

/// A fixed buffer rejects without coercion. For a resizable buffer,
/// `ToIndex` rejects infinity or a negative result before detachment.
#[test]
fn resize_index_errors() {
    check(
        "var b=new ArrayBuffer(1,{maxByteLength: 3}), log=''; \
         try{b.resize(Infinity);}catch(e){if(e instanceof RangeError && b.byteLength===1)log+='i';} \
         var arg={valueOf:function(){log+='v';b.transfer();return -1;}}; \
         try{new ArrayBuffer(1).resize(arg);}catch(e){if(e instanceof TypeError)log+='f';} \
         try{b.resize(arg);}catch(e){if(e instanceof RangeError && b.detached)log+='r';} \
         log==='ifvr'",
    );
}

/// Species selects a destination using the original length. Shrinking
/// away every source byte leaves the destination untouched, but the
/// destination must still fit the entire original request.
#[test]
fn species_removes_source_range() {
    check(
        "function slice(remaining, end, size) {
            let source = new ArrayBuffer(6, {maxByteLength: 6});
            let dest = new ArrayBuffer(size), bytes = new Uint8Array(dest);
            bytes.fill(42);
            source.constructor = {};
            source.constructor[Symbol.species] = function(n) {
                if (n !== end - 2) throw 5;
                source.resize(remaining);
                return dest;
            };
            let ok;
            try { ok = source.slice(2, end) === dest && size >= end - 2 }
            catch (e) { ok = e instanceof TypeError && size < end - 2 }
            return ok && source.byteLength === remaining && bytes.every(x => x === 42);
        }
        slice(1, 5, 4) && slice(2, 5, 3) && slice(6, 2, 1) && slice(0, 5, 2)",
    );
}
