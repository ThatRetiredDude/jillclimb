//! Notifications of aliased shared locations through the public async API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Realm, Resource, Value, compile};
use jillclimb_snapshot_examples::{Encoding, Output};

/// Count conversion may register and notify new waits. An omitted
/// count is unlimited, but an object returning undefined means zero.
#[test]
fn count_and_reentry() {
    for policy in [Policy::default(), Policy::permissive()] {
        let script =
            |src: &str| run(compile(&Local, src, CompileOptions::default(), &policy)).unwrap();
        let program = script(
            "var b=new SharedArrayBuffer(4), a=new Int32Array(b), effects=''; \
             function wait(k){var w=Atomics.waitAsync(a,0,0); if(!w.async)throw 1;\
             w.value.then(function(v){if(v==='ok')effects+=k;});} \
             wait('A');wait('B'); \
             var empty=Atomics.notify(a,0,{valueOf:()=>undefined}); \
             var count={valueOf:function(){if(Atomics.notify(a,0,1)!==1)throw 2; wait('C');return 1.5;}}; \
             var n=Atomics.notify(a,0,count); \
             var no=Atomics.notify(a,0,-Infinity), last=Atomics.notify(a,0,undefined); \
             empty===0 && no===0 && n===1 && last===1 && effects==='' && Atomics.notify(a,0)===0",
        );
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
        for _ in 0..3 {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(
            run(realm.execute(&script("effects==='ABC'"))).unwrap(),
            Value::Boolean(true)
        );
    }
}

/// Infinite waits are dormant until notification. Growth, aliases of
/// different integer widths and restored job queues preserve FIFO order.
#[test]
fn pending_snapshots() {
    let base = Policy::default();
    let script = |src: &str| run(compile(&Local, src, CompileOptions::default(), &base)).unwrap();
    let setup = script(
        "var b=new SharedArrayBuffer(16,{maxByteLength: 32}), a=new Int32Array(b), \
         z=new BigInt64Array(b,8), log='', one=Atomics.waitAsync(a,2,0,Infinity), two=Atomics.waitAsync(z,0,0n,NaN); \
         one.value.then(function(v){if(v==='ok')log+='A';}); \
         two.value.then(function(v){if(v==='ok')log+='B';}); \
         b.grow(32); var zero=Atomics.notify(a,3), first=Atomics.notify(z,0,1); \
         one.async===true && two.async===true && one.value instanceof Promise && two.value instanceof Promise && \
         one.value!==two.value && zero===0 && first===1 && log===''",
    );
    let notify = script(
        "Promise.resolve().then(function(){log+='X';}); \
         var second=Atomics.notify(a,2,Infinity); \
         second===1 && Atomics.notify(z,0)===0 && b.byteLength===32 && log===''",
    );
    let read = script("log==='AXB' && one.value!==two.value");
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let live = Realm::new(&Local, &policy);
            assert_eq!(run(live.execute(&setup)).unwrap(), Value::Boolean(true));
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
                assert_eq!(run(realm.execute(&notify)).unwrap(), Value::Boolean(true));
                for _ in 0..3 {
                    assert!(run(realm.run_next_job()).unwrap());
                }
                assert!(!run(realm.run_next_job()).unwrap());
                assert_eq!(run(realm.execute(&read)).unwrap(), Value::Boolean(true));
            }
            let mut left = Output::new(encoding);
            let mut right = Output::new(encoding);
            let a = live.snapshot(&mut left).unwrap();
            let b = restored.snapshot(&mut right).unwrap();
            assert_eq!(left.bytes(), right.bytes());
            for resource in [Resource::MemoryBytes, Resource::Fuel, Resource::Jobs] {
                assert_eq!(a.budget().used(resource), b.budget().used(resource));
            }
        }
    }
}
