//! Ordinary, overlapping and unaligned guest accesses to external storage.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::io;
use std::pin::pin;
use std::sync::Barrier;
use std::sync::atomic::AtomicU64;
use std::task::{Context, Waker};
use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Capability, CompileOptions, ExecutionError, Fault, Policy, Program, Realm, SharedId,
    SharedMemory, Value, compile,
};
use jillclimb_shared_probe::{Action, Probe, Purpose};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Resume {
    Complete,
    Cancel,
    Revoke,
    Retarget,
    Drop,
}

fn script(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("{source} {e:?}"))
}

fn bind(realm: &Realm<'_, Probe<'_>>, name: &str, key: u64) {
    let declaration = script(&format!(
        "var {name}=new SharedArrayBuffer(32,{{maxByteLength:64}}); {name}"
    ));
    let Some(id) = run(realm.execute_object(&declaration)).unwrap() else {
        panic!("expected shared buffer")
    };
    jillclimb_host::run(realm.bind_shared(id, SharedId::new(key))).unwrap();
}

fn check(realm: &Realm<'_, Probe<'_>>, source: &str) {
    let result = run(realm.execute(&script(source))).unwrap_or_else(|e| panic!("{source} {e:?}"));
    assert_eq!(result, Value::Boolean(true), "{source}");
}

fn blocks(test: impl Fn(&SharedMemory<'_>, &SharedMemory<'_>, &Policy)) {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut a = [const { AtomicU64::new(0) }; 8];
        let mut b = [const { AtomicU64::new(0) }; 8];
        let first = SharedMemory::new(&mut a, 32, Some(64)).unwrap();
        let second = SharedMemory::new(&mut b, 32, Some(64)).unwrap();
        test(&first, &second, &policy);
    }
}

/// On one shared block, set clones its source, slice reads preceding
/// writes and copyWithin reverses direction only for right overlap.
#[test]
fn alias_order() {
    blocks(|first, second, policy| {
        let host = Probe::new(first, second);
        let realm = Realm::new(&host, policy);
        bind(&realm, "a", 0);
        bind(&realm, "b", 1);
        check(
            &realm,
            "
            var v=new Uint16Array(a,2,5), w=new Uint16Array(b,2,4);
            v.set(new Uint16Array([11,22,33,44,55]));
            v.set(w,1);
            a!==b && v.join() === '11,11,22,33,44'",
        );
        check(
            &realm,
            "
            v.copyWithin(0,2,5);
            v.copyWithin(2,1,4);
            v.reverse();
            v.join() === '33,44,33,33,22'",
        );
        check(
            &realm,
            "
            var owner={}; v.constructor=owner;
            owner[Symbol.species]=function(n){return new Uint16Array(b,4,n);};
            v.slice(0,4).join() === '33,33,33,33'",
        );
        // The first 16-bit write overwrites the next source byte. Only
        // the set operation sees the initially captured value 7 there.
        check(
            &realm,
            "
            var narrow=new Uint8Array(a,0,2), wide=new Uint16Array(b,0,2);
            narrow[0]=8; narrow[1]=7; wide.set(narrow);
            var saved=wide[1];
            narrow[1]=7;
            narrow.constructor=owner;
            owner[Symbol.species]=function(n){return wide;};
            narrow.slice()===wide && saved===7 && wide[0]===8 && wide[1]===0",
        );
    });
}

/// `SetTypedArrayFromTypedArray` clones a common block before conversion,
/// even when the element sizes agree and only signedness differs.
#[test]
fn overlapping_signed_conversion() {
    blocks(|first, second, policy| {
        let host = Probe::new(first, second);
        let realm = Realm::new(&host, policy);
        bind(&realm, "a", 0);
        bind(&realm, "b", 1);
        for target in ["a", "b"] {
            check(
                &realm,
                &format!(
                    "var x=new Int8Array(a,0,2), y=new Uint8Array({target},1,2);
                          x.set([-1,2]); y.set(x); y[0]===255 && y[1]===2"
                ),
            );
        }
    });
}

