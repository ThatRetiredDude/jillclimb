#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{CompileOptions, Policy, Realm, Value, compile};

const ITERATOR: &str = "
    let it = new Intl.Segmenter().segment('abcde')[Symbol.iterator]();
    it.return = it.next;
";

fn expect(source: &str, expected: f64) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy))
        .unwrap_or_else(|error| panic!("{source}: {error}"));
    let result = run(Realm::new(&Local, &policy).execute(&program))
        .unwrap_or_else(|error| panic!("{source}: {error}"));
    assert_eq!(result, Value::Number(expected), "{source}");
}

/// Evaluate computed names before targets and targets before property reads.
/// Only undefined selects a default, and assignment returns the original input.
#[test]
fn object_assignment_order() {
    for (source, result) in [
        ("let o={ x: 1 }, dst={}; ({x: dst[o.x=7]}=o); dst[7]", 7.0),
        (
            "let n=0, dst={}, o={};
             let r = ({[++n]: dst[++n] = ++n} = o);
             r===o ? dst[2] : 0",
            3.0,
        ),
        (
            "let n=0; const {x=++n, y=++n}={x:null}; x===null ? y : 0",
            1.0,
        ),
        ("let n=0; try{let {[++n]: x}=null;}catch{} n", 0.0),
        ("let x=7; try{let {x=x}={};}catch{x++;} x", 8.0),
    ] {
        expect(source, result);
    }
}

/// Destructured catch bindings have their own scope. Failure while
/// initializing the binding propagates through the enclosing finally.
#[test]
fn catch_bindings() {
    expect("let x=2; try{throw { x: 7 }}catch({x}){x++;} x", 2.0);
    expect("try{throw {}}catch({a:{x}={ x: 7 }}){x;}", 7.0);
    expect(
        "let n=0;
         try {
             try{throw null}catch({x}){n=10;}finally{n++;}
         } catch{n+=2;}
         n",
        3.0,
    );
}

/// Advancing in `return()` exposes the number of closes. A live iterator
/// closes once, including for an empty pattern or an abrupt binding.
#[test]
fn iterator_lifetime() {
    for (source, result) in [
        ("let []=it; it.next().value.index", 1.0),
        ("let [,,{index}]=it; index*10+it.next().value.index", 24.0),
        (
            "let x; let r=([x]=it); r===it ? it.next().value.index : 0",
            2.0,
        ),
        (
            "let dst={}; [dst[it.next().value.index]]=it; dst[0].index",
            1.0,
        ),
        (
            "try{let [{absent:{x}}]=it;}catch{} it.next().value.index",
            2.0,
        ),
        (
            "it.next=1; try{let [x]=it;}catch{} it.return().value.index",
            0.0,
        ),
        ("it.return=1; try{let []=it;}catch{73;}", 73.0),
        (
            "it.return=1;
             try{let [{x=missing}]=it;}catch(e){e.name==='ReferenceError' ? 1 : 0}",
            1.0,
        ),
        (
            "let [{[(it.next=1,'index')]:a},{index:b}]=it;
             a+b+it.return().value.index",
            4.0,
        ),
    ] {
        expect(&format!("{ITERATOR}{source}"), result);
    }
}

/// Rest drains the iterator into a fresh array. Exhaustion skips any
/// further calls and close, while empty rest still binds an array.
#[test]
fn array_rest() {
    for (source, result) in [
        (
            "it.return=1; var [{ index: i }, ...xs]=it; i+xs.length+xs[3].index",
            8.0,
        ),
        (
            "it.return=1; let [,,,,,,x=7,...tail]=it; x+tail.length",
            7.0,
        ),
        ("let [,...{ length: n }]=it; n", 4.0),
        (
            "let dst={}; [...dst[it.next().value.index]]=it; dst[0].length",
            4.0,
        ),
    ] {
        expect(&format!("{ITERATOR}{source}"), result);
    }
}
