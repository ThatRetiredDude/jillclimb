#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::bytecode::{Instruction, Target};
use jillclimb_interpreter::{CompileOptions, Limit, Policy, Realm, Resource, Value, compile};

fn check(cases: &[(&str, Value)]) {
    let policy = Policy::default();
    for &(source, expected) in cases {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy))
            .unwrap_or_else(|error| panic!("{source}: {error}"));
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            run(realm.execute(&program)).unwrap_or_else(|error| panic!("{source}: {error}")),
            expected,
            "{source}"
        );
    }
}

/// Empty statements, blocks and labels inherit a prior completion.
/// If and iteration statements start with undefined even if no branch runs.
#[test]
fn statement_values() {
    check(&[
        ("7; L:{break L;0}", Value::Number(7.0)),
        ("L:{5;if(false);break L;throw 0}", Value::Undefined),
        (
            "do{5;if(false);continue;throw 0}while(false)",
            Value::Undefined,
        ),
        ("1; {}; ;", Value::Number(1.0)),
        ("1; if (true) {};", Value::Undefined),
        ("1; if(false) 2;", Value::Undefined),
        ("1; if(false) 2; else {3; ;}", Value::Number(3.0)),
        ("1; while(false) 2;", Value::Undefined),
        ("1; while(true){ 2; break; }", Value::Number(2.0)),
        ("1; while(true){ 2; if(true) break;}", Value::Undefined),
        ("1; do {2;continue;} while(false);", Value::Number(2.0)),
        ("1; for(42;;73){ break; }", Value::Undefined),
        ("1; X: break X;", Value::Number(1.0)),
        ("1; Y: {42; while(true) {break Y; }}", Value::Undefined),
        ("1; X:{2; break X; 3;}", Value::Number(2.0)),
    ]);
}

/// Classic for resources stay live across local continues and dispose
/// in reverse order on any exit, including a failed initializer or update.
#[test]
fn classic_loop_resources() {
    check(&[
        ("1; for(using x=null;false;) throw 0", Value::Undefined),
        ("for(using x=null;;){7;break;}", Value::Number(7.0)),
        (
            "let log=0, i=0, a={}, b={};
             a[Symbol.dispose]=()=>log=log*10+1;
             b[Symbol.dispose]=()=>log=log*10+2;
             L:for(using x=a,y=b;i<2;i++){log=log*10+3;continue L;} log",
            Value::Number(3321.0),
        ),
        (
            "let n=0, r={}; r[Symbol.dispose]=()=>n++;
             try{for(using x=r,y=missing;;)break;}catch(e){e.name==='ReferenceError'?n:0}",
            Value::Number(1.0),
        ),
        (
            "let n=0, r={}; r[Symbol.dispose]=()=>n++;
             try{for(using x=r;n<2;x=null){n++}}catch(e){e.name==='TypeError'?n:0}",
            Value::Number(2.0),
        ),
        (
            "let n=0, r={}; r[Symbol.dispose]=()=>n++;
             function f(){for(using x=r;;)return n;} let result=f(); n-result",
            Value::Number(1.0),
        ),
    ]);
}

/// Every adjacent label names the same loop, including across a nested
/// switch or inner iteration. Escaped labels compare by decoded spelling.
#[test]
fn labeled_iteration() {
    check(&[
        (
            "1; \\u0061: do { 2; continue a; } while(false);",
            Value::Number(2.0),
        ),
        (
            "1;a:b:do{ switch(1){case 1: 3; continue a; }}while(false)",
            Value::Number(3.0),
        ),
        (
            "X: while(true) {switch(1){case 1: 3; break X; }}",
            Value::Number(3.0),
        ),
        (
            "X: do {while (true) {4; continue X;}} while(false);",
            Value::Number(4.0),
        ),
        ("a:b:do{continue a}while(false)", Value::Undefined),
        ("a:b:do{continue b}while(false)", Value::Undefined),
    ]);
}

/// Switch uses strict equality. The default in any position is selected only
/// on total miss, and selecting a body preserves subsequent fallthrough.
#[test]
fn switch_dispatch() {
    check(&[
        (
            "switch(1){ default:2; break; case 1:3; break;}",
            Value::Number(3.0),
        ),
        (
            "switch(9){ case 1:2; break; default:3; case 2:4;}",
            Value::Number(4.0),
        ),
        (
            "switch(false){case 0:1;break; default:2;}",
            Value::Number(2.0),
        ),
        ("switch(-0){case 0:7;break;default:2;}", Value::Number(7.0)),
        (
            "switch(0/0){case 0/0:1;break;default:2;}",
            Value::Number(2.0),
        ),
        (
            "switch(2){case 1:2;default:3;case 2:4;}",
            Value::Number(4.0),
        ),
        ("42; switch(0){}", Value::Undefined),
        ("42; switch(0){case 1:42;}", Value::Undefined),
        (
            "switch(1){case 1:3; case 2:; default:;}",
            Value::Number(3.0),
        ),
    ]);
}

