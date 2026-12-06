//! Private names in compiled programs and imported bytecode.
#![forbid(unsafe_code)]
#![cfg(test)]

use bytecode::{Builder, Constant, ConstantId, Instruction, Layout, Register, Text};
use host::{Local, run};
use jillclimb::{Budget, CompileOptions, ExecutionError, Fault, Policy, Realm, Value, compile};

fn check(source: &str) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("{source} failed to compile: {e}"));
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        let value = run(realm.execute(&program)).unwrap_or_else(|e| panic!("{source}: {e:?}"));
        assert_eq!(value, Value::Boolean(true), "{source}");
    }
}

/// Every class evaluation gives its closures a fresh identity. Public
/// property lookup and prototype inheritance cannot reveal private slots.
#[test]
fn repeated_evaluations() {
    check(
        "function make(n) {
             return class {
                 #n = n;
                 read() { return this.#n }
                 has(x) { return #n in x }
                 add(v) { this.#n += v; return () => this.#n++ }
             };
         }
         let A=make(7), B=make(11), a=new A(), b=new B(), c=new A();
         let next=a.add(2), before=next();
         let hidden=a['#n']===undefined;
         a['#n']=99;
         hidden && before===9 && a.read()===10 && b.read()===11 && c.read()===7 &&
         a.has(c) && !a.has(b) && !b.has(a) && !a.has(Object.create(a)) && a['#n']===99",
    );
}

/// A public property with the same spelling cannot pass a brand check.
/// Freezing the receiver keeps its private field mutable.
#[test]
fn receiver_checks() {
    check(
        "let failures=0;
         class C {
             #x;
             write(t) { t.#x = 17 }
             has(t) { return #x in t }
             get(t) { return t?.#x }
         }
         let c=new C(), fake={'#x': 1};
         try { c.write(fake) } catch (e) { if (e instanceof TypeError) failures++ }
         try { c.has(null) } catch (e) { if (e instanceof TypeError) failures++ }
         try { c.get(3) } catch (e) { if (e instanceof TypeError) failures++ }
         let empty=c.has(c) && c.get(c)===undefined && c.get(null)===undefined;
         Object.freeze(c);
         c.write(c);
         failures===3 && empty && !c.has(fake) && fake['#x']===1 && c.get(c)===17",
    );
}

/// Nested classes retain other private names from the enclosing class.
/// Static and instance initialization use the same decoded spellings.
#[test]
fn nested_classes() {
    check(
        r"class Outer {
             static #a=5;
             #\u0062=2;
             inner() {
                 let outer=this;
                 return class {
                     #a=3;
                     sum() { return this.#a + outer.#b }
                 }
             }
             static read() { return this.#a }
         }
         let x=new Outer(), Inner=x.inner(), y=new Inner();
         Outer.read()===5 && y.sum()===5",
    );
}

/// Structurally valid bytecode holding an undeclared private spelling
/// cannot manufacture a private identity or treat it as a property key.
#[test]
fn undeclared_operand() {
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let (mut code, mut memory) = run(Builder::with_text(
        &Local,
        &mut budget,
        "",
        CompileOptions::default(),
        Layout {
            registers: 1,
            constants: 1,
            instructions: 3,
        },
        2,
    ))
    .unwrap();
    for unit in "#x".encode_utf16() {
        code.unit(unit).unwrap();
    }
    code.constant(Constant::String(Text { start: 0, len: 2 }))
        .unwrap();
    let dst = Register(0);
    code.emit(Instruction::NewObject { dst }).unwrap();
    code.emit(Instruction::HasPrivate {
        dst,
        object: dst,
        name: ConstantId(0),
    })
    .unwrap();
    code.emit(Instruction::Return { src: dst }).unwrap();
    let program = run(code.finish(&Local, &mut memory)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert!(matches!(
        run(realm.execute(&program)),
        Err(ExecutionError::Fault(Fault::InvalidState))
    ));
}
