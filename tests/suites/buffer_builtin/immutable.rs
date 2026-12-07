//! Proposed immutable buffer operations through public execution.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Realm, Resource, Value, compile};
use jillclimb_snapshot_examples::{Encoding, Output};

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

/// The immutable methods use the intrinsic prototype, even when
/// ordinary species lookup would throw. Mutable copies are independent.
#[test]
fn immutable_methods() {
    check(
        "var proto=ArrayBuffer.prototype, b=new ArrayBuffer(4,{maxByteLength: 6}), a=new Uint8Array(b); \
         a[1]=9;a[3]=8;Object.defineProperty(b,'constructor',{get:function(){throw 1;}}); \
         var x=b.sliceToImmutable(-3,-1), t=b.transferToImmutable(8), z=x.sliceToImmutable(), y=t.slice(); \
         new Uint8Array(y)[1]=5; \
         b.detached && !b.immutable && a.length===0 && t.immutable && !t.resizable && t.maxByteLength===8 && \
         t.byteLength===8 && !t.detached && new Uint8Array(t).join()==='0,9,0,8,0,0,0,0' && \
         x.immutable && x.byteLength===2 && z!==x && z.immutable && new Uint8Array(z)[0]===9 && \
         !y.immutable && Object.getPrototypeOf(x)===proto && Object.getPrototypeOf(t)===proto",
    );
    check(
        "var p=ArrayBuffer.prototype, get=Object.getOwnPropertyDescriptor(p,'immutable'); \
         var b=new SharedArrayBuffer(0), n=0; \
         try{get.get.call(b);}catch(e){if(e instanceof TypeError)n++;} \
         try{p.sliceToImmutable.call(b);}catch(e){if(e instanceof TypeError)n++;} \
         try{p.transferToImmutable.call(b);}catch(e){if(e instanceof TypeError)n++;} \
         n===3 && get.set===undefined && get.get.length===0 && p.sliceToImmutable.length===2 && \
         p.transferToImmutable.length===0 && !new ArrayBuffer(0).immutable",
    );
}

/// The immutable slice checks the original end against the current
/// length, including an empty interval. It never consults species.
#[test]
fn immutable_slice_bounds() {
    check(
        "var b=new ArrayBuffer(6,{maxByteLength: 9}),n=0; \
         var end={valueOf:function(){b.resize(1);return 4;}}; \
         try{b.sliceToImmutable(5,end);}catch(e){if(e instanceof RangeError)n++;} \
         b.resize(6);try{b.sliceToImmutable(0,end);}catch(e){if(e instanceof RangeError)n++;} \
         b.resize(6);var ok=b.sliceToImmutable(5,{valueOf:function(){b.resize(1);return 1;}}); \
         n===2 && ok.immutable && ok.byteLength===0 && !b.detached",
    );
    check(
        "var b=new ArrayBuffer(3),log=''; \
         var first={valueOf:function(){log+='i';b.transfer();return 0;}}; \
         var end={valueOf:function(){log+='e';return 0;}}; \
         try{b.sliceToImmutable(first,end);}catch(e){if(e instanceof TypeError)log+='d';} \
         try{b.sliceToImmutable(first,end);}catch(e){if(e instanceof TypeError)log+='d';} log==='iedd'",
    );
}

/// Immutable transfers reject after index conversion. No immutable
/// species destination can accept a slice, including an empty one.
#[test]
fn immutable_transfer_order() {
    check(
        "var b=new ArrayBuffer(3), log='', t=b.transferToImmutable({valueOf:()=>undefined}); \
         var arg={valueOf:function(){log+='i';return 0;}}; \
         try{t.transfer(arg);}catch(e){if(e instanceof TypeError)log+='t';} \
         try{t.transferToFixedLength(arg);}catch(e){if(e instanceof TypeError)log+='f';} \
         try{t.transferToImmutable(-1);}catch(e){if(e instanceof RangeError)log+='r';} \
         try{t.resize(arg);}catch(e){if(e instanceof TypeError)log+='x';} \
         b=new ArrayBuffer(0);b.constructor={}; b.constructor[Symbol.species]=function(){return t;}; \
         try{b.slice();}catch(e){if(e instanceof TypeError)log+='s';} \
         t.immutable && !t.detached && t.byteLength===0 && log==='itifrxs'",
    );
}