/// An empty loop still spends fuel. Exhausting it terminates the realm's
/// execution and reuse of the same program cannot replenish it.
#[test]
fn empty_loop_spends_fuel() {
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(128));
    for source in ["for(;;);", "while(true) continue;", "do;while(true);"] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let realm = Realm::new(&Local, &policy);
        for _ in 0..2 {
            assert!(jillclimb_host::poll(realm.execute(&program)).is_pending());
        }
    }
}

/// The discriminant is evaluated before the switch's lexical scope exists.
/// Case tests see every case's bindings, and do not run during fallthrough.
#[test]
fn switch_scope_and_effects() {
    check(&[
        (
            "let x=1;switch(x){case 1:let x=2;x;break;}",
            Value::Number(2.0),
        ),
        (
            "let x=1;try{switch(x){case x:2;break;default:let x;}}catch{3;}",
            Value::Number(3.0),
        ),
        (
            "let n=0;switch(2){case ++n:break;default:n+=100;case ++n:n*=10;case ++n:n+=3;}n",
            Value::Number(23.0),
        ),
    ]);
}

/// A continue through nested lexical loops unwinds the inner scopes
/// before updating the outer counter. Finally runs for each kind of exit.
#[test]
fn loop_scopes() {
    check(&[
        (
            "let n=0;A:for(let i=0;i<4;++i) for(let k=0;k<3;++k) { switch(k) {case 1: continue A;default:n++;} } n",
            Value::Number(4.0),
        ),
        (
            "let n=0;A:for(let i=0;i<4;++i) { try {switch(i) {case 1: continue A;case 2: break A;}n+=10;} finally{n+=i;} } n",
            Value::Number(13.0),
        ),
        ("let i=5;for(const i=2;i;){break;}i", Value::Number(5.0)),
        (
            "let i=5;try{for(let i=i;false;);}catch{i+=2;}i",
            Value::Number(7.0),
        ),
    ]);
}

/// For-let captures the initializer separately. The body mutates the
/// current iteration's binding before it is cloned for the update.
#[test]
fn captured_loop_cells() {
    check(&[
        (
            "let init,body,update;
             for(let i=(init=()=>i,1);i<2;update=()=>i,++i){
                 body=()=>i;
                 i=9;
             }
             100*init()+10*body()+update();",
            Value::Number(200.0),
        ),
        (
            "let a,b;for(let i=0;i<2;++i){
                 if(i===0)a=()=>i;else b=()=>i;
             }
             a()*10+b();",
            Value::Number(1.0),
        ),
    ]);
}

/// An outside callback can mutate an outer binding but cannot capture a
/// private loop binding. Break and continue preserve the original scope.
#[test]
fn private_iteration_bindings() {
    let source = r#"
        var count=0, n=1, observed=0;
        function visit(step) { n=20; observed+=step }
        for (let n=0, step=7; n<9; n++, --step) {
            if (n===2) continue;
            if (n===5) break;
            visit(step);
            count+=n;
        }
        n*1000 + count*100 + observed"#;
    for policy in [Policy::default(), Policy::permissive()] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        for pc in 0..program.layout().instructions {
            assert_ne!(
                program.instruction(Target(pc)).unwrap(),
                Instruction::CloneScope
            );
        }
        let realm = Realm::new(&Local, &policy);
        assert_eq!(
            run(realm.execute(&program)).unwrap(),
            Value::Number(20820.0)
        );
    }
}

/// Direct eval, escaped identifiers and class-field initializers retain
/// the loop environment even when the source contains no explicit function.
#[test]
fn implicit_iteration_captures() {
    for body in [r#"(ev\u0061l)("() => i")"#, "class { value = i }"] {
        let read = if body.starts_with("class") {
            "new a[0]().value * 10 + new a[1]().value"
        } else {
            "a[0]() * 10 + a[1]()"
        };
        let source = format!("let a=[]; for(let i=3;i<5;++i) a[i-3]={body}; {read}");
        check(&[(&source, Value::Number(34.0))]);
    }
}
