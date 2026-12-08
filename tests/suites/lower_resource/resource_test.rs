#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::thread;

use jillclimb_host::{Local, implement_storage, run};
use jillclimb_interpreter::{
    CompileError, CompileOptions, ExecutionError, ExtensionHost, Fault, Host, Limit, Policy, Realm,
    Resource, Value, compile,
};

struct Counter {
    checks: AtomicUsize,
    stop: usize,
}

impl Host for Counter {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        let count = self.checks.fetch_add(1, Relaxed);
        count >= self.stop
    }
}

impl ExtensionHost for Counter {}

implement_storage!(Counter);

fn expect(source: &str, expected: f64) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy))
        .unwrap_or_else(|error| panic!("{source}: {error}"));
    let value = run(Realm::new(&Local, &policy).execute(&program))
        .unwrap_or_else(|error| panic!("{source}: {error}"));
    assert_eq!(value, Value::Number(expected), "{source}");
}

/// Null and undefined need no method. Other values require a callable
/// disposer, whose receiver is captured before the lexical becomes visible.
#[test]
fn acquisition() {
    expect("17; { using a = null, b = undefined; }", 17.0);
    expect("{using x=null;} 7", 7.0);
    for init in ["0", "{}", "{ [Symbol.dispose]: 1 }"] {
        expect(
            &format!("try {{using a={init}; 1}} catch(e) {{e.name==='TypeError'?2:3}}"),
            2.0,
        );
    }
    expect(
        "let r = new Intl.Segmenter().segment('abcd')[Symbol.iterator]();
         r[Symbol.dispose] = r.next;
         { using a = r, b = r; r[Symbol.dispose] = null; }
         r.next().value.index",
        2.0,
    );
}

/// Multiple declarations dispose in reverse order. Early exits skip
/// unreached resources, including on re-entry into the same loop body.
#[test]
fn reverse_disposal() {
    expect(
        "let n=0, r={}, s={};
         r[Symbol.dispose]=()=>n=n*10+1;
         s[Symbol.dispose]=()=>n=n*10+2;
         {
             using a=r;
             using b=s;
             Symbol=null;
             n=3;
         }
         n",
        321.0,
    );
    expect(
        "let n=0, r={};
         r[Symbol.dispose]=()=>n++;
         for(let i=0;i<3;i++){
             if(i===1)continue;
             using a=r;
             if(i===2)break;
         }
         n",
        2.0,
    );
    expect(
        "let n=0,r={};
         r[Symbol.dispose]=()=>n++;
         try { using a=r, b=missing, c=r; } catch(e) { n+=2; }
         n",
        3.0,
    );
}

/// Successive failing disposers wrap the pending exception, leaving
/// the original value at the innermost suppressed property.
#[test]
fn suppressed_throws() {
    expect(
        "let a={}, b={};
         a[Symbol.dispose]=()=>missing;
         b[Symbol.dispose]=()=>null.x;
         SuppressedError=null;
         try { using x=a, y=b; throw 17; }
         catch(e) {
             e.error.name==='ReferenceError' && e.suppressed.error.name==='TypeError'
                 ? e.suppressed.suppressed : 0
         }",
        17.0,
    );
    expect(
        "let r={}; r[Symbol.dispose]=()=>missing;
         try { loop: {using x=r; break loop;} }
         catch(e){e.name==='ReferenceError'?3:0}",
        3.0,
    );
}

/// Disposers run before the enclosing finally and preserve a return
/// unless disposal itself throws. The invoked method sees its receiver.
#[test]
fn return_through_disposal() {
    expect(
        "let n=0;
         function f(){
             try {
                 using x={ id:1, [Symbol.dispose](){ n=10*n+this.id; } };
                 return 7;
             } finally { n=10*n+2; }
         }
         f()+n",
        19.0,
    );
    expect(
        "function g(){
             using x={ [Symbol.dispose](){ throw 19; } };
             return 5;
         }
         try{g();}catch(e){e}",
        19.0,
    );
}

