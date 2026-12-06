//! Array built-ins reached through compiled JavaScript.
#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{CompileOptions, Policy, Realm, Value, compile};

fn check(source: &str) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy))
        .unwrap_or_else(|e| panic!("{source} failed compilation with {e}"));
    let realm = Realm::new(&Local, &policy);
    let result =
        run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source} failed with {e}"));
    assert_eq!(result, Value::Boolean(true), "{source}");
}

/// A copied event queue retains its callbacks independently of edits to
/// the original. Slice also accepts the array-like arguments object.
#[test]
fn queue() {
    check(
        "let trace=0;function add(n){trace=10*trace+n} \
           function copy(){return Array.prototype.slice.call(arguments,1)} \
           let events=copy('name',function(){add(2)},function(){add(3)});\
           let saved=events.slice(); events.pop(); events.shift(); \
           saved.unshift(function(){add(1)}); saved.push(function(){add(4)});\
           while(saved.length){saved.shift()()} events.length===0 && trace===1234",
    );
}

/// Missing and present undefined elements differ for strict searches.
/// `SameValueZero` finds NaN. Relative indexing handles either end.
#[test]
fn searches() {
    check(
        "let a=new Array(4);a[1]=undefined;a[2]=NaN;\
           Array.isArray(a) && a.includes(NaN) && a.includes(undefined,3) && \
           a.indexOf(NaN)===-1 && a.indexOf(undefined)===1 && a.lastIndexOf(undefined)===1",
    );
    check("let a=Array.of(3,5,7);a.at(-1)===7 && a.at(-3)===3 && a.at(-4)===undefined");
}

/// Generic movement reads a getter and invokes a destination setter
/// before consulting the next property. Both receive the original object.
#[test]
fn receiver() {
    check(
        "let trace=0; let obj={length:3,1:4, \
           get 0(){trace=1;return this.length}, \
           set 0(v){trace=trace*10+v;this[2]=8}}; \
           Array.prototype.shift.call(obj)===3 && trace===14 && obj[1]===8 && obj.length===2",
    );
}

/// A species constructor receives the requested count. The result can
/// be an ordinary object whose length setter throws after defined elements.
#[test]
fn species() {
    check(
        "let target={set length(n){throw n}};let a=[3,4];let count=0;\
           function make(n){count=n;return target} a.constructor={[Symbol.species]:make};\
           try{a.slice(-1);false}catch(e){e===1 && count===1 && target[0]===4}",
    );
}
