//! Slicing and construction through public bytecode execution.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Realm, Value, compile};

fn cases(programs: &[&str]) {
    for policy in [Policy::default(), Policy::permissive()] {
        for source in programs {
            let program = run(compile(&Local, source, CompileOptions::default(), &policy))
                .unwrap_or_else(|error| panic!("{source} {error:?}"));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(
                run(realm.execute(&program)).unwrap_or_else(|error| panic!("{source} {error:?}")),
                Value::Boolean(true),
                "{source}"
            );
        }
    }
}

/// The start and end conversions precede both getters. The new typed
/// array can have a different numeric element kind and extra elements.
#[test]
fn constructor_effects() {
    cases(&[
        "var a=new Int16Array([1, -9, 280, 0]), log='', owner={}; \
       var start={valueOf:function(){log+='a';return 1;}}; \
       var end={valueOf:function(){log+='b';return -1;}}; \
       Object.defineProperty(a, 'constructor',{get:function(){if(this===a)log+='c';return owner;}}); \
       Object.defineProperty(owner,Symbol.species,{get:function(){if(this===owner)log+='s'; \
           return function(n){if(n===2)log+='n';return new Uint8ClampedArray([5,6,7]);};}}); \
       var r=a.slice(start,end); log==='abcsn' && r.length===3 && r[0]===0 && r[1]===255 && r[2]===7",
        "var a=new BigInt64Array([1n,-1n]), owner={}; a.constructor=owner; \
       owner[Symbol.species]=BigUint64Array; var r=a.slice(-1); r[0]===18446744073709551615n",
        "var a=new Uint8Array([4,8]); var o={}; a.constructor=o; o[Symbol.species]=null; \
       var r=a.slice(); r.constructor===Uint8Array && r[1]===8 && r.buffer!==a.buffer",
    ]);
}

/// Custom constructors cannot substitute plain objects, incompatible
/// content types, invalid views, or a short copy.
#[test]
fn rejected_results() {
    cases(&[
        "var a=new Uint8Array([1,2]), n=0, o={}; a.constructor=o; \
        function check(f){o[Symbol.species]=f;try{a.slice();}catch(e){if(e instanceof TypeError)n++;}} \
        check(()=>a); check(function(){return {};}); check(BigInt64Array); \
        check(function(){return new Uint32Array(1);}); \
        check(function(){var b=new Uint8Array(2);b.buffer.transfer();return b;}); n===5",
        "var a=new Uint16Array(0), o={}, log=''; a.constructor=o; \
        Object.defineProperty(o,Symbol.species,{get:function(){throw 8;}}); \
        try{a.subarray({valueOf:function(){throw 4;}});}catch(e){log+=e;} \
        try{a.slice();}catch(e){log+=e;} log==='48'",
    ]);
}

/// Resize in a custom constructor changes the readable range. Nonempty
/// copies revalidate the whole source after construction.
#[test]
fn current_bounds() {
    cases(&[
        "var b=new ArrayBuffer(4,{ maxByteLength: 8}), a=new Uint8Array(b); a[1]=5; \
        var o={}; a.constructor=o; o[Symbol.species]=function(n){if(n!==3)throw n;b.resize(2);return new Int8Array([2,7,8]);}; \
        var r=a.slice(1); r[0]===5 && r[1]===7 && r[2]===8",
        "var a=new Uint8Array(2), o={};a.constructor=o; \
        o[Symbol.species]=function(n){a.buffer.transfer();return new Int8Array(n);}; \
        try{a.slice();false}catch(e){e instanceof TypeError}",
        "var a=new Uint8Array(2), o={};a.constructor=o; \
        o[Symbol.species]=function(n){a.buffer.transfer();return new Int8Array(n);}; \
        a.slice(2).length===0",
        "var b=new ArrayBuffer(4,{ maxByteLength: 8}), a=new Uint8Array(b); a[1]=7; \
        var r=a.slice({valueOf:function(){b.resize(2);return 1;}}); \
        r.length===3 && r[0]===7 && r[2]===0",
    ]);
}

/// Equal element types preserve raw encodings. Each new read sees the
/// preceding write when a species returns overlapping storage.
#[test]
fn overlap_and_nan_bits() {
    cases(&[
        "var a=new Uint16Array([11,22,33,44]), o={};a.constructor=o; \
        o[Symbol.species]=function(n){return new Uint16Array(a.buffer,2,n);}; \
        var r=a.slice(0,3); a[1]===11 && r[1]===11 && a[3]===11",
        "var a=new Uint8Array([8,7,6,5]), o={};a.constructor=o; \
        o[Symbol.species]=function(n){return new Uint16Array(a.buffer,0,n);}; \
        var r=a.slice(0,2);r[0]===8 && r[1]===0",
        "var bits=new Uint32Array([0x7fa00007]);var r=new Float32Array(bits.buffer).slice(); \
        new Uint32Array(r.buffer)[0]===0x7fa00007",
    ]);
}

/// A tracking subarray with no end passes two arguments. An explicit
/// end or fixed source adds a third, without imposing a minimum length.
#[test]
fn subarray_arguments() {
    cases(&[
        "var b=new ArrayBuffer(10,{ maxByteLength: 20}), a=new Uint16Array(b,2), o={}, log=''; a.constructor=o; \
        o[Symbol.species]=function(buffer,offset,n){if(buffer===b && offset===4)log+=arguments.length; \
          if(n===3)log+='f';return new Int8Array(0);}; \
        a.subarray(1);a.subarray(1,4); log==='23f'",
        "var b=new ArrayBuffer(8,{ maxByteLength: 10}), a=new Int16Array(b,4,2), o={};a.constructor=o; \
        b.resize(2); o[Symbol.species]=function(buffer,offset,n){if(buffer!==b || offset!==4 || n!==0)throw 1;return new Uint8Array(1);}; \
        a.subarray(-1).length===1",
        "var a=new Uint8Array(2),b=a.buffer,o={}; a.constructor=o; \
        o[Symbol.species]=function(buffer,offset,n){if(buffer!==b || offset!==1 || n!==1)throw n;return new Uint8Array(0);}; \
        a.subarray({valueOf:function(){b.transfer();return 1;}}).length===0",
    ]);
}

/// A species can issue another slice before the outer constructor
/// returns. Each pending copy lives in the metered guest frame stack.
#[test]
fn nested_species() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            cases(&["var a=new Int8Array([7]), o={}, n=140; a.constructor=o; \
              o[Symbol.species]=function(k){if(!n)return new Int8Array(k);n--;return a.slice();}; \
              var b=a.slice();n===0 && b!==a && b[0]===7"]);
        })
        .unwrap()
        .join()
        .unwrap();
}
