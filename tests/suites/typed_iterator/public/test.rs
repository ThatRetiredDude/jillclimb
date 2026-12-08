//! Test live typed array iteration through the public embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Realm, Value, compile};

fn check(source: &str) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("{source} failed compilation with {e}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let value = run(realm.execute(&program))
            .unwrap_or_else(|e| panic!("{source} failed execution with {e}"));
        assert_eq!(value, Value::Boolean(true), "{source}");
    }
}

/// Typed and borrowed methods share the iterator prototype. Neither
/// consults an own length getter or loses updates through an alias.
#[test]
fn borrowed_methods() {
    check(
        "let b=new ArrayBuffer(2), view=new DataView(b), a=new Uint8Array(b);
         Object.defineProperty(a,'length',{get:function(){throw 17}});
         let values=a[Symbol.iterator](), entries=Array.prototype.entries.call(a);
         let keys=a.keys(), ordinary=[19].values();
         view.setUint8(0,42);
         let item=entries.next().value;
         values.next===ordinary.next && values.next().value===42 && keys.next().value===0
            && item[0]===0 && item[1]===42 && ordinary.next().value===19",
    );
}

/// Live bounds can fail then recover without advancing; an iterator
/// that has finished stays finished even following buffer detachment.
#[test]
fn resize_and_detach() {
    check(
        "let b=new ArrayBuffer(3,{ maxByteLength: 8 }), a=new Uint8Array(b,1,2);
         let keys=a.keys();
         let first=keys.next().value;
         b.resize(2);
         let oob=false, creation=false;
         try { keys.next() } catch(e) { oob=e instanceof TypeError }
         try { a.keys() } catch(e) { creation=e instanceof TypeError }
         let borrowed=Array.prototype.keys.call(a);
         b.resize(4);
         let second=keys.next().value, ended=keys.next().done;
         b.transfer();
         let detached=false;
         try { borrowed.next() } catch(e) { detached=e instanceof TypeError }
         first===0 && second===1 && ended && keys.next().done && oob && creation && detached",
    );
}

/// An automatic-length view observes buffer growth until the first
/// exhausted read clears the iterated object.
#[test]
fn tracking_growth() {
    check(
        "let b=new ArrayBuffer(1,{ maxByteLength: 4 });
         let it=new Uint8Array(b).values();
         let first=it.next();
         b.resize(2);
         let second=it.next(), end=it.next();
         b.resize(3);
         first.value===0 && second.value===0 && end.done && it.next().done",
    );
}

/// A newly interned integer and an entry object survive publication
/// with the expected sign on a small native stack in both policies.
#[test]
fn integer_entries() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            check(
                "let b=new ArrayBuffer(8), view=new DataView(b);
             view.setInt32(0,-1,true); view.setInt32(4,-1,true);
             let signed=new BigInt64Array(b).entries().next().value;
             let unsigned=new BigUint64Array(b).values().next().value;
             signed[0]===0 && signed[1]===-1n && unsigned===18446744073709551615n",
            )
        })
        .unwrap()
        .join()
        .unwrap();
}