/// Shared species reject an aliased data block, including an empty slice.
/// A distinct block receives only the requested prefix.
#[test]
fn shared_species() {
    blocks(|first, second, policy| {
        let host = Probe::new(first, second);
        let realm = Realm::new(&host, policy);
        bind(&realm, "a", 0);
        bind(&realm, "b", 1);
        bind(&realm, "c", 2);
        check(
            &realm,
            "
            var input=new Uint8Array(a), output=new Uint8Array(c), owner={};
            input.set([1,2,3,4],6); output.fill(9);
            var independent=a.slice(7,10);
            a.constructor=owner;
            owner[Symbol.species]=function(){return b;};
            var rejected=false;
            try { a.slice(7,7); } catch(e) { rejected=e instanceof TypeError; }
            owner[Symbol.species]=function(){return c;};
            var result=a.slice(7,10); input[7]=99;
            rejected && result===c && new Uint8Array(independent).toHex()==='020304'
              && output.subarray(0,5).toHex()==='0203040909'",
        );
    });
}

/// Crossing word boundaries preserves endian order, negative zero, raw
/// NaN payloads and `BigInt` bits in typed copies. Growth preserves aliases.
#[test]
fn raw_and_numeric_transfers() {
    blocks(|first, second, policy| {
        let host = Probe::new(first, second);
        let realm = Realm::new(&host, policy);
        bind(&realm, "a", 0);
        bind(&realm, "b", 1);
        bind(&realm, "c", 2);
        check(
            &realm,
            "
            var d=new DataView(a,3), e=new DataView(b);
            d.setBigUint64(4,0x0102030405060708n);
            d.setFloat64(12,-0,true); b.grow(41);
            d.setUint16(36,0xbada);
            d.byteLength===38 && e.getBigUint64(7,true)===0x0807060504030201n
              && Object.is(e.getFloat64(15,true),-0) && e.getUint16(39)===0xbada",
        );
        check(
            &realm,
            "
            var bits=new Uint32Array(a,4,2), floats=new Float32Array(b,4,2);
            bits[0]=0x7fa00007;
            var out=new Float32Array(c,0,2); out.set(floats);
            var priv=new Float32Array(floats), cut=floats.slice(0,1);
            new Uint32Array(c)[0]===0x7fa00007 && new Uint32Array(priv.buffer)[0]===0x7fa00007
              && new Uint32Array(cut.buffer)[0]===0x7fa00007",
        );
        check(
            &realm,
            "
            var s=new BigInt64Array(a,0,3), u=new BigUint64Array(c,0,3);
            s.fill(-1n); s[0]=-3n; s[2]=2n; u.set(s); u.sort();
            var copy=new BigInt64Array(u);
            u[0]===2n && copy[1]===-3n && copy[2]===-1n",
        );
    });
}

/// A malformed suffix commits the valid prefix at the view's offset.
/// Encoding an empty view or an incomplete final group reads no extra byte.
#[test]
fn codecs() {
    blocks(|first, second, policy| {
        let host = Probe::new(first, second);
        let realm = Realm::new(&host, policy);
        bind(&realm, "a", 0);
        check(
            &realm,
            "
            var all=new Uint8Array(a), part=new Uint8Array(a,7,5), count=0;
            all.fill(9);
            try {part.setFromHex('0123xx')}catch(e){if(e instanceof SyntaxError)count++}
            var prefix=part.toHex();
            try {part.setFromBase64('AQID?')}catch(e){if(e instanceof SyntaxError)count++}
            var pair=new Uint8Array(a,10,2);
            var status=pair.setFromBase64('+/8=');
            count===2 && prefix==='0123090909' && part.toHex()==='010203fbff'
              && part.toBase64()==='AQID+/8=' && pair.toBase64({omitPadding:true})==='+/8'
              && status.written===2 && all[6]===9 && all[12]===9
              && new Uint8Array(a,7,0).toHex()===''",
        );
    });
}

