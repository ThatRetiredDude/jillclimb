//! Private names in compiled programs and imported bytecode.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bytecode::{
    Builder, Constant, ConstantId, Declaration, Function, FunctionId, FunctionKind, Instruction,
    Layout, PrivateMethodKind, Register, Sections, Text,
};
use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Budget, CompileOptions, ExecutionError, Fault, Policy, Realm, Value, compile, export_cache,
    import_cache,
};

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

/// Direct eval inherits private names and its returned closures retain the
/// particular class evaluation. Nested class declarations shadow by spelling.
#[test]
fn direct_eval_captures() {
    check(
        r#"function make(n) {
             return class {
                 #x=n;
                 capture() { return eval('o=>#x in o ? ++o.#x : 0') }
                 read() { return (()=>eval('this.#\\u0078'))() }
                 inner() {
                     return eval('new (class { #x=9; read(){return this.#x} })().read()')
                 }
             };
         }
         let A=make(3), B=make(5), a=new A, b=new B, add=a.capture();
         add(a)===4 && add(b)===0 && a.read()===4 && b.read()===5 && a.inner()===9"#,
    );
}

/// Invalid private names reject the entire eval before any effects. Indirect
/// eval and dynamic functions have no access to the caller's private names.
#[test]
fn eval_private_boundary() {
    check(
        "let ran=0, rejected=0;
         class C {
             #x=1;
             test() {
                 try { eval('ran++; function unused(){return this.#absent}') }
                 catch(e) { if(e instanceof SyntaxError) rejected++ }
                 try { (0,eval)('ran++; this.#x') }
                 catch(e) { if(e instanceof SyntaxError) rejected++ }
                 try { eval?.('ran++; this.#x') }
                 catch(e) { if(e instanceof SyntaxError) rejected++ }
                 try { Function('return this.#x') }
                 catch(e) { if(e instanceof SyntaxError) rejected++ }
                 return eval('this.#x')===1;
             }
         }
         new C().test() && rejected===4 && ran===0",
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

/// A verified cache can rearrange valid operations. Only a class in
/// the declaring scope may install a method on its own private name.
#[test]
fn private_method_authority() {
    let dst = Register(0);
    let name = ConstantId(0);
    let enter = Instruction::EnterScope;
    let leave = Instruction::LeaveScope;
    let class = Instruction::Closure {
        dst,
        function: FunctionId(0),
    };
    let define = Instruction::DefinePrivateMethod {
        class: dst,
        name,
        function: FunctionId(1),
        kind: PrivateMethodKind::StaticMethod,
    };
    for (kind, sequence, valid) in [
        (FunctionKind::Class, [enter, leave, class, define], true),
        (FunctionKind::Class, [class, enter, define, leave], false),
        (FunctionKind::Class, [enter, class, define, leave], false),
        (FunctionKind::Class, [enter, class, leave, define], false),
        (FunctionKind::Normal, [enter, leave, class, define], false),
    ] {
        let options = CompileOptions::default();
        let mut budget = Budget::new(&Policy::default());
        let (mut code, mut memory) = run(Builder::with_sections(
            &Local,
            &mut budget,
            "",
            options,
            Layout {
                registers: 1,
                constants: 1,
                instructions: 11,
            },
            Sections {
                text_units: 2,
                functions: 2,
                module_entries: 0,
            },
        ))
        .unwrap();
        for unit in "#m".encode_utf16() {
            code.unit(unit).unwrap();
        }
        code.constant(Constant::String(Text { start: 0, len: 2 }))
            .unwrap();
        code.emit(enter).unwrap();
        code.emit(Instruction::Declare {
            name,
            kind: Declaration::PrivateName,
        })
        .unwrap();
        for op in sequence {
            code.emit(op).unwrap();
        }
        code.emit(Instruction::HasPrivate {
            dst,
            object: dst,
            name,
        })
        .unwrap();
        code.emit(leave).unwrap();
        code.emit(Instruction::Return { src: dst }).unwrap();
        for kind in [kind, FunctionKind::Method] {
            code.function(Function {
                kind,
                strict: true,
                entry: code.current(),
                registers: 1,
                length: 0,
                name: None,
                source_start: 0,
                source_end: 0,
            })
            .unwrap();
            code.emit(Instruction::Return { src: dst }).unwrap();
        }
        let image = run(code.finish(&Local, &mut memory)).unwrap();
        for policy in [Policy::default(), Policy::permissive()] {
            let imported = run(import_cache(
                &Local,
                "",
                options,
                &policy,
                &mut export_cache(&image),
            ))
            .unwrap();
            let realm = Realm::new(&Local, &policy);
            let result = run(realm.execute(&imported));
            if valid {
                assert_eq!(result.unwrap(), Value::Boolean(true));
            } else {
                assert!(matches!(
                    result,
                    Err(ExecutionError::Fault(Fault::InvalidState))
                ));
            }
        }
    }
}
