#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bytecode::{Condition, Declaration, Instruction, Target};
use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Capability, CompileError, CompileOptions, ExecutionError, Fault, Goal, Policy, Realm, Value,
    compile,
};

fn instructions(source: &str) -> Vec<Instruction> {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|err| panic!("{source}: {err}"));
    (0..program.layout().instructions)
        .map(|index| program.instruction(Target(index)).unwrap())
        .collect()
}

fn execute(source: &str) -> Value {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy))
        .unwrap_or_else(|error| panic!("{source}: {error}"));
    run(Realm::new(&Local, &policy).execute(&program))
        .unwrap_or_else(|error| panic!("{source}: {error}"))
}

/// The temporary lexical scope precedes iterator acquisition. Step and
/// value retrieval precede the region which closes on a binding/body throw.
#[test]
fn iterator_regions() {
    let code =
        instructions("outer: for (const v of values) { if (v) continue outer; break outer; }");
    let mut handlers = Vec::new();
    let mut calls = Vec::new();
    let mut checks = Vec::new();
    let mut declarations = Vec::new();
    for (at, op) in code.iter().enumerate() {
        if let Instruction::Handler { target, scopes, .. } = op {
            assert_eq!(*scopes, 0);
            handlers.push((at, usize::try_from(target.0).unwrap()));
        }
        if matches!(op, Instruction::Call { .. }) {
            calls.push(at);
        }
        if matches!(op, Instruction::RequireObject { .. }) {
            checks.push(at);
        }
        if let Instruction::Declare { kind, .. } = op {
            declarations.push((at, *kind));
        }
    }
    assert_eq!(declarations.len(), 2);
    assert_eq!(declarations[0].1, Declaration::Let);
    assert_eq!(declarations[1].1, Declaration::Const);
    assert_eq!(handlers.len(), 2);
    assert_eq!(calls.len(), 4);
    assert_eq!(checks, [calls[0] + 1, calls[1] + 1, calls[3] + 1]);
    assert!(declarations[0].0 < calls[0] && calls[1] < handlers[0].0);
    assert!(handlers[0].0 < declarations[1].0 && declarations[1].0 < handlers[0].1);
    assert_eq!(handlers[0].1, handlers[1].0);
    assert!(handlers[1].0 < calls[2] && calls[2] < handlers[1].1);
    assert!(matches!(code[handlers[1].1], Instruction::Throw { .. }));
    assert!(handlers[1].1 < calls[3]);
    assert!(code.iter().any(|op| matches!(
        op,
        Instruction::Branch {
            when: Condition::NotNullish,
            ..
        }
    )));
}

/// Async iteration falls back only when the method is nullish. It awaits
/// each step and close, including the close preceding a pending throw.
#[test]
fn asynchronous_regions() {
    let code = instructions(
        "async function f(xs) { for await (const x of xs) { if (x) break; return x; } }",
    );
    let mut calls = Vec::new();
    let mut awaits = Vec::new();
    let mut handlers = Vec::new();
    let mut wraps = Vec::new();
    for (at, &op) in code.iter().enumerate() {
        match op {
            Instruction::Call { .. } => calls.push(at),
            Instruction::Await { .. } => awaits.push(at),
            Instruction::Handler { target, .. } => {
                handlers.push((at, usize::try_from(target.0).unwrap()));
            }
            Instruction::AsyncFromSync { .. } => wraps.push(at),
            _ => {}
        }
    }
    assert_eq!(calls.len(), 5);
    assert_eq!(awaits, [calls[2] + 1, calls[3] + 1, calls[4] + 1]);
    assert_eq!(wraps.len(), 1);
    assert!(calls[1] < wraps[0] && wraps[0] < calls[2]);
    let key = code
        .iter()
        .position(|op| matches!(op, Instruction::AsyncIteratorKey { .. }))
        .unwrap();
    assert!(matches!(code[key + 1], Instruction::GetProperty { .. }));
    let Instruction::Branch {
        when: Condition::Nullish,
        target,
        ..
    } = code[key + 2]
    else {
        panic!("missing synchronous fallback")
    };
    assert!(matches!(
        code[usize::try_from(target.0).unwrap()],
        Instruction::IteratorKey { .. }
    ));
    for result in [calls[0], calls[1], awaits[0], awaits[2]] {
        assert!(matches!(
            code[result + 1],
            Instruction::RequireObject { .. }
        ));
    }
    assert_eq!(handlers.len(), 2);
    assert!(awaits[0] < handlers[0].0);
    assert_eq!(handlers[0].1, handlers[1].0);
    assert!(handlers[1].0 < calls[3] && awaits[1] < handlers[1].1);
    assert!(matches!(code[handlers[1].1], Instruction::Throw { .. }));
}