/// Neighboring writes share two physical words. No bulk update can
/// republish stale neighbors. A distinct grant is the isolation control.
#[test]
fn racing_neighbors() {
    let left = script(
        "
        var v=new Uint16Array(a,0,3), ok=true;
        for(let i=1;i<=127;i++) {
            v.fill(i); v.reverse(); v.copyWithin(1,0);
            if(v[0]!==i || v[1]!==i || v[2]!==i)ok=false;
        }
        ok",
    );
    let right = script(
        "
        var d=new DataView(a), v=new Uint8Array(a,14,2), ok=true;
        for(let i=1;i<=127;i++){
            d.setFloat64(6,i,true); v.setFromHex('abef');
            if(d.getFloat64(6,true)!==i || v.toHex()!=='abef')ok=false;
        }
        ok",
    );
    for right_key in [1, 2] {
        blocks(|first, second, policy| {
            let barrier = Barrier::new(2);
            let worker = |key, program: &Program<Vec<u8>>| {
                let host = Probe::new(first, second);
                let realm = Realm::new(&host, policy);
                bind(&realm, "a", key);
                barrier.wait();
                assert_eq!(run(realm.execute(program)).unwrap(), Value::Boolean(true));
            };
            thread::scope(|scope| {
                let a = thread::Builder::new()
                    .stack_size(128 * 1024)
                    .spawn_scoped(scope, || worker(0, &left))
                    .unwrap();
                let b = thread::Builder::new()
                    .stack_size(128 * 1024)
                    .spawn_scoped(scope, || worker(right_key, &right))
                    .unwrap();
                a.join().unwrap();
                b.join().unwrap();
            });
            let host = Probe::new(first, second);
            let reader = Realm::new(&host, policy);
            bind(&reader, "a", 0);
            bind(&reader, "b", right_key);
            check(
                &reader,
                "new Uint16Array(a,0,3).join()==='127,127,127' && new DataView(b).getFloat64(6,true)===127 && new Uint8Array(b,14,2).toHex()==='abef'",
            );
            check(
                &reader,
                if right_key == 1 {
                    "new DataView(a).getFloat64(6,true)===127 && new Uint16Array(b)[2]===127"
                } else {
                    "new DataView(a).getFloat64(6,true)===0 && new Uint16Array(b)[2]===0"
                },
            );
        });
    }
}

/// Storage faults during prefix decoding or same-block cloning escape
/// guest handlers and leave both external stores unchanged.
#[test]
fn rejected_scratch() {
    for write in ["dst.set(src)", "dst.setFromHex('0afd12')"] {
        let operation = script(&format!("try{{ {write}; }}catch(e){{ false; }}"));
        for mode in [Action::Short, Action::Long, Action::Refuse] {
            blocks(|first, second, policy| {
                let host = Probe::new(first, second);
                let realm = Realm::new(&host, policy);
                bind(&realm, "a", 0);
                bind(&realm, "b", 1);
                check(
                    &realm,
                    "
                    var src=new Uint8Array(b,0,3),dst=new Uint8Array(a,1,3);
                    src.set([1,2,3]); dst[2]=4; true",
                );
                host.arm(Purpose::Buffer, mode);
                let error = run(realm.execute(&operation)).unwrap_err();
                match mode {
                    Action::Short | Action::Long => {
                        assert!(matches!(error, ExecutionError::Fault(Fault::Capacity)))
                    }
                    Action::Refuse => assert!(
                        matches!(error,ExecutionError::Fault(Fault::Host(e)) if e.kind()==io::ErrorKind::OutOfMemory)
                    ),
                    Action::Pause => panic!("expected an immediate request"),
                }
                let observer = Realm::new(&host, policy);
                bind(&observer, "a", 0);
                bind(&observer, "c", 2);
                check(
                    &observer,
                    "new Uint8Array(a,0,4).toHex()==='01020304' && new Uint32Array(c)[0]===0",
                );
            });
        }
    }
}

/// A pending clone transfers no authority and freezes no bytes. Resume
/// sees intervening writes, while loss of authority, cancellation and
/// drop before publication leave the other agent's writes intact.
#[test]
fn resumed_clone() {
    let copy = script("try{ dst.set(src); true } catch(e){ false }");
    for resume in [
        Resume::Complete,
        Resume::Cancel,
        Resume::Revoke,
        Resume::Retarget,
        Resume::Drop,
    ] {
        blocks(|first, second, policy| {
            let host = Probe::new(first, second);
            let realm = Realm::new(&host, policy);
            bind(&realm, "a", 0);
            bind(&realm, "b", 1);
            check(
                &realm,
                "
                var src=new Uint8Array(b,0,3),dst=new Uint8Array(a,1,3);
                src.set([1,2,3]); true",
            );
            let reader = Probe::new(first, second);
            let observer = Realm::new(&reader, policy);
            bind(&observer, "a", 0);
            bind(&observer, "c", 2);
            host.arm(Purpose::Buffer, Action::Pause);
            {
                let mut task = pin!(realm.execute(&copy));
                assert!(
                    task.as_mut()
                        .poll(&mut Context::from_waker(Waker::noop()))
                        .is_pending()
                );
                assert!(matches!(
                    run(realm.execute(&copy)),
                    Err(ExecutionError::Busy)
                ));
                check(
                    &observer,
                    "
                    var all=new Uint8Array(a,0,5);
                    var previous=all.toHex();
                    all[0]=7; all[4]=9;
                    previous==='0102030000'",
                );
                match resume {
                    Resume::Complete => assert_eq!(run(task).unwrap(), Value::Boolean(true)),
                    Resume::Cancel => {
                        host.cancel();
                        assert!(matches!(
                            run(task),
                            Err(ExecutionError::Fault(Fault::Cancelled))
                        ));
                    }
                    Resume::Revoke | Resume::Retarget => {
                        if resume == Resume::Revoke {
                            host.revoke();
                        } else {
                            host.retarget();
                        }
                        assert!(matches!(
                            run(task),
                            Err(ExecutionError::Fault(Fault::MissingCapability(
                                Capability::SharedMemory
                            )))
                        ));
                    }
                    Resume::Drop => {}
                }
            }
            check(
                &observer,
                if resume == Resume::Complete {
                    "all.toHex()==='0707020309' && new Uint32Array(c)[0]===0"
                } else {
                    "all.toHex()==='0702030009' && new Uint32Array(c)[0]===0"
                },
            );
        });
    }
}

