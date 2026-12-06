#![forbid(unsafe_code)]
#![cfg(test)]

use bytecode::{FunctionId, FunctionKind, Instruction};
use host::{Local, run};
use jillclimb::{CompileOptions, Policy, Realm, Value, compile};

fn expect(source: &str) {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy))
        .unwrap_or_else(|e| panic!("{source}: {e}"));
    for _ in 0..2 {
        let realm = Realm::new(&Local, &policy);
        let value = run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source}: {e}"));
        assert_eq!(value, Value::Boolean(true), "{source}");
    }
}

/// A minimal one-field class fits the syntax-sized work stack and retains
/// a strict initializer in a separate region even without an expression.
#[test]
fn minimal_class() {
    for source in [
        "class C {a}",
        "class C {a=0}",
        "class C {0}",
        "class C {[0]}",
        "class C { constructor(){} a }",
    ] {
        let policy = Policy::default();
        let p = run(compile(&Local, source, CompileOptions::default(), &policy))
            .unwrap_or_else(|e| panic!("{source}: {e}"));
        let class = p.function(FunctionId(0)).unwrap();
        assert_eq!(class.kind, FunctionKind::Class);
        assert!(matches!(
            p.instruction(class.entry),
            Some(Instruction::RunField { index: 0 })
        ));
        let initializer = p.function(FunctionId(1)).unwrap();
        assert_eq!(initializer.kind, FunctionKind::Initializer);
        assert!(initializer.strict);
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&p)).unwrap(), Value::Undefined);
    }
}

/// A base constructor runs each instance initializer before binding
/// parameters. Field closures capture neither parameters nor new.target.
#[test]
fn construction_order() {
    expect(
        "
        let n=1;
        class C {
            x=++n;
            self=()=>this;
            outer=()=>n;
            newTarget=()=>new.target;
            constructor(n=this.x + 10) { this.p=n; this.target=new.target }
            y=this.x + 1;
        }
        let a=new C; let b=new C(42);
        a.x===2 && a.y===3 && a.p===12 && a.target===C && a.newTarget()===undefined &&
        a.self()===a && b.self()===b && a.outer()===3 && b.outer()===3 && b.p===42
    ",
    );
}

/// Keys run once at class definition. Static fields can construct instances
/// using all fields, including those following them in source order.
#[test]
fn computed_keys() {
    expect(
        "
        let n=0, k=Symbol('key');
        class C {
            [++n] = ++n;
            static [++n] = new C;
            [k] = () => C;
            [++n] = ++n;
        }
        let x=C[2], y=new C;
        x[1]===4 && x[3]===5 && y[1]===6 && y[3]===7 &&
        x[k].name==='[key]' && x[k]()===C && x[k]!==y[k]
    ",
    );
    expect(
        "
        function make(k){return class { [k] = k }}
        let A=make('a'), B=make('b'); let x=new A, y=new B;
        x.a==='a' && x.b===undefined && y.b==='b' && y.a===undefined
    ",
    );
}

/// Field definitions bypass inherited setters and do not collapse repeated
/// keys. A throw preserves earlier writes and skips constructor parameters.
#[test]
fn abrupt_instance() {
    expect(
        "
        let n=0, saved, caught=false;
        class C {
            set x(v) { n=100 }
            x=(saved=this,++n);
            x=++n;
            empty;
            y=missing;
            z=++n;
            constructor(t=++n){}
        }
        try { new C() } catch(e) { caught = e.name === 'ReferenceError' }
        caught && saved.x===2 && ('empty' in saved) && !('y' in saved) && n===2
    ",
    );
}