/// A hoisted function captures the inner binding, and a switch clause
/// can run cleanup inside a nested block on the way to a break.
#[test]
fn declaration_scopes() {
    expect(
        "let n=0;
         function f() {
             using r={id:4, [Symbol.dispose](){ ++n; }};
             return read();
             function read(){ return r.id; }
         }
         f()+n",
        5.0,
    );
    expect(
        "let n=0;
         switch(1){
             case 1: { using r={ [Symbol.dispose](){ n=7; } }; break; }
             default: n=3;
         }
         n",
        7.0,
    );
    assert!(matches!(
        run(compile(
            &Local,
            "switch(1){case 1: using x=null;}",
            CompileOptions::default(),
            &Policy::default()
        )),
        Err(CompileError::Syntax { .. })
    ));
}

/// Returning during an initializer disposes only the records already
/// captured. Another yield in finally preserves the original return.
#[test]
fn suspend_during_initialization() {
    expect(
        "let order=0;
         function* f(){
             using a={ [Symbol.dispose](){ order=order*10+3; } };
             try {
                 using b={ [Symbol.dispose](){ order=order*10+1; } }, c=yield 4;
             } finally {
                 order=order*10+2;
                 yield 5;
             }
         }
         const unused=f().return(9), g=f();
         const a=g.next(), b=g.return(7), partial=order, c=g.next();
         unused.value===9 && !a.done && a.value===4 && !b.done && b.value===5 &&
           partial===12 && c.done && c.value===7 ? order : 0",
        123.0,
    );
}

/// An injected throw closes a default initializer's iterator before
/// disposing the surrounding resource. Both throw identities survive.
#[test]
fn throw_through_pattern_and_resource() {
    expect(
        "let order=0, a={}, b={};
         const it={ [Symbol.iterator](){return this;}, next(){return {};},
                    return(){order=1; throw 8;} };
         function* f(){
             using x={ [Symbol.dispose](){ order=order*10+2; throw b; } };
             let [y=yield 4]=it;
         }
         const g=f();
         g.next();
         try { g.throw(a); }
         catch(e){ e.error===b && e.suppressed===a && g.next().done ? order : 0; }",
        12.0,
    );
}

/// Lexical nesting uses the checked guest stacks, including on exits
/// with a pending throw and a failing outermost disposer.
#[test]
fn small_native_stack() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = format!(
                "try {{using r={{ [Symbol.dispose](){{throw 8;}} }}; {}throw 7;{} }}
                 catch(e){{e.error+e.suppressed}}",
                "{using local=null;".repeat(128),
                "}".repeat(128),
            );
            expect(&source, 15.0);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A terminal host or policy fault during disposal bypasses guest catch
/// and finally. Disabling quotas retains the cancellation boundary.
#[test]
fn terminal_during_disposal() {
    let source = "
        let n=0;
        try {
            using x={ [Symbol.dispose](){ while(n<100) ++n; } };
        } catch { n=101; } finally { n++; }
        n";
    let mut policy = Policy::permissive();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let counter = Counter {
        checks: AtomicUsize::new(0),
        stop: usize::MAX,
    };
    let short = run(compile(
        &Local,
        &source.replace("n<100", "n>100"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let result = run(Realm::new(&counter, &policy).execute(&short)).unwrap();
    assert_eq!(result, Value::Number(1.0));
    let start = counter.checks.swap(0, Relaxed);
    let result = run(Realm::new(&counter, &policy).execute(&program)).unwrap();
    assert_eq!(result, Value::Number(101.0));
    let end = counter.checks.load(Relaxed);
    assert!(start < end);
    let counter = Counter {
        checks: AtomicUsize::new(0),
        stop: start.midpoint(end),
    };
    assert!(matches!(
        run(Realm::new(&counter, &policy).execute(&program)),
        Err(ExecutionError::Fault(Fault::Cancelled))
    ));
    policy.set(Resource::Frames, Limit::Finite(1));
    assert!(matches!(
        run(Realm::new(&Local, &policy).execute(&program)),
        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
    ));
}
