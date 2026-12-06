//! Array iterator re-entry and exceptions through the public embedding API.
#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{CompileOptions, Policy, Realm, Value, compile};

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
