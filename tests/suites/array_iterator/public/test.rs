//! Array iterator re-entry and exceptions through the public embedding API.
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

/// An enclosing length read keeps its saved index and preserves completion
/// if a nested next call clears the iterated object.
#[test]
fn length_reentry() {
    check(
        "let inside=false;
         let source={0:42, get length(){
            if (inside) return 0;
            inside=true;
            return it.next().done ? 1 : 0
         }};
         let it=Array.prototype.values.call(source);
         let first=it.next();
         !first.done && first.value===42 && it.next().done",
    );
}

/// A throwing length conversion leaves the index alone. A subsequent index
/// getter sees the advanced cursor and can consume a second entry.
#[test]
fn elements_advance_before_access() {
    check(
        "let first=true, mark={}, caught=false, nested;
         let size={valueOf:function(){
            if (first) { first=false; throw mark }
            return 3
         }};
         let source={length:size, 1:7, 2:9};
         Object.defineProperty(source,'0',{get:function(){
            nested=it.next().value;
            throw this
         }});
         let it=Array.prototype.entries.call(source);
         try { it.next() } catch(e) { caught=e===mark }
         let second=false;
         try { it.next() } catch(e) { second=e===source }
         let final=it.next().value;
         caught && second && nested[0]===1 && nested[1]===7
            && final[0]===2 && final[1]===9 && it.next().done",
    );
}

/// Key iteration reads the current length without touching indexed getters.
#[test]
fn keys_ignore_values() {
    check(
        "let source={ length: 1 };
         Object.defineProperty(source,'0',{get:function(){throw 9}});
         let it=Array.prototype.keys.call(source);
         let first=it.next().value;
         source.length=2;
         first===0 && it.next().value===1 && it.next().done",
    );
}

/// Proxy traps observe an unadvanced cursor on length failure and an
/// advanced cursor on indexed access. Iteration never tests presence.
#[test]
fn intercepted_reads() {
    check(
        "var first=true, token={}, caught=0, second, it;
         var src=new Proxy({}, {
            has(){throw 7},
            get(t,k,r){
               if(r!==src)throw 6;
               if(k==='length'){
                   if(first){first=false;throw token}
                   return 2
               }
               if(k==='0'){second=it.next().value;throw src}
               if(k==='1')return 42;
               throw 5
            }
         });
         Reflect.get=function(){throw 4};
         it=Array.prototype.entries.call(src);
         try{it.next()}catch(e){if(e===token)caught++}
         try{it.next()}catch(e){if(e===src)caught++}
         caught===2 && second[0]===1 && second[1]===42 && it.next().done",
    );
}

/// A plain receiver may inherit integer-indexed elements. Its own
/// length is live and a missing inherited index yields undefined.
#[test]
fn inherited_typed_elements() {
    check(
        "var t=new Uint8Array(1);
         var src={ length: 2 }; Object.setPrototypeOf(src,t);
         var it=Array.prototype.values.call(src);
         t[0]=42;
         var a=it.next(),b=it.next();
         !a.done && a.value===42 && !b.done && b.value===undefined && it.next().done",
    );
}