/// Top-level for-await-of requires a module and uses the same suspension
/// protocol as an asynchronous function.
#[test]
fn top_level_async_iteration() {
    let source = "for await (const x of data) {}";
    let policy = Policy::default();
    let options = CompileOptions::default();
    assert!(matches!(
        run(compile(&Local, source, options, &policy)),
        Err(CompileError::Syntax { .. })
    ));
    let module = CompileOptions {
        goal: Goal::Module,
        ..options
    };
    let program = run(compile(&Local, source, module, &policy)).unwrap();
    let mut awaits = 0;
    for i in 0..program.layout().instructions {
        if matches!(
            program.instruction(Target(i)),
            Some(Instruction::Await { .. })
        ) {
            awaits += 1;
        }
    }
    assert_eq!(awaits, 3);
}

/// The sloppy Annex B initializer runs before enumerating. For-in has
/// no iterator return method and skips nullish sources without touching LHS.
#[test]
fn enumeration() {
    let code = instructions("for (var k=1 in obj) break;");
    let at = |predicate: fn(&Instruction) -> bool| code.iter().position(predicate).unwrap();
    assert!(
        at(|op| matches!(op, Instruction::PutResolved { .. }))
            < at(|op| matches!(op, Instruction::LoadName { .. }))
    );
    assert!(
        at(|op| matches!(op, Instruction::ForInStart { .. }))
            < at(|op| matches!(op, Instruction::ForInNext { .. }))
    );
    assert!(
        !code
            .iter()
            .any(|op| matches!(op, Instruction::Call { .. } | Instruction::Handler { .. }))
    );
    assert_eq!(execute("1;for (x in null) throw 1;"), Value::Undefined);
}

/// The assignment target of a for-of loop is evaluated and written inside
/// the region protected by iterator cleanup.
#[test]
fn repeated_property_reference() {
    let code = instructions("for (target[key] of source) break;");
    let start = code
        .iter()
        .position(|op| matches!(op, Instruction::Handler { .. }))
        .unwrap();
    let Instruction::Handler { target, .. } = code[start] else {
        panic!("handler")
    };
    let body = &code[start..usize::try_from(target.0).unwrap()];
    assert!(
        body.iter()
            .any(|op| matches!(op, Instruction::SetProperty { .. }))
    );
}

/// Exit paths share a close sequence, even across try/finally, an inner
/// enumeration, and returns from a separately compiled function.
#[test]
fn nested_transfers() {
    let code = instructions(
        "function f(xs) {
             a: for (const x of xs) {
                 try {
                     for (let y in x) {
                         if (y) continue a;
                         if (x) break a;
                         return y;
                     }
                     return x;
                 } finally { if (!x) break a; }
             }
             return 0;
         }",
    );
    assert_eq!(
        code.iter()
            .filter(|op| matches!(op, Instruction::Call { .. }))
            .count(),
        4
    );
    assert_eq!(
        code.iter()
            .filter(|op| matches!(op, Instruction::Handler { .. }))
            .count(),
        3
    );
}