/// Growth while storage is pending changes a tracking view's length, but
/// cannot enlarge a transfer already in progress. Resume on a different
/// thread and read the competing writes inside the captured range.
#[test]
fn growing_during_reservation() {
    for (operation, original) in [
        ("dst.set(src) === undefined", "27030404"),
        ("new Uint8Array(src).toHex() === '270304'", "01270304"),
        ("new Uint16Array(src).join() === '39,3,4'", "01270304"),
        ("src.toReversed().toHex() === '040327'", "01270304"),
        ("src.slice().toHex() === '270304'", "01270304"),
        ("src.with(1,100).toHex() === '276404'", "01270304"),
        // Growth during a nested reversal must not change which original
        // element -2 replaces. The value conversion sees the new elements.
        (
            "var trace = '', copy = src.with({
                 get valueOf() {
                     trace += src.toReversed().toHex();
                     return () => -2;
                 }
             }, { valueOf() { trace += 'v'; return src.at(3); } });
             trace === '040327v' && copy.toHex() === '272a04'",
            "01270304",
        ),
        // Index 3 exists by the time coercion finishes, but only a
        // subsequent lookup may use the new length.
        (
            "var inner, before = src.at({valueOf() {
                 inner = src.with(-2, 100);
                 return 3;
             }});
             inner.toHex() === '276404' && before === undefined && src.at(3) === 42",
            "01270304",
        ),
        (
            "var r=dst.setFromHex('11223344556677'); r.read===8 && r.written===4",
            "11223344",
        ),
        // Both sorts collect values before the comparator pauses. The
        // nested reverse sees the peer's write. Sorting in place must
        // preserve the new suffix beyond the original length.
        (
            "var reverse, copy;
             var same = src.sort((x, y) => {
                 if (!copy) copy = src.toSorted((i, j) => {
                     if (!reverse) reverse = src.toReversed();
                     return i - j;
                 });
                 return y - x;
             });
             reverse.toHex() === '040327' && copy.toHex() === '020304'
                 && same === src && same.toHex() === '0403022a2b000000'",
            "01040302",
        ),
    ] {
        let transfer = script(operation);
        blocks(|first, second, policy| {
            let host = Probe::new(first, second);
            let realm = Realm::new(&host, policy);
            bind(&realm, "a", 0);
            bind(&realm, "b", 1);
            check(
                &realm,
                "var src=new Uint8Array(a,29), dst=new Uint8Array(b,28);
                 dst.set([1,2,3,4]); src.length===3 && dst.length===4",
            );
            let peer = Probe::new(first, second);
            let writer = Realm::new(&peer, policy);
            bind(&writer, "w", 1);
            host.arm(Purpose::Buffer, Action::Pause);
            let mut task = pin!(realm.execute(&transfer));
            assert!(
                task.as_mut()
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending(),
                "{operation}"
            );
            check(
                &writer,
                "var tail=new Uint8Array(w,28);
                 w.grow(37); tail[1]=39; tail[4]=42; tail[5]=43;
                 tail.toHex()==='012703042a2b000000'",
            );
            thread::scope(|scope| {
                thread::Builder::new()
                    .stack_size(128 * 1024)
                    .spawn_scoped(scope, move || {
                        assert_eq!(run(task).unwrap(), Value::Boolean(true), "{operation}");
                    })
                    .unwrap();
            });
            check(&writer, &format!("tail.toHex()==='{original}2a2b000000'"));
            check(&realm, "src.length===8 && dst.length===9");
        });
    }
}