/// Writes to immutable aliases reject before coercion or options.
/// Atomic loads and codec encoders still observe the original bytes.
#[test]
fn immutable_view_writes() {
    check(
        "var m=new ArrayBuffer(8);new Uint8Array(m)[0]=11;var b=m.transferToImmutable(); \
         var a=new Uint8Array(b), d=new DataView(b), n=0, bad={valueOf:function(){throw 1;}}; \
         try{d.setInt32(bad,bad);}catch(e){if(e instanceof TypeError)n++;} \
         try{d.setBigInt64(bad,bad);}catch(e){if(e instanceof TypeError)n++;} \
         try{a.setFromBase64('AQ==',{get alphabet(){throw 2;}});}catch(e){if(e instanceof TypeError)n++;} \
         try{a.setFromHex('');}catch(e){if(e instanceof TypeError)n++;} \
         n===4 && a.toHex()==='0b00000000000000' && a.toBase64()==='CwAAAAAAAAA=' && d.getUint8(0)===11",
    );
    check(
        "var b=new ArrayBuffer(8).transferToImmutable(),a=new Int32Array(b),z=new BigInt64Array(b); \
         var bad={valueOf:function(){throw 7;}},n=0; \
         var methods=[Atomics.store,Atomics.add,Atomics.sub,Atomics.and,Atomics.or,Atomics.xor,Atomics.exchange,Atomics.compareExchange]; \
         for(var i=0;i<methods.length;i++){var method=methods[i]; \
         try{method(a,bad,bad,bad);}catch(e){if(e instanceof TypeError)n++;} \
         try{method(z,bad,bad,bad);}catch(e){if(e instanceof TypeError)n++;}} \
         n===16 && Atomics.load(a,0)===0 && Atomics.load(z,0)===0n && Atomics.notify(a,0)===0",
    );
}

/// A queued reaction after restore sees the same immutable alias,
/// throws before writes and consumes the same budget as uninterrupted work.
#[test]
fn restored_aliases() {
    let policy = Policy::default();
    let script = |src: &str| run(compile(&Local, src, CompileOptions::default(), &policy)).unwrap();
    let setup = script(
        "var b=new ArrayBuffer(8), source=new Uint8Array(b);source[1]=7; \
         var t=b.transferToImmutable(), v=new DataView(t), a=new Uint8Array(t), log=''; \
         Promise.resolve().then(function(){try{v.setUint8(1,3);}catch(e){if(e instanceof TypeError)log+='d';} \
         try{Atomics.store(a,1,5);}catch(e){if(e instanceof TypeError)log+='s';}});",
    );
    let read = script(
        "log==='ds' && b.detached && !b.immutable && source.length===0 && t.immutable && \
         v.buffer===t && a.buffer===t && a[1]===7 && v.getUint8(1)===7",
    );
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let live = Realm::new(&Local, &policy);
            run(live.execute(&setup)).unwrap();
            let mut stream = Output::new(encoding);
            let checkpoint = live.snapshot(&mut stream).unwrap();
            let restored = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut stream.input(),
            ))
            .unwrap();
            for realm in [&live, &restored] {
                assert!(run(realm.run_next_job()).unwrap());
                assert!(!run(realm.run_next_job()).unwrap());
                assert_eq!(run(realm.execute(&read)).unwrap(), Value::Boolean(true));
            }
            let mut left = Output::new(encoding);
            let mut right = Output::new(encoding);
            let a = live.snapshot(&mut left).unwrap();
            let b = restored.snapshot(&mut right).unwrap();
            assert_eq!(left.bytes(), right.bytes());
            for resource in [Resource::Fuel, Resource::MemoryBytes, Resource::Jobs] {
                assert_eq!(a.budget().used(resource), b.budget().used(resource));
            }
        }
    }
}