/// Destructured names are uninitialized while evaluating the input.
/// Nullish enumeration skips the assignment target but still runs Annex B
/// initializers before testing the source.
#[test]
fn binding_head_effects() {
    for (source, expected) in [
        (
            "let x=null,n=1;try{for(const { a: x } in x);}catch{n+=2;}n",
            3.0,
        ),
        ("let n=0;for(var k=++n in null)throw 1;k+n", 2.0),
        ("let n=1,o;for(o[n++] in null)throw 2;n", 1.0),
        ("let x=1;try{for({ a: x } of null);}catch{x=4;}x", 4.0),
    ] {
        assert_eq!(execute(source), Value::Number(expected), "{source}");
    }
}

/// Each iteration disposes its captured resource before the next step
/// or iterator close. Exhaustion and a local continue do not call return.
#[test]
fn iteration_resources() {
    let setup = "
        let log=0, step=0, it={}, item={ tag: 2 };
        item[Symbol.dispose]=function(){ log=log*10+this.tag; };
        it[Symbol.iterator]=()=>it;
        it.next=()=> ++step>2 ? {done:true} : {value:item};
        it.return=()=>{log=log*10+3;return {}};
    ";
    for (body, expected) in [
        (
            "a:for(using x of it){log=log*10+1;if(step===1)continue a;break a;}log",
            12123.0,
        ),
        ("for(using x of it){x.tag=step;}log", 12.0),
        (
            "function f(){for(using x of it){try{return 4}finally{log=1}}}
             let result=f(); log*10+result",
            1234.0,
        ),
        (
            "try{for(using x of it){x=null}}catch(e){e.name==='TypeError'?log:0}",
            23.0,
        ),
        ("for(using x of it){if(step===1)item=null;}log", 2.0),
        (
            "try{for(using it of it);}catch(e){e.name==='ReferenceError' && !step ? 1:0}",
            1.0,
        ),
        (
            "item[Symbol.dispose]=0;
             try{for(using x of it)log=1;}catch(e){e.name==='TypeError'?log:0}",
            3.0,
        ),
        (
            "item[Symbol.dispose]=()=>{log=2;throw 6};
             it.return=()=>{log=log*10+3;throw 1};
             try{for(using x of it)throw 7;}catch(e){log*100+e.error*10+e.suppressed}",
            2367.0,
        ),
        (
            "item[Symbol.dispose]=()=>{throw 4};
             try{for(using x of it)continue;}catch(e){log*10+e}",
            34.0,
        ),
    ] {
        let source = format!("{setup}{body}");
        assert_eq!(execute(&source), Value::Number(expected), "{body}");
    }
}

/// A short loop has as few as seven syntax nodes. Its initialized value
/// is captured without an extra pending compilation step per loop.
#[test]
fn minimal_resource_loops() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let eval = |source: &str| {
        let code = run(compile(&Local, source, CompileOptions::default(), &policy))
            .unwrap_or_else(|error| panic!("{source}: {error}"));
        run(realm.execute(&code)).unwrap()
    };
    eval("let n=0, values=[{ [Symbol.dispose](){n++;} }];");
    for body in [";", "{}", "break;", "continue;"] {
        eval(&format!("for(using x of values){body}"));
    }
    assert_eq!(eval("n"), Value::Number(4.0));
}

/// A native guest iterator supplies each lexical pattern with its own value.
#[test]
fn segment_iterator() {
    let source = "
        let x = 4, s = 0;
        for (const { index: i, segment: x } of new Intl.Segmenter().segment('abc')) {
            s = 10 * s + (i + 1);
        }
        s + x;
    ";
    assert_eq!(execute(source), Value::Number(127.0));
}

/// A guest return method runs once per exited iterator, after inner
/// finalizers. A pending function return keeps its original value.
#[test]
fn guest_return_order() {
    let script = "
        let log=0;
        function sequence(value, mark) {
            let it={};
            it[Symbol.iterator]=function(){ return this; };
            it.next=()=>({ value, done:false });
            it.return=()=>{ log=10*log+mark; return {}; };
            return it;
        }
        let a=sequence(1,3), b=sequence(2,2);
        function f() {
            for(let i of a) for(let j of b) {
                try { return i+j; }
                finally { log=10*log+1; }
            }
        }
        let v=f();
        log*10+v;
    ";
    assert_eq!(execute(script), Value::Number(1233.0));
}

