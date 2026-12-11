#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bytecode::{Condition, Constant, Instruction, Target};
use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Realm, Value, compile};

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

/// Returning from a suspended default closes live iterators from the
/// inside out. A failing close must supersede the return exactly once.
#[test]
fn generator_return_in_nested_pattern() {
    let source = "function* f(it) { try { const [[x = yield 3]] = it; } finally { yield 7; } }";
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    let op = |i| program.instruction(Target(i)).unwrap();
    let site = (0..program.layout().instructions)
        .find(|&i| matches!(op(i), Instruction::Yield { .. }))
        .unwrap();
    let Instruction::Yield {
        dst: pending,
        returned,
        ..
    } = op(site)
    else {
        panic!("expected yield")
    };
    let Instruction::Jump { target: resumed } = op(site + 1) else {
        panic!("expected normal resume")
    };
    let mut guards = Vec::new();
    let mut closes = Vec::new();
    for i in returned.0..resumed.0 {
        match op(i) {
            Instruction::Branch {
                test,
                when: Condition::Truthy,
                target,
            } => {
                let Instruction::LoadConstant { dst, constant } = op(i + 1) else {
                    panic!("missing done flag")
                };
                assert_eq!(dst, test);
                assert_eq!(program.constant(constant), Some(Constant::Boolean(true)));
                guards.push((i, target.0));
            }
            Instruction::Call {
                dst,
                callee,
                count: 0,
            } => {
                let Instruction::Move { src: iterator, .. } = op(i - 1) else {
                    panic!("missing receiver")
                };
                assert!(dst.0 > pending.0 && callee.0 > pending.0);
                let (start, end) = guards.pop().unwrap();
                assert!(start < i && i < end);
                closes.push(iterator);
            }
            _ => {}
        }
    }
    assert!(guards.is_empty());
    let [inner, outer] = closes.as_slice() else {
        panic!("missing close")
    };
    assert!(inner.0 > outer.0);
}

/// Name a static key losslessly. Failed coercion must not evaluate
/// a computed name, an assignment target or its default.
#[test]
fn nullish_pattern_diagnostics() {
    expect(
        r#"let n = 0, x;
        try { ({ "\ud800": x = ++n } = null); throw 1 }
        catch(e) {
            if (!(e instanceof TypeError) ||
                e.message !== "Cannot destructure property '\ud800' from null or undefined value")
                throw e;
        }
        try { ({ [++n]: x = ++n } = undefined); throw 2 }
        catch(e) {
            if (!(e instanceof TypeError) ||
                e.message !== "Cannot destructure null or undefined value") throw e;
        }
        n"#,
        0.0,
    );
}

/// Empty patterns don't call next. A missing next carries the actual
/// source span of the nonempty pattern and cannot trigger a second close.
#[test]
fn missing_pattern_next() {
    expect(
        r#"let closes = 0, reads = 0, a, π;
        const it = { [Symbol.iterator]() { return this; },
            get next() { ++reads; }, return() { ++closes; return {}; } };
        [] = it;
        try { [a, π] = it; throw 1 }
        catch(e) {
            if (!(e instanceof TypeError) ||
                e.message !== "undefined is not a function (near '...[a, π]...')") throw e;
        }
        10 * reads + closes"#,
        21.0,
    );
}

/// A primitive next result marks the iterator done. A primitive return
/// result fails after assignment or break. An earlier throw takes precedence.
#[test]
fn invalid_pattern_results() {
    expect(
        r#"let closes = 0, x = 0;
        const it = { [Symbol.iterator]() { return this; },
            next() { return 1n }, return() { ++closes; return null } };
        try { [x] = it; throw 1 }
        catch(e) {
            if (!(e instanceof TypeError) || closes !== 0 || x !== 0 ||
                e.message !== "Iterator result interface is not an object.") throw e;
        }
        it.next = () => ({value: 7});
        try { [x] = it; throw 2 }
        catch(e) {
            if (!(e instanceof TypeError) || closes !== 1 || x !== 7 ||
                e.message !== "Iterator result interface is not an object.") throw e;
        }
        const marker = {}, obj = {set p(_) { throw marker }};
        try { [obj.p] = it; throw 3 }
        catch(e) { if (e !== marker) throw e }
        try { for (x of it) break; throw 4 }
        catch(e) {
            if (!(e instanceof TypeError) ||
                e.message !== "iterator.return() did not return an object") throw e;
        }
        closes"#,
        3.0,
    );
}