/// Capturing the lexical value in a closure retains one mutable binding
/// per iteration. Mutating one does not affect the others or the RHS scope.
#[test]
fn lexical_iteration_captures() {
    let script = "
        let a,b,x=3,i=0,it={};
        it[Symbol.iterator]=()=>it;
        it.next=()=>({ done:i===2, value:++i });
        for(let x of it) {
            if(x===1)a=()=>x;else b=()=>x;
            x*=10;
        }
        x+a()+b();
    ";
    assert_eq!(execute(script), Value::Number(33.0));
}

/// A failing close replaces a break but preserves a prior guest throw.
/// A failing step never calls the close method.
#[test]
fn guest_throw_precedence() {
    let script = "
        let it={}, closed=0, seen=0;
        it[Symbol.iterator]=()=>it;
        it.next=()=>({ value:1 });
        it.return=()=>{ closed++; throw 2; };
        try { for(const x of it) throw x; } catch(e) { seen=e; }
        try { for(const x of it) break; } catch(e) { seen=seen*10+e; }
        it.next=()=>{ throw 3; };
        try { for(const x of it) break; } catch(e) { seen=seen*10+e; }
        10*seen+closed;
    ";
    assert_eq!(execute(script), Value::Number(1232.0));
}

/// The iterator's next method doubles as an observable return method.
/// Breaking must advance it exactly once. Continuing locally must not.
#[test]
fn closing_effects() {
    let setup = "let it = new Intl.Segmenter().segment('abcd')[Symbol.iterator]();";
    for (source, expected) in [
        (
            "it.return=it.next;for(let x of it)break;it.next().value.index",
            2.0,
        ),
        (
            "A:for(const x of it){it.return=it.next;if(x.index===0)continue A;break A;}it.next().value.index",
            3.0,
        ),
        (
            "let n=0;it.return=1;for(const x of it){it.next=null;n++;}n",
            4.0,
        ),
        (
            "let n=0;it.return=1;try{for(const x of it)break;}catch{n=1;}n",
            1.0,
        ),
        (
            "it.return=1;try{for(const x of it)throw 73;}catch(e){e;}",
            73.0,
        ),
        (
            "it.return=it.next;try{for(const { absent: { x } } of it);}catch{}it.next().value.index",
            2.0,
        ),
        (
            "it.return=it.next;it.next=1;try{for(const x of it);}catch{}it.return().value.index",
            0.0,
        ),
        (
            "it.return=it.next;let n=0;A:for(let i=0;i<2;++i) for(const x of it){try{n+=x.index;continue A;}finally{n++;}}n",
            4.0,
        ),
    ] {
        let source = format!("{setup}{source}");
        assert_eq!(execute(&source), Value::Number(expected), "{source}");
    }
}

/// Simultaneously active enumerators use distinct private slots. Later
/// loops and independent function bodies can reuse the first slot.
#[test]
fn private_enumerators() {
    let source = "
        for (x in a) for (y in b) f(x, y);
        for (z in c);
        function f() { for (w in d); }
    ";
    let mut starts = Vec::new();
    let mut steps = Vec::new();
    let mut references = Vec::new();
    for instruction in instructions(source) {
        if let Instruction::PutResolved { reference, .. } = instruction {
            references.push(reference.0);
        }
        if let Instruction::ForInStart { dst, .. } = instruction {
            starts.push(dst.0);
        }
        if let Instruction::ForInNext { enumerator, .. } = instruction {
            steps.push(enumerator.0);
        }
    }
    assert_eq!(starts, [0, 1, 0, 0]);
    assert_eq!(steps, starts);
    assert_eq!(references, [1, 2, 1, 1]);
    let program = run(compile(
        &Local,
        "for(x in a)for(y in b);for(z in c);",
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    // One completion, one value, two enumerators and one name/base pair.
    assert_eq!(program.layout().registers, 6);
}

/// Enumeration orders index keys before other names, falls back to
/// prototypes, and boxes strings using UTF-16 indices.
#[test]
fn enumerable_keys() {
    for (source, expected) in [
        (
            "let n=0; for(let k in { 3:0, 1:0, 2:0 }) n=n*10+(+k); n",
            123.0,
        ),
        (
            "let n=0,o={__proto__:{a:7,c:2},b:3,a:4}; for(const k in o)n=n*10+o[k]; n",
            342.0,
        ),
        ("let n=0; for(var k in 'a\\u{1f4a1}')n+=1; n", 3.0),
        ("let n=0; for(let k in [1,,2])n+=1+(+k); n", 4.0),
    ] {
        assert_eq!(execute(source), Value::Number(expected), "{source}");
    }
}

/// Independent cursors survive nested loops and calls with different
/// frame widths. Continuing an outer enumeration skips the inner tail.
#[test]
fn nested_enumeration() {
    let source = "
        function sum(o) {
            let n=0;
            for (const k in o) n+=o[k];
            return n;
        }
        let n=0, a={one:1,two:2};
        outer: for (let i in a) {
            for (let j in a) {
                n+=sum(a)*a[i]+a[j];
                continue outer;
            }
            n+=100;
        }
        n;
    ";
    assert_eq!(execute(source), Value::Number(11.0));
}

/// A loop evaluates a web-compatible target only for a retrieved value.
/// `ReferenceError` replaces a guest throw there and bypasses `IteratorClose`.
#[test]
fn call_target() {
    for source in [
        "let n=0; function f(){n++} for(f() in null); for(f() of []); n===0",
        "let n=0; function f(){n++; throw 17}
         try{for((f()) in [1]) n++}catch(e){n===1 && e instanceof ReferenceError}",
        "let n=0; function f(){n=10*n+3; throw 17}
         let xs={ [Symbol.iterator](){return this},
             next(){n=1; return {get value(){n=10*n+2}}},
             return(){n=9; return {}} };
         try{for(f() of xs){n=0}}catch(e){n===123 && e instanceof ReferenceError}",
        "let xs={ [Symbol.iterator](){ return this },
             next(){return {get value(){throw 19}}} };
         try{for(f() of xs);}catch(e){e===19}",
    ] {
        assert_eq!(execute(source), Value::Boolean(true), "{source}");
    }
}

/// A return injected into a suspended loop target is also replaced.
/// An enclosing finalizer still runs and the loop iterator is not closed.
#[test]
fn suspended_call_target() {
    for kind in ["in", "of"] {
        let source = format!(
            "let n=0;
             function f(){{ ++n }}
             function* g(){{ try {{ for(f(yield 1) {kind} [1]); }} finally {{ n+=2 }} }}
             let it=g(), first=it.next().value;
             try {{ it.return(7) }} catch(e) {{ e instanceof ReferenceError && n===2 && first===1 }}"
        );
        assert_eq!(execute(&source), Value::Boolean(true), "{source}");
    }
}

/// A loop's synthetic handler cannot intercept a denied host request.
#[test]
fn call_target_denial() {
    let program = run(compile(
        &Local,
        "try{for(Date.now() of [1]);}catch(e){0}",
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        assert!(matches!(
            run(Realm::new(&Local, &policy).execute(&program)),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::Clock
            )))
        ));
    }
}

/// A rejected awaited argument in an async iterator target is a guest
/// completion. The iterator stays open and the enclosing catch runs.
#[test]
fn awaited_call_target() {
    let policy = Policy::default();
    let options = CompileOptions::default();
    let setup = run(compile(
        &Local,
        "var n=0;
         let it={ [Symbol.asyncIterator](){return this},
             next(){return {value:1}}, return(){n+=2;return {}} };
         function f(){n+=4}
         async function go(){
             try {for await (f(await Promise.reject(3)) of it) n+=8}
             catch(e){if(e instanceof ReferenceError) n++}
         } go()",
        options,
        &policy,
    ))
    .unwrap();
    let read = run(compile(&Local, "n", options, &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    run(realm.execute(&setup)).unwrap();
    while run(realm.run_next_job()).unwrap() {}
    assert_eq!(run(realm.execute(&read)).unwrap(), Value::Number(1.0));
}
